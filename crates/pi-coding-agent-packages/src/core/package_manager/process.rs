//! Package command processes: bounded concurrency, spawning, output capture and environment restore.

use super::*;

pub(super) async fn run_with_concurrency<F, Fut, T>(tasks: Vec<F>, limit: usize) -> Result<Vec<T>, PackageManagerError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, PackageManagerError>> + Send + 'static,
    T: Send + 'static,
{
    let worker_count = limit.max(1).min(tasks.len());
    let tasks = Arc::new(Mutex::new(tasks.into_iter().enumerate().collect()));
    let mut workers: stream::FuturesUnordered<_> = (0..worker_count)
        .map(|_| tokio::spawn(run_package_worker(Arc::clone(&tasks))))
        .collect();
    let mut indexed = Vec::new();
    while let Some(result) = workers.next().await {
        indexed.extend(result.map_err(|error| PackageManagerError::new(error.to_string()))??);
    }
    // Dropping JoinHandles on rejection detaches surviving workers, like Promise.all.
    indexed.sort_by_key(|(index, _)| *index);
    Ok(indexed.into_iter().map(|(_, value)| value).collect())
}

async fn run_package_worker<F, Fut, T>(
    tasks: Arc<Mutex<std::collections::VecDeque<(usize, F)>>>,
) -> Result<Vec<(usize, T)>, PackageManagerError>
where
    F: FnOnce() -> Fut + Send,
    Fut: Future<Output = Result<T, PackageManagerError>> + Send,
{
    let mut results = Vec::new();
    loop {
        let task = tasks.lock().unwrap().pop_front();
        let Some((index, task)) = task else {
            return Ok(results);
        };
        results.push((index, task().await?));
    }
}

#[derive(Default)]
struct CapturedText {
    stdout: JsString,
    stderr: JsString,
}

async fn append_capture_chunks(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    output: &mut JsString,
) -> std::io::Result<()> {
    const READ_BUFFER_BYTES: usize = 8192;
    let mut bytes = [0; READ_BUFFER_BYTES];
    loop {
        let count = reader.read(&mut bytes).await?;
        if count == 0 {
            return Ok(());
        }
        output.push_str(String::from_utf8_lossy(&bytes[..count]).as_ref());
    }
}

async fn wait_capture_close(
    child: &mut Child,
    stdout: &mut tokio::process::ChildStdout,
    stderr: &mut tokio::process::ChildStderr,
    output: &mut CapturedText,
) -> std::io::Result<std::process::ExitStatus> {
    let (_, _, status) = tokio::try_join!(
        append_capture_chunks(stdout, &mut output.stdout),
        append_capture_chunks(stderr, &mut output.stderr),
        child.wait(),
    )?;
    Ok(status)
}

async fn wait_capture_close_with_timeout(
    child: &mut Child,
    stdout: &mut tokio::process::ChildStdout,
    stderr: &mut tokio::process::ChildStderr,
    output: &mut CapturedText,
    timeout_ms: Option<u64>,
) -> std::io::Result<(std::process::ExitStatus, bool)> {
    let Some(timeout) = timeout_ms else {
        return wait_capture_close(child, stdout, stderr, output)
            .await
            .map(|status| (status, false));
    };
    if let Ok(status) = tokio::time::timeout(
        Duration::from_millis(timeout),
        wait_capture_close(child, stdout, stderr, output),
    )
    .await
    {
        status.map(|status| (status, false))
    } else {
        terminate_child(child);
        // Reads and wait are cancel-safe; decoded text stays in `output`,
        // and an already-reaped child retains its cached exit status.
        wait_capture_close(child, stdout, stderr, output)
            .await
            .map(|status| (status, true))
    }
}

fn capture_exit_result(
    command: &JsString,
    args: &[JsString],
    status: std::process::ExitStatus,
    output: CapturedText,
) -> Result<JsString, PackageManagerError> {
    if status.success() {
        return Ok(output.stdout.trim());
    }
    let exit_status = if let Some(code) = status.code() {
        js_format!("code {}", code)
    } else {
        js_format!("signal {}", crate::utils::child_process::exit_signal_name(&status))
    };
    let detail = if output.stderr.is_empty() {
        output.stdout
    } else {
        output.stderr
    };
    Err(PackageManagerError::new(js_format!(
        "{} {} failed with {}: {}",
        command,
        JsString::join(args.iter().cloned(), " "),
        exit_status,
        detail
    )))
}

