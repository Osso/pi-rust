//! Spawns and supervises `pi --mode rpc` worker processes and their standard streams.

use super::*;

fn worker_command(default: &std::path::Path, mapped: Option<&std::path::Path>) -> Result<Command, JsString> {
    let executable = mapped.unwrap_or(default);
    // current_exe resolves the libexec/pi-rust/pi symlink to bin/pi-rust on Linux.
    #[cfg(unix)]
    let rpc_title = mapped.is_some() || executable.ends_with("pi-rust");
    #[cfg(target_os = "linux")]
    {
        let id = pi_ai::utils::random_uuid::random_uuid().map_err(|error| JsString::from(error.to_string()))?;
        let slice = if crate::cli::server_local_network::ordinary::enabled() {
            // Each dash in a systemd slice name adds a cgroup level.
            format!("piworker-{}.slice", id.replace('-', ""))
        } else {
            "piworker.slice".to_owned()
        };
        let mut command = Command::new("systemd-run");
        command
            .args([
                "--user",
                "--quiet",
                "--scope",
                &format!("--slice={slice}"),
                "--expand-environment=no",
            ])
            .arg(format!("--unit=pi-worker-{id}.scope"))
            .arg("--");
        if rpc_title {
            // env --argv0 uses execvp, which retries ENOEXEC as a shell script.
            command.arg(default).arg("--internal-worker-exec");
        }
        command.arg(executable);
        Ok(command)
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(unix)]
        if rpc_title {
            let mut command = Command::new(executable);
            command.arg0("pi-rpc");
            return Ok(command);
        }
        Ok(Command::new(executable))
    }
}

pub struct WorkerResume<'a> {
    pub path: &'a JsString,
    pub restart: Option<crate::cli::args::ServerRestart>,
}

fn append_resume_args(command: &mut Command, resume: Option<WorkerResume<'_>>) {
    if let Some(resume) = resume.filter(|resume| !resume.path.is_empty()) {
        command.arg("--session").arg(encode_node_utf8(resume.path));
        if let Some(reason) = resume.restart {
            command.args(["--server-restart", reason.as_str()]);
        }
    }
}

#[cfg(target_os = "linux")]
async fn worker_environment() -> Vec<(String, String)> {
    crate::core::self_restart::read_worker_environment()
        .await
        .iter()
        .map(|(name, value)| (encode_node_utf8(name), encode_node_utf8(value)))
        .collect()
}

#[cfg(not(target_os = "linux"))]
async fn worker_environment() -> Vec<(String, String)> {
    pi_js_compat::process_env::vars()
}

/// Starts a native `pi --mode rpc` worker and supervises its standard streams and exit.
/// A tool session worker gets `--tool-session`, so it never starts a model turn on its own.
pub async fn start_worker(
    default_executable: &std::path::Path,
    cwd: JsString,
    resume: Option<WorkerResume<'_>>,
    name: Option<JsString>,
    subagent_of: Option<JsString>,
    tool_session: bool,
    mapped: Option<&std::path::Path>,
) -> Result<SharedWorker, JsString> {
    let mut command = worker_command(default_executable, mapped)?;
    command
        .arg("--mode")
        .arg("rpc")
        .current_dir(encode_node_utf8(&cwd))
        .env_clear()
        .envs(worker_environment().await)
        .env("PI_SERVER_WORKER", "1");
    append_resume_args(&mut command, resume);
    if let Some(name) = name.as_ref().filter(|name| !name.is_empty()) {
        command.arg("--name").arg(encode_node_utf8(name));
    }
    if let Some(parent) = subagent_of.as_ref().filter(|parent| !parent.is_empty()) {
        command.arg("--subagent-of").arg(encode_node_utf8(parent));
    }
    if tool_session {
        command.arg("--tool-session");
    }
    let worker = spawn_worker_command(&mut command, cwd, name, None)?;
    worker.lock().expect("worker state lock").tool_session = tool_session;
    Ok(worker)
}

/// The project cwd exists only after the launcher enters its mount namespace.
pub(crate) fn start_project_worker(
    state: &ServerState,
    cwd: JsString,
    name: Option<JsString>,
    resume: Option<WorkerResume<'_>>,
) -> Result<SharedWorker, JsString> {
    let (project, relative) = project_location(&cwd).ok_or_else(|| JsString::from("Invalid project directory"))?;
    let mut command = Command::new("sudo");
    command
        .env("PI_SERVER_WORKER", "1")
        .args(["-n", "/usr/local/libexec/pi-project-launch", &project])
        .arg(relative)
        .args(["--", "--mode", "rpc"]);
    append_resume_args(&mut command, resume);
    if let Some(name) = name.as_ref().filter(|name| !name.is_empty()) {
        command.arg("--name").arg(encode_node_utf8(name));
    }
    spawn_worker_command(&mut command, cwd, name, Some(state))
}

