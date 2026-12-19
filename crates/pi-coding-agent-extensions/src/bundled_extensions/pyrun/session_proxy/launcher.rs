//! Starts or joins one detached proxy process per socket: launches it through a shell, hands it the private config on stdin and waits until its socket accepts connections.

use super::*;

fn start_or_join_pyrun_proxy(
    socket_path: &Path,
    target: &PyrunSessionProxyTarget,
    executable: PathBuf,
) -> Arc<ProxyStart> {
    let mut starts = PROXY_STARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(start) = starts.get(socket_path) {
        return Arc::clone(start);
    }
    let start = Arc::new(ProxyStart {
        result: std::sync::OnceLock::new(),
        ready: tokio::sync::Notify::new(),
    });
    starts.insert(socket_path.to_owned(), Arc::clone(&start));
    drop(starts);

    let socket_path = socket_path.to_owned();
    let target = target.clone();
    let worker_start = Arc::clone(&start);
    tokio::task::spawn_blocking(move || {
        let result = start_pyrun_session_proxy(&socket_path, &target, &executable);
        let _ = worker_start.result.set(result);
        worker_start.ready.notify_waiters();
    });
    start
}

async fn wait_for_proxy_start(start: &ProxyStart) -> Result<(), JsString> {
    loop {
        let notified = start.ready.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(result) = start.result.get() {
            return result.clone();
        }
        notified.await;
    }
}

fn remove_finished_proxy_start(socket_path: &Path, start: &Arc<ProxyStart>) {
    let mut starts = PROXY_STARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if starts
        .get(socket_path)
        .is_some_and(|current| Arc::ptr_eq(current, start))
    {
        starts.remove(socket_path);
    }
}

/// `ensurePyrunSessionProxy`: reuse a listening proxy or start one detached process.
pub async fn ensure_pyrun_session_proxy(target: PyrunSessionProxyTarget) -> Result<PathBuf, JsString> {
    let executable =
        crate::core::self_restart::startup_executable_path().map_err(|error| JsString::from(error.to_string()))?;
    ensure_pyrun_session_proxy_with_executable(target, executable).await
}

/// Starts the proxy with an explicit executable. Integration tests use the real `pi` binary.
pub async fn ensure_pyrun_session_proxy_with_executable(
    target: PyrunSessionProxyTarget,
    executable: PathBuf,
) -> Result<PathBuf, JsString> {
    let socket_path = session_socket_path(&target)?;
    if can_connect(&socket_path).await {
        return Ok(socket_path);
    }
    let start = start_or_join_pyrun_proxy(&socket_path, &target, executable);
    let result = wait_for_proxy_start(&start).await;
    remove_finished_proxy_start(&socket_path, &start);
    result?;
    if !can_connect(&socket_path).await {
        return Err(js_format!(
            "Pyrun session proxy did not start: {}",
            socket_path.display().to_string()
        ));
    }
    Ok(socket_path)
}

fn start_pyrun_session_proxy(
    socket_path: &Path,
    target: &PyrunSessionProxyTarget,
    executable: &Path,
) -> Result<(), JsString> {
    let log_path = socket_path.with_extension("log");
    let log = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&log_path)
        .map_err(|error| JsString::from(error.to_string()))?;
    let owner =
        crate::core::runtime_process::read_process_identity(std::process::id()).map_err(|error| error.message)?;
    let config = PyrunSessionProxyConfig {
        owner,
        runner_options: target.runner_options.clone(),
        socket_path: socket_path.to_path_buf(),
    };
    let config_json = js_json::to_value(&config).map_err(|error| JsString::from(error.to_string()))?;
    let mut launcher = spawn_pyrun_session_proxy(executable, target, &log_path, log)?;
    write_pyrun_session_proxy_config(&mut launcher, &config_json)?;
    let proxy_pid = read_launched_proxy_pid(&mut launcher)?;
    let identity = crate::core::runtime_process::read_process_identity(proxy_pid).map_err(|error| error.message)?;
    wait_for_pyrun_session_proxy(proxy_pid, socket_path, &log_path)?;
    let root = crate::config::get_user_state_root().map_err(|error| error.message().clone())?;
    let db = crate::core::session_control_db::get_control_db_path(&root);
    crate::core::session_control_db::record_tool_pyrun_proxy(
        &db,
        &target.session_path,
        &socket_path.to_string_lossy(),
        &identity,
    )
    .map_err(|error| error.message().clone())
}

const PROXY_LAUNCH_SCRIPT: &str = r#"exec 4<&0; log=$1; shift; "$@" <&4 4<&- >>"$log" 2>&1 & echo $!"#;

