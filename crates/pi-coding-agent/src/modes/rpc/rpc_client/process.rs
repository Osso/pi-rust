//! Child-process spawning, stdin/stderr pumps and exit publication.

use super::*;

pub(super) fn process_exit_error(exit: ExitInfo, stderr: &str) -> RpcClientError {
    RpcClientError::ProcessExited {
        code: exit.code,
        signal: exit.signal,
        stderr: stderr.to_owned(),
    }
}

pub(super) struct SpawnedProcess {
    child: tokio::process::Child,
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    #[cfg(unix)]
    pid: u32,
}

fn spawn_arguments(options: &RpcClientOptions) -> Vec<JsString> {
    let mut args = options.node_args.clone();
    args.push(options.cli_path.clone().unwrap_or_else(|| "dist/cli.js".into()));
    args.extend(["--mode".into(), "rpc".into()]);
    if let Some(provider) = options.provider.as_ref().filter(|value| !value.is_empty()) {
        args.extend(["--provider".into(), provider.clone()]);
    }
    if let Some(model) = options.model.as_ref().filter(|value| !value.is_empty()) {
        args.extend(["--model".into(), model.clone()]);
    }
    args.extend(options.args.iter().cloned());
    args
}

fn validate_spawn_options(
    file: &JsString,
    args: &[JsString],
    options: &RpcClientOptions,
    env: &pi_js_compat::js_json::JsObject,
) -> Result<(), RpcClientError> {
    use pi_js_compat::node_child_process::{validate_spawn_arguments, validate_string_argument};
    validate_spawn_arguments(file, args).map_err(RpcClientError::Native)?;
    if let Some(cwd) = &options.cwd {
        validate_string_argument(
            "options.cwd",
            "must be a string, Uint8Array, or URL without null bytes",
            cwd,
        )
        .map_err(RpcClientError::Native)?;
    }
    for (key, value) in js_json::object_entries_lossless(env) {
        let label = pi_js_compat::js_format!("options.env['{}']", key);
        validate_string_argument(&label, "must be a string without null bytes", key).map_err(RpcClientError::Native)?;
        let value = value.as_string().expect("spawn environment values are strings");
        validate_string_argument(&label, "must be a string without null bytes", value)
            .map_err(RpcClientError::Native)?;
    }
    Ok(())
}

fn load_spawn_environment(options: &RpcClientOptions) -> pi_js_compat::js_json::JsObject {
    let mut env: pi_js_compat::js_json::JsObject = pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), JsValue::String(value.into())))
        .collect();
    env.extend(
        options
            .env
            .iter()
            .map(|(key, value)| (key.clone(), JsValue::String(value.clone()))),
    );
    env
}

