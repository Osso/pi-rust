//! Local shell execution: spawn, stream forwarding, timeout, abort, and adoption by a detached runner.

use super::*;

/// Local shell execution.
#[derive(Debug, Default, Clone)]
pub struct LocalBashOperations {
    shell_path: Option<JsString>,
}

impl LocalBashOperations {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_shell_path(shell_path: impl Into<JsString>) -> Self {
        Self {
            shell_path: Some(shell_path.into()),
        }
    }
}

/// Resolves the shell, validates the working directory, and runs the command.
pub fn create_local_bash_operations(shell_path: Option<&JsString>) -> LocalBashOperations {
    match shell_path {
        Some(shell_path) => LocalBashOperations::with_shell_path(shell_path),
        None => LocalBashOperations::new(),
    }
}

pub(super) fn resolve_timeout_ms(timeout: Option<f64>) -> Result<Option<f64>, ToolError> {
    let Some(timeout) = timeout else {
        return Ok(None);
    };
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err(ToolError::new("Invalid timeout: must be a finite number of seconds"));
    }
    let timeout_ms = timeout * 1000.0;
    if timeout_ms > MAX_TIMEOUT_MS {
        return Err(ToolError::new(format!(
            "Invalid timeout: maximum is {} seconds",
            js_number_to_string(MAX_TIMEOUT_SECONDS)
        )));
    }
    Ok(Some(timeout_ms))
}

impl BashOperations for LocalBashOperations {
    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move { exec_local(self.shell_path.as_ref(), command, cwd, options).await })
    }
}

async fn exec_local(
    shell_path: Option<&JsString>,
    command: &JsString,
    cwd: &JsString,
    options: BashExecOptions,
) -> Result<BashExecResult, BashOperationError> {
    let timeout_ms = resolve_timeout_ms(options.timeout)?;
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Err(ToolError::new("aborted").into());
    }
    let (child, child_pid) =
        spawn_local_bash_child(shell_path, command, cwd, options.env, options.detach.as_ref()).await?;

    let process_started_at = Instant::now();
    let stream_forwarder = Arc::new(Mutex::new(LocalBashStreamForwarder::default()));
    let exit = spawn_local_bash_wait(
        child,
        stream_forwarder.clone(),
        options.on_data.clone(),
        process_started_at,
    );
    let mut poller = options.detach.as_ref().and_then(|detach| {
        detach
            .artifacts
            .as_ref()
            .map(|artifacts| spawn_output_poller(artifacts.output_path.clone(), Arc::clone(&options.on_data)))
    });

    let deadline = timeout_ms.map(|ms| tokio::time::Instant::now() + Duration::from_secs_f64(ms / 1000.0));
    let timeout_handle = timeout_ms.map(|_| BashTimeoutHandle {
        controller: pi_js_compat::abort::AbortController::new(),
    });
    let mut timed_out = false;
    let mut timeout_cancelled = false;
    let mut detached = None;
    let mut adoption = None;
    let mut adoption_error = None;
    let mut detach_handled = false;
    let detach_initially_aborted = options.detach.as_ref().is_some_and(|detach| detach.signal.aborted());
    let wait = exit.wait();
    tokio::pin!(wait);
    let exit_status = loop {
        let detach_signal = options.detach.as_ref().map(|detach| &detach.signal);
        tokio::select! {
            biased;
            status = &mut wait => {
                // Let an adoption already in progress continue after the process exits.
                if let Some(adoption) = adoption.take() {
                    tokio::spawn(adoption);
                }
                break Some(status);
            }
            result = wait_for_bash_adoption(&mut adoption), if adoption.is_some() => {
                match result {
                    Ok(result) => detached = Some(result),
                    Err(error) => adoption_error = Some(error),
                }
                break None;
            }
            () = super::super::wait_for_abort(options.signal.as_ref()) => {
                kill_local_bash_process_tree(child_pid);
                break Some((&mut wait).await);
            }
            () = super::super::wait_for_abort(detach_signal), if !detach_handled && detach_signal.is_some() => {
                detach_handled = true;
                if let Err(error) = deactivate_local_bash_output(&mut poller, &stream_forwarder, &options.on_data, detach_initially_aborted) {
                    adoption_error = Some(error);
                    break None;
                }
                adoption = Some(start_local_bash_adoption(options.detach.as_ref(), command, cwd, child_pid, &exit, timeout_handle.as_ref()));
            }
            expired = wait_for_bash_timeout(deadline, timeout_handle.as_ref()), if !timeout_cancelled => {
                if !expired {
                    timeout_cancelled = true;
                    continue;
                }
                timed_out = true;
                kill_local_bash_process_tree(child_pid);
                break Some((&mut wait).await);
            }
        }
    };

    abort_local_bash_output_poller(poller);
    if detached.is_some() {
        transfer_local_bash_timeout(deadline, child_pid, timeout_handle.as_ref());
        return Ok(BashExecResult {
            exit_code: None,
            detached,
        });
    }
    cleanup_local_bash_process(options.detach.as_ref(), child_pid, timeout_handle)?;
    finish_local_bash_exit(
        exit_status,
        options.signal.as_ref(),
        timeout_ms,
        options.timeout,
        timed_out,
        adoption_error,
    )
}