/// The tool identity and computer use variables the runner options carry for the proxy.
fn proxy_tool_env(target: &PyrunSessionProxyTarget) -> Vec<(&'static str, String)> {
    use crate::utils::shell::{COMPUTER_USE_ENV, TOOL_NAME_ENV, TOOL_SESSION_ID_ENV};
    [TOOL_SESSION_ID_ENV, TOOL_NAME_ENV, COMPUTER_USE_ENV]
        .into_iter()
        .filter_map(|key| {
            let value = target.runner_options.env.as_ref()?.get(key)?;
            Some((key, js_json::encode_node_utf8(value)))
        })
        .collect()
}

fn spawn_pyrun_session_proxy(
    executable: &Path,
    target: &PyrunSessionProxyTarget,
    log_path: &Path,
    log: std::fs::File,
) -> Result<Child, JsString> {
    use crate::utils::shell::COMPUTER_USE_ENV;
    let tool_env = proxy_tool_env(target);
    let session_directory = node_dirname(&target.session_path);
    let invocation = proxy_runner_invocation(executable);
    pi_js_compat::node_child_process::set_node_detached(
        Command::new("/bin/sh")
            .args([
                "-c",
                PROXY_LAUNCH_SCRIPT,
                "pi-pyrun-proxy",
                log_path
                    .to_str()
                    .ok_or_else(|| JsString::from("Pyrun log path is not UTF-8"))?,
            ])
            .arg(js_json::encode_node_utf8(&invocation.executable))
            .args(invocation.args.iter().map(js_json::encode_node_utf8))
            .current_dir(js_json::encode_node_utf8(&session_directory))
            .env_clear()
            .envs(pi_js_compat::process_env::vars())
            .env_remove(COMPUTER_USE_ENV)
            .envs(tool_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log)),
    )
    .spawn()
    .map_err(|error| JsString::from(error.to_string()))
}

/// Like the detached runners, a proxy started by a systemd user service runs in its own
/// scope so a service restart preserves named Python contexts and streaming evaluations.
fn proxy_runner_invocation(executable: &Path) -> crate::core::detached_runner_scope::RunnerInvocation {
    use crate::core::detached_runner_scope::{RunnerInvocation, read_own_cgroup, runner_invocation_outside_service};
    runner_invocation_outside_service(
        RunnerInvocation {
            executable: pi_js_compat::node_fs::decode_node_path(executable.as_os_str()),
            args: vec![PYRUN_SESSION_PROXY_MODE.into()],
        },
        &read_own_cgroup(),
    )
}

fn read_launched_proxy_pid(launcher: &mut Child) -> Result<u32, JsString> {
    let mut output = String::new();
    launcher
        .stdout
        .take()
        .ok_or_else(|| JsString::from("Pyrun session proxy launcher stdout is unavailable"))?
        .read_to_string(&mut output)
        .map_err(|error| JsString::from(error.to_string()))?;
    launcher.wait().map_err(|error| JsString::from(error.to_string()))?;
    let pid = output
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(|| JsString::from("Pyrun session proxy launcher reported no PID"))?;
    Ok(pid)
}

fn write_pyrun_session_proxy_config(child: &mut Child, config: &Value) -> Result<(), JsString> {
    let stdin = child
        .stdin
        .as_mut()
        .ok_or_else(|| JsString::from("Pyrun session proxy stdin is unavailable"))?;
    stdin
        .write_all(format!("{}\n", js_json::stringify_lossless(config)).as_bytes())
        .map_err(|error| JsString::from(error.to_string()))?;
    stdin.flush().map_err(|error| JsString::from(error.to_string()))?;
    drop(child.stdin.take());
    Ok(())
}

fn is_proxy_process_alive(pid: u32) -> bool {
    crate::core::runtime_process::read_process_identity(pid)
        .is_ok_and(|identity| crate::core::detached_bash_runner::is_process_identity_alive(&identity))
}

fn wait_for_pyrun_session_proxy(pid: u32, socket_path: &Path, log_path: &Path) -> Result<(), JsString> {
    let deadline = Instant::now() + Duration::from_millis(START_TIMEOUT_MS);
    while !can_connect_blocking(socket_path) {
        if !is_proxy_process_alive(pid) || Instant::now() >= deadline {
            let diagnostic = std::fs::read_to_string(log_path).map_err(|error| JsString::from(error.to_string()))?;
            let suffix = if diagnostic.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", diagnostic.trim())
            };
            return Err(js_format!("Pyrun session proxy did not start{}", suffix));
        }
        std::thread::sleep(Duration::from_millis(START_POLL_MS));
    }
    Ok(())
}