fn build_spawn_command(
    options: &RpcClientOptions,
    executable: &JsString,
    args: &[JsString],
    env: &pi_js_compat::js_json::JsObject,
) -> Command {
    let mut command = Command::new(encode_node_utf8(executable));
    command.args(args.iter().map(encode_node_utf8));
    if let Some(cwd) = &options.cwd {
        command.current_dir(encode_node_utf8(cwd));
    }
    command
        .env_clear()
        .envs(js_json::object_entries_lossless(env).into_iter().map(|(key, value)| {
            (
                encode_node_utf8(key),
                encode_node_utf8(value.as_string().expect("spawn environment value")),
            )
        }));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

pub(super) fn spawn_process(options: &RpcClientOptions, stderr: String) -> Result<SpawnedProcess, RpcClientError> {
    let executable = options.executable_path.clone().unwrap_or_else(|| "node".into());
    let args = spawn_arguments(options);
    let env = load_spawn_environment(options);
    validate_spawn_options(&executable, &args, options, &env)?;
    let mut command = build_spawn_command(options, &executable, &args, &env);
    let mut child = command.spawn().map_err(|error| {
        let record = pi_js_compat::node_fs::node_spawn_error_record(&error, &executable);
        if pi_js_compat::node_child_process::spawn_error_is_async(&error) {
            RpcClientError::ProcessError {
                message: record.message,
                stderr,
            }
        } else {
            RpcClientError::Native(Box::new(record.into()))
        }
    })?;
    let stdin = child.stdin.take().expect("piped child stdin must exist");
    let stdout = child.stdout.take().expect("piped child stdout must exist");
    let stderr = child.stderr.take().expect("piped child stderr must exist");
    Ok(SpawnedProcess {
        #[cfg(unix)]
        pid: child.id().expect("spawned child must have a pid"),
        child,
        stdin,
        stdout,
        stderr,
    })
}

pub(super) fn install_process(
    inner: &Arc<ClientInner>,
    generation: u64,
    spawned: SpawnedProcess,
    process: &mut ProcessState,
) {
    // Node installs these listeners in one stack before any child callback can run.
    let mut sync = inner.sync.lock().expect("sync state poisoned");
    sync.active_generation = Some(generation);
    sync.process_error_listener = true;
    let (exit_sender, exit_receiver) = watch::channel(None);

    let stderr_inner = Arc::clone(inner);
    tokio::spawn(async move {
        read_stderr(stderr_inner, spawned.stderr).await;
    });

    let reader_inner = Arc::clone(inner);
    let reader = attach_jsonl_line_reader(spawned.stdout, move |line| {
        reader_inner.handle_line(&line);
        Ok(())
    });

    let wait_inner = Arc::clone(inner);
    #[cfg(windows)]
    let (kill_sender, kill_receiver) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        #[cfg(unix)]
        let status = wait_child(spawned.child).await;
        #[cfg(windows)]
        let status = wait_child(spawned.child, kill_receiver).await;
        publish_exit(wait_inner, generation, exit_sender, status);
    });

    process.child = Some(ProcessHandle {
        #[cfg(unix)]
        pid: spawned.pid,
        #[cfg(windows)]
        kill: kill_sender,
        generation,
        exit: exit_receiver,
    });
    let (stdin_sender, stdin_receiver) = mpsc::unbounded_channel();
    tokio::spawn(write_stdin(
        Arc::clone(inner),
        generation,
        spawned.stdin,
        stdin_receiver,
    ));
    process.reader = Some(reader);
    sync.stdin = Some(stdin_sender);
}

/// Unix signals the child by PID, so waiting needs no kill channel.
#[cfg(unix)]
async fn wait_child(mut child: tokio::process::Child) -> std::io::Result<std::process::ExitStatus> {
    child.wait().await
}

/// Waits for the owned child and serves kill requests while it is still running.
#[cfg(windows)]
async fn wait_child(
    mut child: tokio::process::Child,
    mut kills: mpsc::UnboundedReceiver<KillRequest>,
) -> std::io::Result<std::process::ExitStatus> {
    loop {
        tokio::select! {
            status = child.wait() => return status,
            Some(reply) = kills.recv() => {
                let _ = reply.send(child.start_kill());
            }
        }
    }
}

/// Removes a request's correlation when its awaiting future ends for any reason.
pub(super) struct PendingRelease<'a> {
    pub(super) inner: &'a ClientInner,
    pub(super) id: &'a str,
}

impl Drop for PendingRelease<'_> {
    fn drop(&mut self) {
        if let Ok(mut sync) = self.inner.sync.lock() {
            sync.pending.remove(self.id);
        }
    }
}

async fn write_stdin(
    inner: Arc<ClientInner>,
    generation: u64,
    mut writer: ChildStdin,
    mut lines: mpsc::UnboundedReceiver<StdinWrite>,
) {
    while let Some(write) = lines.recv().await {
        let StdinWrite { line, written } = write;
        if let Err(error) = writer.write_all(line.as_bytes()).await {
            reject_stdin_write(&inner, generation, &error, written);
            return;
        }
        if let Some(written) = written {
            let _ = written.send(Ok(()));
        }
    }
}

fn reject_stdin_write(
    inner: &ClientInner,
    generation: u64,
    error: &std::io::Error,
    written: Option<oneshot::Sender<Result<(), RpcClientError>>>,
) {
    let mut sync = inner.sync.lock().expect("sync state poisoned");
    let failure = sync.exit_error.clone().unwrap_or_else(|| RpcClientError::StdinError {
        message: encode_node_utf8(&pi_js_compat::node_fs::node_stream_error_record(error, "write").message),
        stderr: sync.stderr.clone(),
    });
    if let Some(written) = written {
        let _ = written.send(Err(failure.clone()));
    }
    if sync.active_generation == Some(generation) {
        sync.exit_error = Some(failure.clone());
        reject_pending(&mut sync, &failure);
    }
}