pub(super) fn spawn_worker_command(
    command: &mut Command,
    cwd: JsString,
    name: Option<JsString>,
    project: Option<&ServerState>,
) -> Result<SharedWorker, JsString> {
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let program = JsString::from(command.as_std().get_program().to_string_lossy().as_ref());
            let message = pi_js_compat::node_fs::node_spawn_error_record(&error, &program).message;
            #[cfg(windows)]
            return Err(message);
            #[cfg(unix)]
            return failed_worker(cwd, name, message);
        }
    };
    start_worker_streams(child, cwd, name, project)
}

fn start_worker_streams(
    mut child: Child,
    cwd: JsString,
    name: Option<JsString>,
    project: Option<&ServerState>,
) -> Result<SharedWorker, JsString> {
    let stdout = take_worker_stdout(&mut child)?;
    let stdin = child.stdin.take();
    let stderr = child.stderr.take();
    let runtime_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|error| JsString::from(error.to_string()))?;
    let (terminate, termination) = oneshot::channel();
    let (exited, exit_receiver) = watch::channel(None);
    let child_control = Arc::new(WorkerProcess::new(terminate, exit_receiver));
    let worker = build_worker_state(
        cwd,
        name,
        runtime_instance_id,
        Some(child_control),
        stdin,
        JsString::default(),
    );
    record_worker_process(&worker, &child);
    if let Some(state) = project {
        bind_project_requests(state, &worker);
    }
    supervise_worker_process(child, stdout, stderr, termination, exited, &worker);
    Ok(worker)
}

fn bind_project_requests(state: &ServerState, worker: &SharedWorker) {
    let queue = crate::cli::server_command::WorkerRequestQueue::bind(state, worker, true);
    let mut project = worker.lock().expect("worker state lock");
    project.project_worker = true;
    project.request_queue = queue;
}

pub(super) fn record_worker_process(worker: &SharedWorker, child: &Child) {
    let mut worker = worker.lock().expect("worker state lock");
    worker.pid = child.id();
    worker.process_identity = worker
        .pid
        .and_then(|pid| crate::core::runtime_process::read_process_identity(pid).ok());
}

pub(super) fn supervise_worker_process(
    child: Child,
    stdout: ChildStdout,
    stderr: Option<ChildStderr>,
    termination: oneshot::Receiver<oneshot::Sender<bool>>,
    exited: watch::Sender<Option<std::process::ExitStatus>>,
    worker: &SharedWorker,
) {
    spawn_stdout_reader(stdout, Arc::clone(worker));
    if let Some(stderr) = stderr {
        spawn_stderr_reader(stderr, Arc::clone(worker));
    }
    spawn_exit_watcher(Some((child, termination)), Arc::clone(worker), exited);
}

pub(super) fn take_worker_stdout(child: &mut Child) -> Result<ChildStdout, JsString> {
    if let Some(stdout) = child.stdout.take() {
        Ok(stdout)
    } else {
        let _ = crate::utils::child_process::send_child_sigterm(child);
        Err(JsString::from("RPC worker stdout is not piped"))
    }
}

#[cfg(unix)]
pub(super) fn failed_worker(cwd: JsString, name: Option<JsString>, error: JsString) -> Result<SharedWorker, JsString> {
    let runtime_instance_id = pi_ai::utils::random_uuid::random_uuid()
        .map(JsString::from)
        .map_err(|failure| JsString::from(failure.to_string()))?;
    let (exited, exit_receiver) = watch::channel(None);
    let (terminate, _termination) = oneshot::channel();
    let child_control = Arc::new(WorkerProcess::new(terminate, exit_receiver));
    let worker = build_worker_state(cwd, name, runtime_instance_id, Some(child_control), None, error);
    worker.lock().expect("worker state lock").spawn_error = true;
    spawn_exit_watcher(None, Arc::clone(&worker), exited);
    Ok(worker)
}

pub(super) fn build_worker_state(
    cwd: JsString,
    name: Option<JsString>,
    runtime_instance_id: JsString,
    child: Option<Arc<WorkerProcess>>,
    stdin: Option<tokio::process::ChildStdin>,
    stderr: JsString,
) -> SharedWorker {
    Arc::new(Mutex::new(Worker {
        child,
        stdin: stdin.map(|stdin| Arc::new(AsyncMutex::new(stdin))),
        session_id: JsString::default(),
        session_path: None,
        cwd,
        name,
        runtime_instance_id,
        turn: SessionTurn {
            busy: false,
            since: now_iso(),
            outcome: None,
            supervisor_wait: false,
        },
        sequence: 0,
        request_number: 0,
        unload: Arc::default(),
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::<JsString, AnsweredDirectQuestion>::new(),
        stderr,
        tool_session: false,
        project_worker: false,
        #[cfg(target_os = "linux")]
        deployment: None,
        project_inbox: None,
        request_queue: None,
        project_model: None,
        project_goal_active: false,
        waits_for_schedule: false,
        project_agents: Default::default(),
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
        pid: None,
        process_identity: None,
        #[cfg(target_os = "linux")]
        project_runners: Vec::new(),
        message_updates: MessageUpdateThrottle::default(),
    }))
}