fn validate_command_arguments(
    command: &JsString,
    args: &[JsString],
    cwd: Option<&JsString>,
    env: &[(String, JsString)],
) -> Result<(), PackageManagerError> {
    use pi_js_compat::node_child_process::{validate_spawn_arguments, validate_string_argument};
    validate_spawn_arguments(command, args).map_err(|error| PackageManagerError::from(*error))?;
    if let Some(cwd) = cwd {
        validate_string_argument(
            "options.cwd",
            "must be a string, Uint8Array, or URL without null bytes",
            cwd,
        )
        .map_err(|error| PackageManagerError::from(*error))?;
    }
    for (name, value) in env {
        let label = format!("options.env['{name}']");
        let reason = "must be a string without null bytes";
        validate_string_argument(&label, reason, &name.clone().into())
            .map_err(|error| PackageManagerError::from(*error))?;
        validate_string_argument(&label, reason, value).map_err(|error| PackageManagerError::from(*error))?;
    }
    Ok(())
}

fn package_spawn_error(error: &std::io::Error, command: &JsString, args: &[JsString]) -> PackageManagerError {
    let record = pi_js_compat::node_fs::node_spawn_error_record(error, command);
    let deferred = record.path.is_some();
    let native = pi_js_compat::node_error::NativeNodeError::from(record);
    if deferred {
        native.with_property("spawnargs", js_json!(args)).into()
    } else {
        native.into()
    }
}

// Restore the launch environment only when the modeled environment is empty.
fn read_package_command_env() -> Vec<(String, JsString)> {
    let env: Vec<_> = pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(name, value)| (name, JsString::from(value)))
        .collect();
    if !cfg!(target_os = "linux") || !env.is_empty() {
        return env;
    }
    restore_package_command_env(env)
}

#[cfg(not(target_os = "linux"))]
fn restore_package_command_env(env: Vec<(String, JsString)>) -> Vec<(String, JsString)> {
    env
}

#[cfg(target_os = "linux")]
fn restore_package_command_env(env: Vec<(String, JsString)>) -> Vec<(String, JsString)> {
    use std::os::unix::ffi::OsStringExt;
    let Ok(bytes) = std::fs::read("/proc/self/environ") else {
        return env;
    };
    let text = pi_js_compat::node_fs::decode_node_path(&std::ffi::OsString::from_vec(bytes));
    let mut restored: Vec<(String, JsString)> = Vec::new();
    for entry in text.to_utf8().expect("decoded OS bytes are scalar").split('\0') {
        let Some((name, value)) = entry.split_once('=') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if let Some((_, existing)) = restored.iter_mut().find(|(key, _)| key == name) {
            *existing = value.into();
        } else {
            restored.push((name.into(), value.into()));
        }
    }
    restored
}

fn spawn_inherit(
    command: &JsString,
    args: &[JsString],
    cwd: Option<&JsString>,
    redirect_stdout: bool,
) -> Result<Child, PackageManagerError> {
    let env = read_package_command_env();
    validate_command_arguments(command, args, cwd, &env)?;
    let mut process = tokio::process::Command::new(encode_node_utf8(command));
    process
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, encode_node_utf8(value))))
        .args(args.iter().map(encode_node_utf8))
        .stdin(if redirect_stdout {
            std::process::Stdio::null()
        } else {
            std::process::Stdio::inherit()
        })
        .stderr(std::process::Stdio::inherit());
    if redirect_stdout {
        process.stdout(stderr_redirect_stdout()?);
    } else {
        process.stdout(std::process::Stdio::inherit());
    }
    if let Some(cwd) = cwd {
        process.current_dir(encode_node_utf8(cwd));
    }
    process
        .spawn()
        .map_err(|error| package_spawn_error(&error, command, args))
}

