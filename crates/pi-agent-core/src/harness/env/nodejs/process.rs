//! Child-process execution for `NodeExecutionEnv::exec`: cwd resolution, stdout/stderr streaming, stdin, exit waiting with timeout and abort, environment building and spawn validation.

use super::*;

pub(super) fn resolve_exec_cwd(
    env_cwd: &JsString,
    requested_cwd: Option<&JsString>,
) -> Result<JsString, NodeRejection> {
    match requested_cwd {
        Some(path) if !path.is_empty() => resolve_path(env_cwd, path),
        _ => Ok(env_cwd.to_owned()),
    }
}

pub(super) struct StreamTasks {
    stdin_write: Option<BoxFuture<'static, ()>>,
    pub(super) stdout_task: Option<tokio::task::JoinHandle<()>>,
    pub(super) stderr_task: Option<tokio::task::JoinHandle<()>>,
    receiver: UnboundedReceiver<StreamEvent>,
    pub(super) stdout: Arc<Mutex<String>>,
    pub(super) stderr: Arc<Mutex<String>>,
}

pub(super) fn start_stream_tasks(
    child: &mut tokio::process::Child,
    command: &JsString,
    on_stdout: Option<Arc<ShellOutputHandler>>,
    on_stderr: Option<Arc<ShellOutputHandler>>,
) -> StreamTasks {
    let stdout = Arc::new(Mutex::new(String::new()));
    let stderr = Arc::new(Mutex::new(String::new()));
    let (sender, receiver) = mpsc::unbounded_channel();
    let stdout_task = child.stdout.take().map(|reader| {
        tokio::spawn(read_stream(
            reader,
            StreamKind::Stdout,
            Arc::clone(&stdout),
            on_stdout,
            sender.clone(),
        ))
    });
    let stderr_task = child.stderr.take().map(|reader| {
        tokio::spawn(read_stream(
            reader,
            StreamKind::Stderr,
            Arc::clone(&stderr),
            on_stderr,
            sender,
        ))
    });
    StreamTasks {
        stdin_write: prepare_stdin_write(child, command),
        stdout_task,
        stderr_task,
        receiver,
        stdout,
        stderr,
    }
}

fn prepare_stdin_write(child: &mut tokio::process::Child, command: &JsString) -> Option<BoxFuture<'static, ()>> {
    let mut stdin = child.stdin.take()?;
    let bytes = encode_node_utf8(command).into_bytes();
    Some(Box::pin(async move {
        // Ignore stdin write errors, including EPIPE.
        let _ = stdin.write_all(&bytes).await;
    }))
}

async fn finish_stdin_write(write: &mut Option<BoxFuture<'static, ()>>) {
    if let Some(write) = write {
        write.await;
    }
}

pub(super) struct ExitWait {
    status: Result<std::process::ExitStatus, std::io::Error>,
    timed_out: bool,
    aborted: bool,
    callback_error: Option<JsString>,
}

#[derive(Default)]
struct WaitFlags {
    timed_out: bool,
    aborted: bool,
    callback_error: Option<JsString>,
}

pub(super) async fn wait_for_exit(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
    timeout_ms: Option<f64>,
    abort: Option<AbortSignal>,
    tasks: &mut StreamTasks,
) -> ExitWait {
    let deadline = timeout_ms.map(|millis| {
        tokio::time::Instant::now()
            + Duration::from_millis(pi_js_compat::node_timers::normalize_timeout_delay(millis) as u64)
    });
    let mut flags = WaitFlags::default();
    let mut done = [false, false];
    let status = wait_for_status(child, pid, deadline, abort.as_ref(), tasks, &mut done, &mut flags).await;
    ExitWait {
        status,
        timed_out: flags.timed_out,
        aborted: flags.aborted,
        callback_error: flags.callback_error,
    }
}