fn abort_local_bash_output_poller(poller: Option<DurableOutputPoller>) {
    if let Some(poller) = poller {
        poller.task.abort();
    }
}

fn kill_local_bash_process_tree(child_pid: Option<u32>) {
    if let Some(pid) = child_pid {
        kill_process_tree(pid);
    }
}

async fn spawn_local_bash_child(
    shell_path: Option<&JsString>,
    command: &JsString,
    cwd: &JsString,
    env: Option<IndexMap<JsString, Option<JsString>>>,
    detach: Option<&BashDetachOptions>,
) -> Result<(tokio::process::Child, Option<u32>), BashOperationError> {
    let shell_config = get_shell_config(shell_path).map_err(|error| ToolError::new(error.message().clone()))?;
    if tokio::fs::metadata(encode_node_utf8(cwd)).await.is_err() {
        return Err(ToolError::new(js_format!(
            "Working directory does not exist: {}\nCannot execute bash commands.",
            cwd
        ))
        .into());
    }

    let command_from_stdin = shell_config.command_transport == CommandTransport::Stdin;
    let output_file = detach
        .and_then(|detach| detach.artifacts.as_ref())
        .map(|artifacts| open_output_file(&artifacts.output_path))
        .transpose()?;

    let spawned = prepare_local_bash_command(command, cwd, &shell_config, env, output_file.as_ref())
        .map(|mut builder| builder.spawn());
    if let Some(file) = output_file {
        nix::unistd::close(file).map_err(|error| {
            ToolError::new(pi_js_compat::node_fs::node_fs_error(
                &std::io::Error::from(error),
                "close",
                &JsString::default(),
            ))
        })?;
    }
    let mut child = match spawned? {
        Ok(child) => child,
        Err(error) => {
            if pi_js_compat::node_child_process::spawn_error_is_async(&error)
                && let Some(artifacts) = detach.and_then(|detach| detach.artifacts.as_ref())
            {
                remove_bash_artifacts(&artifacts.directory)?;
            }
            return Err(ToolError::new(
                pi_js_compat::node_fs::node_spawn_error_record(&error, &shell_config.shell).message,
            )
            .into());
        }
    };
    let child_pid = child.id();
    if let Some(pid) = child_pid {
        track_detached_child_pid(pid);
    }
    if command_from_stdin {
        spawn_bash_stdin_write(&mut child, command);
    }

    Ok((child, child_pid))
}

fn spawn_bash_stdin_write(child: &mut tokio::process::Child, command: &JsString) {
    let Some(mut stdin) = child.stdin.take() else {
        return;
    };
    let input = encode_node_utf8(command);
    tokio::spawn(async move {
        // Queue the write and ignore pipe errors; a full pipe must not delay
        // timeout or abort observation.
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    });
}

fn deactivate_local_bash_output(
    poller: &mut Option<DurableOutputPoller>,
    stream_forwarder: &Mutex<LocalBashStreamForwarder>,
    on_data: &BashDataCallback,
    detach_initially_aborted: bool,
) -> Result<(), ToolError> {
    if let Some(poller) = poller.take() {
        let polled = poller.poll_once(on_data);
        poller.task.abort();
        if let Err(error) = polled {
            if !detach_initially_aborted {
                crate::utils::uncaught::throw_callback_uncaught(error);
            }
            return Err(ToolError::new(error.message));
        }
    }
    let pending_streams = stream_forwarder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .deactivate();
    if let Err(error) = forward_bash_stream_chunks(pending_streams, on_data) {
        crate::utils::uncaught::throw_callback_uncaught(error);
    }
    Ok(())
}