async fn read_stderr(inner: Arc<ClientInner>, mut reader: impl AsyncRead + Unpin) {
    let mut buffer = vec![0_u8; STDERR_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => return,
            Err(error) => crate::utils::uncaught::throw_native_uncaught(
                pi_js_compat::node_fs::node_stream_error_record(&error, "read").into(),
            ),
            Ok(bytes_read) => {
                let chunk = &buffer[..bytes_read];
                inner
                    .sync
                    .lock()
                    .expect("sync state poisoned")
                    .stderr
                    .push_str(&String::from_utf8_lossy(chunk));
                if let Err(error) = write_stderr_chunk(chunk) {
                    crate::utils::uncaught::throw_native_uncaught(error);
                }
            }
        }
    }
}

#[cfg(unix)]
fn read_stderr_stream_socket(stderr: &std::io::Stderr) -> bool {
    let Ok(socket_type) = rustix::net::sockopt::socket_type(stderr) else {
        return false;
    };
    let Ok(address) = rustix::net::getsockname(stderr) else {
        return false;
    };
    socket_type == rustix::net::SocketType::STREAM
        && matches!(
            address.address_family(),
            rustix::net::AddressFamily::INET | rustix::net::AddressFamily::INET6 | rustix::net::AddressFamily::UNIX
        )
}

/// Windows stderr is a console or pipe stream; write errors use Node's pipe record.
#[cfg(windows)]
fn write_stderr_chunk(chunk: &[u8]) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
    std::io::stderr()
        .write_all(chunk)
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).into())
}

#[cfg(unix)]
fn write_stderr_chunk(chunk: &[u8]) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
    use std::io::IsTerminal as _;
    let mut stderr = std::io::stderr();
    // Node creates a dummy writable when guessHandleType cannot classify fd2.
    let Ok(stat) = rustix::fs::fstat(&stderr) else {
        return Ok(());
    };
    let is_stream = match rustix::fs::FileType::from_raw_mode(stat.st_mode) {
        rustix::fs::FileType::Socket if read_stderr_stream_socket(&stderr) => true,
        rustix::fs::FileType::Fifo => true,
        rustix::fs::FileType::RegularFile | rustix::fs::FileType::CharacterDevice => stderr.is_terminal(),
        _ => return Ok(()),
    };
    stderr.write_all(chunk).map_err(|error| {
        if is_stream {
            pi_js_compat::node_fs::node_pipe_write_error_record(&error)
        } else {
            pi_js_compat::node_fs::node_file_write_error_record(&error)
        }
        .into()
    })
}

pub(super) fn publish_exit(
    inner: Arc<ClientInner>,
    generation: u64,
    sender: watch::Sender<Option<ExitInfo>>,
    status: std::io::Result<std::process::ExitStatus>,
) {
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            publish_process_error(
                &inner,
                generation,
                pi_js_compat::node_fs::node_stream_error_record(&error, "wait").into(),
            );
            return;
        }
    };
    let info = exit_info(&status);
    {
        let mut sync = inner.sync.lock().expect("sync state poisoned");
        if sync.active_generation == Some(generation) {
            sync.exit = Some(info);
            sync.stdin = None;
            let error = process_exit_error(info, &sync.stderr);
            sync.exit_error = Some(error.clone());
            reject_pending(&mut sync, &error);
        }
    }
    let _ = sender.send(Some(info));
}

pub(super) fn publish_process_error(
    inner: &Arc<ClientInner>,
    generation: u64,
    native: pi_js_compat::node_error::NativeNodeError,
) {
    let mut sync = inner.sync.lock().expect("sync state poisoned");
    if sync.active_generation != Some(generation) {
        return;
    }
    if !sync.process_error_listener {
        drop(sync);
        crate::utils::uncaught::throw_native_uncaught(native);
    }
    sync.process_error_listener = false;
    let error = RpcClientError::ProcessError {
        message: native.message,
        stderr: sync.stderr.clone(),
    };
    sync.exit_error = Some(error.clone());
    reject_pending(&mut sync, &error);
}

pub(super) async fn wait_for_exit(receiver: &mut watch::Receiver<Option<ExitInfo>>, timeout: Duration) -> bool {
    matches!(
        tokio::time::timeout(timeout, receiver.wait_for(Option::is_some)).await,
        Ok(Ok(_))
    )
}