async fn wait_for_status(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
    deadline: Option<tokio::time::Instant>,
    abort: Option<&AbortSignal>,
    tasks: &mut StreamTasks,
    done: &mut [bool; 2],
    flags: &mut WaitFlags,
) -> Result<std::process::ExitStatus, std::io::Error> {
    let mut killed_for_callback = false;
    let mut status = None;
    let mut stdin_done = tasks.stdin_write.is_none();
    loop {
        if stdin_done
            && done[0]
            && done[1]
            && let Some(status) = status.take()
        {
            return status;
        }
        tokio::select! {
            result = child.wait(), if status.is_none() => {
                status = Some(result);
                // Node destroys stdin on exit, even when an inherited reader keeps the pipe open.
                tasks.stdin_write = None;
                stdin_done = true;
            }
            () = finish_stdin_write(&mut tasks.stdin_write), if !stdin_done => stdin_done = true,
            _ = sleep_until_deadline(deadline), if !flags.timed_out => {
                flags.timed_out = true;
                kill_if_running(pid);
            }
            _ = cancel_on_abort(abort), if !flags.aborted => {
                flags.aborted = true;
                kill_if_running(pid);
            }
            event = tasks.receiver.recv(), if !(done[0] && done[1]) => {
                apply_stream_event(event, done, &mut flags.callback_error);
                if flags.callback_error.is_some() && !killed_for_callback {
                    killed_for_callback = true;
                    kill_if_running(pid);
                }
            }
        }
    }
}

async fn sleep_until_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending::<()>().await,
    }
}

async fn cancel_on_abort(abort: Option<&AbortSignal>) {
    match abort {
        Some(token) => {
            token.wait().await;
        }
        None => std::future::pending::<()>().await,
    }
}

fn kill_if_running(pid: Option<u32>) {
    if let Some(pid) = pid {
        kill_process_tree(pid);
    }
}

pub(super) fn abort_stream_task(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
    }
}

pub(super) fn exec_outcome_to_result(
    wait: ExitWait,
    stdout: Arc<Mutex<String>>,
    stderr: Arc<Mutex<String>>,
    options: &ShellExecOptions,
) -> Result<ShellExecResult, ExecutionError> {
    if let Some(message) = wait.callback_error {
        let cause = NativeNodeError::new("Error", message.clone());
        return Err(ExecutionError::new(
            ExecutionErrorCode::CallbackError,
            message,
            Some(Box::new(cause)),
        ));
    }
    if wait.timed_out {
        return Err(ExecutionError::new(
            ExecutionErrorCode::Timeout,
            format!("timeout:{}", js_number_to_string(options.timeout.unwrap_or_default())),
            None,
        ));
    }
    let cancelled = options.abort.as_ref().is_some_and(AbortSignal::aborted);
    if wait.aborted || cancelled {
        return Err(ExecutionError::new(ExecutionErrorCode::Aborted, "aborted", None));
    }
    let status = wait.status.map_err(|error| {
        ExecutionError::new(ExecutionErrorCode::SpawnError, error.to_string(), Some(Box::new(error)))
    })?;
    Ok(ShellExecResult {
        stdout: stdout.lock().expect("stdout lock").clone(),
        stderr: stderr.lock().expect("stderr lock").clone(),
        exit_code: status.code().unwrap_or(0),
    })
}

#[derive(Debug, Clone, Copy)]
pub(super) enum StreamKind {
    Stdout,
    Stderr,
}

pub(super) struct StreamEvent {
    kind: StreamKind,
    result: Result<(), JsString>,
    complete: bool,
}

fn apply_stream_event(event: Option<StreamEvent>, done: &mut [bool; 2], callback_error: &mut Option<JsString>) -> bool {
    let Some(event) = event else {
        return true;
    };
    done[match event.kind {
        StreamKind::Stdout => 0,
        StreamKind::Stderr => 1,
    }] |= event.complete;
    if let Err(message) = event.result {
        *callback_error = Some(message);
    }
    false
}