fn start_local_bash_adoption(
    detach: Option<&BashDetachOptions>,
    command: &JsString,
    cwd: &JsString,
    child_pid: Option<u32>,
    exit: &BashProcessExit,
    timeout_handle: Option<&BashTimeoutHandle>,
) -> BoxFuture<'static, Result<BashDetachedResult, ToolError>> {
    let process = DetachedBashProcess {
        // The adoption object omits artifacts even when supplied.
        artifacts: None,
        child: BashChildProcess { pid: child_pid },
        command: command.clone(),
        cwd: cwd.clone(),
        exit: exit.clone(),
        pid: child_pid,
        started_at: now_millis(),
        timeout_handle: timeout_handle.cloned(),
    };
    match detach.and_then(|detach| detach.adopt.as_ref()) {
        Some(adopt) => adopt(process),
        None => Box::pin(async {
            Ok(BashDetachedResult {
                job_id: "background".into(),
                message: "Background job started".into(),
                log_path: None,
            })
        }),
    }
}

fn finish_local_bash_exit(
    exit_status: Option<Result<ProcessOutput, ToolError>>,
    signal: Option<&AbortSignal>,
    timeout_ms: Option<f64>,
    timeout: Option<f64>,
    timed_out: bool,
    adoption_error: Option<ToolError>,
) -> Result<BashExecResult, BashOperationError> {
    if let Some(error) = adoption_error {
        return Err(error.into());
    }
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(ToolError::new("aborted").into());
    }
    let process_output = match exit_status {
        Some(Ok(output)) => output,
        Some(Err(error)) => return Err(error.into()),
        None => return Err(ToolError::new("Command did not produce an exit status").into()),
    };
    let exit_code = local_bash_exit_code(&process_output);
    if timed_out {
        let shell_exit = timeout_ms.and_then(|timeout_ms| {
            let elapsed_ms = process_output.process_exit_elapsed.as_secs_f64() * 1000.0;
            (elapsed_ms <= timeout_ms).then(|| BashShellExit {
                exit_code,
                after_seconds: (elapsed_ms / 100.0).round() / 10.0,
            })
        });
        return Err(BashOperationError::with_shell_exit(
            format!("timeout:{}", js_number_to_string(timeout.unwrap_or_default())),
            shell_exit,
        ));
    }
    Ok(BashExecResult {
        exit_code: Some(exit_code),
        detached: None,
    })
}

fn transfer_local_bash_timeout(
    deadline: Option<tokio::time::Instant>,
    child_pid: Option<u32>,
    timeout_handle: Option<&BashTimeoutHandle>,
) {
    if let (Some(deadline), Some(pid)) = (deadline, child_pid) {
        let timeout_handle = timeout_handle.cloned();
        tokio::spawn(async move {
            if wait_for_bash_timeout(Some(deadline), timeout_handle.as_ref()).await {
                kill_process_tree(pid);
            }
        });
    }
}

fn cleanup_local_bash_process(
    detach: Option<&BashDetachOptions>,
    child_pid: Option<u32>,
    timeout_handle: Option<BashTimeoutHandle>,
) -> Result<(), ToolError> {
    if let Some(artifacts) = detach.and_then(|detach| detach.artifacts.as_ref()) {
        remove_bash_artifacts(&artifacts.directory)?;
    }
    if let Some(pid) = child_pid {
        untrack_detached_child_pid(pid);
    }
    if let Some(handle) = timeout_handle {
        handle.cancel();
    }
    Ok(())
}

fn local_bash_exit_code(output: &ProcessOutput) -> f64 {
    output
        .status
        .map(f64::from)
        .or_else(|| output.signal.map(|signal| f64::from(128 + signal)))
        .unwrap_or(1.0)
}

fn prepare_local_bash_command(
    command: &JsString,
    cwd: &JsString,
    shell: &crate::utils::shell::ShellConfig,
    env: Option<IndexMap<JsString, Option<JsString>>>,
    output_file: Option<&std::fs::File>,
) -> Result<tokio::process::Command, ToolError> {
    let from_stdin = shell.command_transport == CommandTransport::Stdin;
    let mut args = shell.args.clone();
    if !from_stdin {
        args.push(command.clone());
    }
    let mut builder = tokio::process::Command::new(encode_node_utf8(&resolve_shell_executable(&shell.shell, cwd)));
    builder.current_dir(encode_node_utf8(cwd));
    builder.args(args.iter().map(encode_node_utf8));
    builder.stdin(if from_stdin { Stdio::piped() } else { Stdio::null() });
    let env = match env {
        Some(env) => env,
        None => load_bash_environment()?,
    };
    builder.env_clear();
    builder.envs(ordered_bash_environment(&env).into_iter().filter_map(|(name, value)| {
        value
            .as_ref()
            .map(|value| (encode_node_utf8(name), encode_node_utf8(value)))
    }));
    builder.stdout(clone_bash_output_stdio(output_file)?);
    builder.stderr(clone_bash_output_stdio(output_file)?);
    #[cfg(unix)]
    pi_js_compat::node_child_process::set_node_detached(builder.as_std_mut());
    pi_js_compat::node_child_process::validate_spawn_arguments(&shell.shell, &args)
        .map_err(|error| ToolError::new(error.message.clone()))?;
    validate_bash_environment(&env)?;
    Ok(builder)
}