fn spawn_capture(
    command: &JsString,
    args: &[JsString],
    cwd: Option<&JsString>,
    env: &[(String, JsString)],
) -> Result<Child, PackageManagerError> {
    let mut merged_env = read_package_command_env();
    for (name, value) in env {
        if let Some((_, existing)) = merged_env.iter_mut().find(|(key, _)| key == name) {
            *existing = value.clone();
        } else {
            merged_env.push((name.clone(), value.clone()));
        }
    }
    validate_command_arguments(command, args, cwd, &merged_env)?;
    let mut process = tokio::process::Command::new(encode_node_utf8(command));
    process
        .env_clear()
        .args(args.iter().map(encode_node_utf8))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (name, value) in merged_env {
        process.env(name, encode_node_utf8(&value));
    }
    if let Some(cwd) = cwd {
        process.current_dir(encode_node_utf8(cwd));
    }
    process
        .spawn()
        .map_err(|error| package_spawn_error(&error, command, args))
}

#[cfg(unix)]
fn stderr_redirect_stdout() -> Result<std::process::Stdio, PackageManagerError> {
    let stderr = rustix::io::dup(std::io::stderr()).map_err(std::io::Error::from)?;
    Ok(std::process::Stdio::from(stderr))
}

#[cfg(not(unix))]
fn stderr_redirect_stdout() -> Result<std::process::Stdio, PackageManagerError> {
    Ok(std::process::Stdio::inherit())
}

fn terminate_child(child: &mut Child) {
    if let Some(pid) = child.id()
        && let Some(pid) = rustix::process::Pid::from_raw(pid as i32)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        return;
    }
    let _ = child.start_kill();
}

impl DefaultPackageManager {
    pub(super) async fn run_command(
        &self,
        command: &JsString,
        args: &[JsString],
        cwd: Option<&JsString>,
    ) -> Result<(), PackageManagerError> {
        let mut child = spawn_inherit(command, args, cwd, is_stdout_taken_over())?;
        let status = child.wait().await?;
        if status.success() {
            return Ok(());
        }
        Err(PackageManagerError::new(js_format!(
            "{} {} failed with code {}",
            command,
            JsString::join(args.iter().cloned(), " "),
            status
                .code()
                .map_or_else(|| JsString::from("null"), |code| code.to_string().into())
        )))
    }

    pub(super) async fn run_command_capture(
        &self,
        command: &JsString,
        args: &[JsString],
        cwd: Option<&JsString>,
        timeout_ms: Option<u64>,
        env: &[(String, JsString)],
    ) -> Result<JsString, PackageManagerError> {
        let mut child = spawn_capture(command, args, cwd, env)?;
        let mut stdout = child.stdout.take().expect("capture stdout is piped");
        let mut stderr = child.stderr.take().expect("capture stderr is piped");
        let mut output = CapturedText::default();
        let (status, timed_out) =
            wait_capture_close_with_timeout(&mut child, &mut stdout, &mut stderr, &mut output, timeout_ms).await?;
        if timed_out {
            return Err(PackageManagerError::new(js_format!(
                "{} {} timed out after {}ms",
                command,
                JsString::join(args.iter().cloned(), " "),
                timeout_ms.expect("configured timeout fired")
            )));
        }
        capture_exit_result(command, args, status, output)
    }

    pub(super) fn run_command_sync(command: &JsString, args: &[JsString]) -> Result<JsString, PackageManagerError> {
        let env = read_package_command_env();
        validate_command_arguments(command, args, None, &env)?;
        let output = std::process::Command::new(encode_node_utf8(command))
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, encode_node_utf8(value))))
            .args(args.iter().map(encode_node_utf8))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let stdout = JsString::from(String::from_utf8_lossy(&output.stdout).as_ref());
                let stderr = JsString::from(String::from_utf8_lossy(&output.stderr).as_ref());
                let value = if stdout.is_empty() { stderr } else { stdout };
                Ok(value.trim())
            }
            Ok(output) => {
                let stdout = JsString::from(String::from_utf8_lossy(&output.stdout).as_ref());
                let stderr = JsString::from(String::from_utf8_lossy(&output.stderr).as_ref());
                let detail = if stderr.is_empty() { stdout } else { stderr };
                Err(PackageManagerError::new(js_format!(
                    "Failed to run {} {}: {}",
                    command,
                    JsString::join(args.iter().cloned(), " "),
                    detail
                )))
            }
            Err(error) => Err(PackageManagerError::new(js_format!(
                "Failed to run {} {}: {}",
                command,
                JsString::join(args.iter().cloned(), " "),
                node_spawn_error_message("spawnSync", command, &error)
            ))),
        }
    }
}