pub(super) async fn read_stream<R>(
    mut reader: R,
    kind: StreamKind,
    shared: Arc<Mutex<String>>,
    callback: Option<Arc<ShellOutputHandler>>,
    sender: UnboundedSender<StreamEvent>,
) where
    R: AsyncRead + Unpin,
{
    let mut decoder = pi_js_compat::node_string_decoder::NodeStringDecoder::new();
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => {
                let text = decoder.push(&buffer[..read]);
                deliver_chunk(kind, &text, &shared, callback.as_ref(), &sender);
            }
            Err(error) => {
                let _ = sender.send(StreamEvent {
                    kind,
                    result: Err(error.to_string().into()),
                    complete: true,
                });
                return;
            }
        }
    }
    let tail = decoder.finish();
    deliver_chunk(kind, &tail, &shared, callback.as_ref(), &sender);
    let _ = sender.send(StreamEvent {
        kind,
        result: Ok(()),
        complete: true,
    });
}

fn deliver_chunk(
    kind: StreamKind,
    text: &str,
    shared: &Arc<Mutex<String>>,
    callback: Option<&Arc<ShellOutputHandler>>,
    sender: &UnboundedSender<StreamEvent>,
) {
    if text.is_empty() {
        return;
    }
    shared.lock().expect("stream text lock").push_str(text);
    if let Some(callback) = callback
        && let Err(message) = callback(text)
    {
        let _ = sender.send(StreamEvent {
            kind,
            result: Err(message),
            complete: false,
        });
    }
}

pub(super) fn resolve_timeout_ms(timeout: Option<f64>) -> Result<Option<f64>, ExecutionError> {
    let Some(timeout) = timeout else {
        return Ok(None);
    };
    if !timeout.is_finite() || timeout <= 0.0 {
        return Err(ExecutionError::new(
            ExecutionErrorCode::Timeout,
            "Invalid timeout: must be a positive number of seconds",
            None,
        ));
    }
    let timeout_ms = timeout * 1000.0;
    if timeout_ms > MAX_TIMEOUT_MS {
        return Err(ExecutionError::new(
            ExecutionErrorCode::Timeout,
            format!(
                "Invalid timeout: maximum is {} seconds",
                js_number_to_string(MAX_TIMEOUT_SECONDS)
            ),
            None,
        ));
    }
    Ok(Some(timeout_ms))
}

pub(super) fn build_env(
    shell_env: &IndexMap<String, Option<JsString>>,
    extra_env: Option<&IndexMap<String, JsString>>,
) -> IndexMap<String, Option<JsString>> {
    let mut environment: IndexMap<_, _> = pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key, Some(value.into())))
        .collect();
    environment.extend(shell_env.iter().map(|(key, value)| (key.clone(), value.clone())));
    if let Some(extra_env) = extra_env {
        environment.extend(extra_env.iter().map(|(key, value)| (key.clone(), Some(value.clone()))));
    }
    let names = environment
        .keys()
        .map(|key| (key.clone(), serde_json::Value::Null))
        .collect();
    pi_js_compat::js_json::object_entries(&names)
        .into_iter()
        .map(|(key, _)| {
            (
                key.clone(),
                environment.get(key).expect("enumerated environment key").clone(),
            )
        })
        .collect()
}

pub(super) fn validate_spawn_arguments(
    command: Option<&JsString>,
    cwd: &JsString,
    env: &IndexMap<String, Option<JsString>>,
) -> Result<(), ExecutionError> {
    if let Some(command) = command {
        validate_spawn_string("args[1]", "must be a string without null bytes", command)?;
    }
    validate_spawn_string(
        "options.cwd",
        "must be a string, Uint8Array, or URL without null bytes",
        cwd,
    )?;
    for (key, value) in env {
        if let Some(value) = value {
            let name = format!("options.env['{key}']");
            validate_spawn_string(&name, "must be a string without null bytes", &key.as_str().into())?;
            validate_spawn_string(&name, "must be a string without null bytes", value)?;
        }
    }
    Ok(())
}

fn validate_spawn_string(name: &str, reason: &str, value: &JsString) -> Result<(), ExecutionError> {
    pi_js_compat::node_child_process::validate_string_argument(name, reason, value)
        .map_err(|cause| ExecutionError::new(ExecutionErrorCode::SpawnError, cause.message.clone(), Some(cause)))
}