pub(super) fn load_bash_environment() -> Result<IndexMap<JsString, Option<JsString>>, ToolError> {
    Ok(get_shell_env()
        .map_err(|error| ToolError::new(error.message().clone()))?
        .into_iter()
        .map(|(name, value)| (name, Some(value)))
        .collect())
}

fn validate_bash_environment(env: &IndexMap<JsString, Option<JsString>>) -> Result<(), ToolError> {
    for (name, value) in ordered_bash_environment(env) {
        let Some(value) = value else { continue };
        let label = js_format!("options.env['{}']", name);
        for argument in [name, value] {
            pi_js_compat::node_child_process::validate_string_argument(
                label.clone(),
                "must be a string without null bytes",
                argument,
            )
            .map_err(|error| ToolError::new(error.message.clone()))?;
        }
    }
    Ok(())
}

pub(super) fn ordered_bash_environment(
    env: &IndexMap<JsString, Option<JsString>>,
) -> Vec<(&JsString, &Option<JsString>)> {
    let keys: Map = env.keys().map(|name| (name.clone(), Value::Null)).collect();
    pi_js_compat::js_json::object_entries_lossless(&keys)
        .into_iter()
        .map(|(name, _)| env.get_key_value(name).expect("enumerated environment key exists"))
        .collect()
}

fn clone_bash_output_stdio(file: Option<&std::fs::File>) -> Result<Stdio, ToolError> {
    match file {
        Some(file) => file
            .try_clone()
            .map(Stdio::from)
            .map_err(|error| ToolError::new(error.to_string())),
        None => Ok(Stdio::piped()),
    }
}

fn remove_bash_artifacts(path: &JsString) -> Result<(), ToolError> {
    if let Some(error) = pi_js_compat::node_fs::node_path_argument_error(path) {
        return Err(ToolError::new(error.message));
    }
    let encoded = encode_node_utf8(path);
    let metadata = match std::fs::symlink_metadata(&encoded) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(error) => {
            return Err(ToolError::new(pi_js_compat::node_fs::node_fs_error(
                &error, "lstat", path,
            )));
        }
    };
    let (result, syscall) = if metadata.is_dir() {
        (std::fs::remove_dir_all(encoded), "rmdir")
    } else {
        (std::fs::remove_file(encoded), "unlink")
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ToolError::new(pi_js_compat::node_fs::node_fs_error(
            &error, syscall, path,
        ))),
    }
}

fn resolve_shell_executable(shell: &JsString, cwd: &JsString) -> JsString {
    if node_is_absolute(shell) || !shell.contains('/') {
        shell.clone()
    } else {
        node_join(cwd, shell)
    }
}

fn open_output_file(path: &JsString) -> Result<std::fs::File, ToolError> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(error) = pi_js_compat::node_fs::node_path_argument_error(path) {
        return Err(ToolError::new(error.message));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(encode_node_utf8(path))
        .map_err(|error| ToolError::new(pi_js_compat::node_fs::node_fs_error(&error, "open", path)))
}

fn spawn_output_poller(path: JsString, on_data: BashDataCallback) -> DurableOutputPoller {
    let offset = Arc::new(AtomicU64::new(0));
    let poll_offset = Arc::clone(&offset);
    let poll_path = path.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            if let Err(error) = poll_durable_output(&poll_path, &poll_offset, &on_data) {
                crate::utils::uncaught::throw_callback_uncaught(error);
            }
        }
    });
    DurableOutputPoller { path, offset, task }
}

struct DurableOutputPoller {
    path: JsString,
    offset: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}

impl DurableOutputPoller {
    fn poll_once(&self, on_data: &BashDataCallback) -> Result<(), CallbackError> {
        poll_durable_output(&self.path, &self.offset, on_data)
    }
}

fn poll_durable_output(path: &JsString, offset: &AtomicU64, on_data: &BashDataCallback) -> Result<(), CallbackError> {
    let bytes = std::fs::read(encode_node_utf8(path)).map_err(|error| {
        CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
            pi_js_compat::node_fs::node_read_error_record(
                &error,
                path,
                pi_js_compat::node_fs::NodeReadApi::ReadFileSync,
            ),
        ))
    })?;
    loop {
        let current = offset.load(Ordering::SeqCst);
        let length = bytes.len() as u64;
        if length <= current {
            return Ok(());
        }
        if offset
            .compare_exchange(current, length, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return on_data(&bytes[current as usize..]);
        }
    }
}