/// Reads worker stdout lines and sends a held `message_update` when its interval ends.
pub(super) fn spawn_stdout_reader<R>(stdout: R, worker: SharedWorker)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        // `read_until` keeps partially read bytes here when the flush timer wins the select.
        let mut bytes = Vec::new();
        loop {
            let deadline = message_update_deadline(&worker.lock().expect("worker state lock"));
            let read = tokio::select! {
                read = reader.read_until(b'\n', &mut bytes) => read,
                () = sleep_until_deadline(deadline) => {
                    flush_pending_message_update(&mut worker.lock().expect("worker state lock"));
                    continue;
                }
            };
            if !matches!(read, Ok(length) if length > 0) {
                break;
            }
            let line = String::from_utf8_lossy(trim_line_ending(&bytes));
            crate::cli::server_stall_log::watch_call("worker output", || {
                parse_worker_line(&mut worker.lock().expect("worker state lock"), &line);
            });
            bytes.clear();
        }
        flush_pending_message_update(&mut worker.lock().expect("worker state lock"));
        close_worker_hub_channels(&worker);
    });
}

/// Drops daemon hub channels owned by a worker whose stdout reached EOF.
fn close_worker_hub_channels(worker: &SharedWorker) {
    let (cleanup, session_id) = {
        let worker = worker.lock().expect("worker state lock");
        let cleanup = worker.request_queue.as_ref().map(|queue| queue.hub_cleanup.clone());
        (cleanup, worker.session_id.clone())
    };
    let Some(cleanup) = cleanup else { return };
    crate::cli::server_daemon::worker_requests::close_worker(&cleanup, &session_id);
}

pub(super) fn trim_line_ending(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

pub(super) fn spawn_stderr_reader<R>(stderr: R, worker: SharedWorker)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut buffer = [0; 4096];
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(length) => {
                    let chunk = String::from_utf8_lossy(&buffer[..length]);
                    let mut worker = worker.lock().expect("worker state lock");
                    append_worker_stderr(&mut worker, &chunk);
                }
            }
        }
    });
}

/// Removes a worker from server ownership, forgets its restart record, and waits for its stdin-closed exit.
pub async fn end_worker(worker: &SharedWorker, state: &ServerState) -> Result<(), JsString> {
    let (session_id, process) = {
        let worker = worker.lock().expect("worker state lock");
        (worker.session_id.clone(), worker.child.clone())
    };
    {
        let mut workers = state.workers.lock().expect("server worker map lock");
        if workers.get(&session_id).is_none_or(|owned| !Arc::ptr_eq(owned, worker)) {
            return Ok(());
        }
        // If this write fails, the worker stays managed and the stop can be repeated.
        forget_owned_session(&owned_sessions_path()?, &session_id)?;
        workers.shift_remove(&session_id);
    }
    #[cfg(target_os = "linux")]
    crate::cli::server_deployments::release(worker).await;
    worker.lock().expect("worker state lock").stdin.take();
    if let Some(process) = process {
        let _ = process.wait_exit().await;
    }
    Ok(())
}

/// Waits for the worker to exit, sending SIGTERM first when termination is requested.
pub(super) async fn wait_for_worker_exit(
    mut child: Child,
    terminate: oneshot::Receiver<oneshot::Sender<bool>>,
) -> Option<std::process::ExitStatus> {
    tokio::select! {
        status = child.wait() => status.ok(),
        request = terminate => {
            if let Ok(acknowledge) = request {
                let signalled = crate::utils::child_process::send_child_sigterm(&mut child).is_ok();
                let _ = acknowledge.send(signalled);
            }
            child.wait().await.ok()
        }
    }
}

pub(super) fn spawn_exit_watcher(
    process: Option<(Child, oneshot::Receiver<oneshot::Sender<bool>>)>,
    worker: SharedWorker,
    exited: watch::Sender<Option<std::process::ExitStatus>>,
) {
    tokio::spawn(async move {
        let status = match process {
            Some((child, terminate)) => wait_for_worker_exit(child, terminate).await,
            None => None,
        };
        let mut worker = worker.lock().expect("worker state lock");
        worker.stdin = None;
        worker.pending_dialogs.clear();
        worker.pending.clear();
        let _ = exited.send(status);
    });
}

/// The response a pending command gets when its worker exits: the worker's stderr, or a
/// plain notice when the worker exited silently.
pub(super) fn worker_exit_response(stderr: &JsString, command: &JsString) -> JsValue {
    let error = if stderr.is_empty() {
        JsString::from("RPC worker exited")
    } else {
        stderr.clone()
    };
    JsValue::object([
        ("type", JsValue::String("response".into())),
        ("command", JsValue::String(command.clone())),
        ("success", JsValue::Bool(false)),
        ("error", JsValue::String(error)),
    ])
}

pub(super) fn append_worker_stderr(worker: &mut Worker, text: &str) {
    worker.stderr.push_str(text);
    let length = worker.stderr.len();
    if length > WORKER_STDERR_LIMIT {
        worker.stderr = worker.stderr.slice(length - WORKER_STDERR_LIMIT, length);
    }
}