async fn wait_for_bash_timeout(deadline: Option<tokio::time::Instant>, handle: Option<&BashTimeoutHandle>) -> bool {
    let Some(deadline) = deadline else {
        return std::future::pending().await;
    };
    let signal = handle.expect("validated timeout has a handle").controller.signal();
    tokio::select! {
        () = tokio::time::sleep_until(deadline) => true,
        _ = signal.wait() => false,
    }
}

async fn wait_for_bash_adoption(
    adoption: &mut Option<BoxFuture<'static, Result<BashDetachedResult, ToolError>>>,
) -> Result<BashDetachedResult, ToolError> {
    adoption.as_mut().expect("adoption select is enabled").await
}

fn spawn_local_bash_wait(
    mut child: tokio::process::Child,
    stream_forwarder: Arc<Mutex<LocalBashStreamForwarder>>,
    on_data: BashDataCallback,
    process_started_at: Instant,
) -> BashProcessExit {
    let (sender, receiver) = tokio::sync::watch::channel(None);
    let callback_forwarder = stream_forwarder.clone();
    let callback = on_data.clone();
    let on_stream_data: ProcessStreamDataCallback = Arc::new(move |stream, bytes| {
        let complete = callback_forwarder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(stream, bytes);
        match complete {
            Some(bytes) if !bytes.is_empty() => callback(&bytes),
            _ => Ok(()),
        }
    });
    tokio::spawn(async move {
        let wait_result = crate::utils::child_process::wait_for_child_process_streaming_by_stream(
            &mut child,
            on_stream_data,
            process_started_at,
        )
        .await;
        let pending_streams = stream_forwarder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flush();
        if let Err(error) = forward_bash_stream_chunks(pending_streams, &on_data) {
            crate::utils::uncaught::throw_callback_uncaught(error);
        }
        let result = wait_result.map_err(|error| ToolError::new(error.to_string()));
        sender.send_replace(Some(result));
    });
    BashProcessExit { receiver }
}

#[derive(Default)]
struct Utf8BoundarySplitter {
    pending: Vec<u8>,
}

impl Utf8BoundarySplitter {
    fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut combined = std::mem::take(&mut self.pending);
        combined.extend_from_slice(bytes);
        let complete_length = complete_utf8_prefix_length(&combined);
        self.pending = combined.split_off(complete_length);
        combined
    }

    fn flush(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

struct LocalBashStreamForwarder {
    active: bool,
    stdout: Utf8BoundarySplitter,
    stderr: Utf8BoundarySplitter,
}

impl Default for LocalBashStreamForwarder {
    fn default() -> Self {
        Self {
            active: true,
            stdout: Utf8BoundarySplitter::default(),
            stderr: Utf8BoundarySplitter::default(),
        }
    }
}

impl LocalBashStreamForwarder {
    fn push(&mut self, stream: ProcessStream, bytes: &[u8]) -> Option<Vec<u8>> {
        if !self.active {
            return None;
        }
        let splitter = match stream {
            ProcessStream::Stdout => &mut self.stdout,
            ProcessStream::Stderr => &mut self.stderr,
        };
        Some(splitter.push(bytes))
    }

    fn deactivate(&mut self) -> [Vec<u8>; 2] {
        self.active = false;
        self.flush()
    }

    fn flush(&mut self) -> [Vec<u8>; 2] {
        [self.stdout.flush(), self.stderr.flush()]
    }
}

fn complete_utf8_prefix_length(bytes: &[u8]) -> usize {
    const MAX_UTF8_PENDING_BYTES: usize = 3;
    const CONTINUATION_MASK: u8 = 0b1100_0000;
    const CONTINUATION_PREFIX: u8 = 0b1000_0000;

    let scan_start = bytes.len().saturating_sub(MAX_UTF8_PENDING_BYTES);
    for index in (scan_start..bytes.len()).rev() {
        let byte = bytes[index];
        if byte & CONTINUATION_MASK == CONTINUATION_PREFIX {
            continue;
        }
        let sequence_length = match byte {
            0xF0..=u8::MAX => 4,
            0xE0..=0xEF => 3,
            0xC0..=0xDF => 2,
            _ => 1,
        };
        return if bytes.len() - index < sequence_length {
            index
        } else {
            bytes.len()
        };
    }
    bytes.len()
}

fn forward_bash_stream_chunks(chunks: [Vec<u8>; 2], on_data: &BashDataCallback) -> Result<(), CallbackError> {
    for bytes in chunks {
        if !bytes.is_empty() {
            on_data(&bytes)?;
        }
    }
    Ok(())
}
