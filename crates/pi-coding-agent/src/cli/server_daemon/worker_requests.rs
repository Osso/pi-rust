//! Private requests from a registered worker's stdout. Never wait under the reader's worker lock.
#[cfg(target_os = "linux")]
pub mod hub;
mod inspect;
#[cfg(target_os = "linux")]
pub use hub::{WorkerHubRegistry, close_worker};
#[cfg(not(target_os = "linux"))]
pub struct WorkerHubRegistry;
#[cfg(not(target_os = "linux"))]
pub fn close_worker(_cleanup: &crate::cli::server_command::WorkerHubCleanup, _session_id: &JsString) {}
use super::*;
use crate::cli::server_command::WorkerRequest;
use crate::cli::server_stall_log::watch_polls;
use crate::cli::server_worker::write_worker_line;
use crate::core::session_control_db::SessionCapability;
use std::sync::Weak;

pub(super) async fn consume(state: Weak<ServerState>, mut requests: mpsc::UnboundedReceiver<WorkerRequest>) {
    while let Some(request) = requests.recv().await {
        let Some(state) = state.upgrade() else { break };
        tokio::spawn(watch_polls("worker request", reply(state, request)));
    }
}

async fn reply(state: Arc<ServerState>, request: WorkerRequest) {
    let WorkerRequest { source, id, frame } = request;
    let result = match frame {
        Some(frame) => dispatch(&state, &source, frame).await,
        None => Err(io::Error::other("Worker request exceeds 1 MiB")),
    };
    let mut response = pi_js_compat::js_json!({"type":"worker_response","id":id,"success":result.is_ok()});
    match result {
        Ok(data) => response["data"] = data,
        Err(error) => response["error"] = JsValue::String(error.to_string().into()),
    }
    if let Err(error) = write_worker_line(&source, response).await {
        eprintln!("Worker response: {}", error.to_utf8_lossy());
    }
}

/// The sender's registration: whether the live registered worker sent it, and its kind.
struct WorkerSender {
    reserved: bool,
    registered: bool,
    project: bool,
    tool_session: bool,
    session_id: JsString,
    #[cfg(target_os = "linux")]
    cwd: JsString,
}

fn read_sender(state: &ServerState, source: &SharedWorker) -> WorkerSender {
    let workers = state.workers.lock().expect("workers lock");
    let worker = source.lock().expect("worker lock");
    let id = &worker.session_id;
    let current = workers.get(id).is_some_and(|entry| Arc::ptr_eq(entry, source));
    let reserved = current && !id.is_empty() && worker.pid.is_some() && worker.stdin.is_some();
    WorkerSender {
        reserved,
        registered: reserved && worker.session_path.is_some(),
        project: worker.project_worker,
        tool_session: worker.tool_session,
        session_id: id.clone(),
        #[cfg(target_os = "linux")]
        cwd: worker.cwd.clone(),
    }
}

#[cfg(target_os = "linux")]
fn project_sender(sender: WorkerSender) -> io::Result<(JsString, String)> {
    let denied = || io::Error::other("Unregistered project sender");
    if !sender.registered || !sender.project || sender.tool_session {
        return Err(denied());
    }
    let (project, _) = crate::cli::server_worker::project_location(&sender.cwd).ok_or_else(denied)?;
    Ok((sender.session_id, project))
}

/// Every registered worker may relay hub traffic except a remote tool session: no chained hops.
fn hub_sender(sender: &WorkerSender) -> io::Result<()> {
    if !sender.registered {
        return Err(io::Error::other("Unregistered worker sender"));
    }
    if sender.tool_session {
        return Err(io::Error::other("Remote tool sessions cannot reach other hosts"));
    }
    Ok(())
}

async fn check_worker_permission(state: &ServerState, source: &SharedWorker) -> io::Result<JsValue> {
    let id = source.lock().expect("worker lock").session_id.clone();
    let registered = crate::cli::server_command_handlers::find_worker(state, &id);
    if id.is_empty() || !registered.is_some_and(|w| Arc::ptr_eq(&w, source)) {
        return Ok(JsValue::Bool(false));
    }
    let project = source.lock().expect("worker lock").project_worker;
    let allowed = if project {
        crate::cli::server_computer_use_commands::running_permission(state, &id, SessionCapability::ComputerUse)
    } else {
        crate::cli::server_command_handlers::check_remote_input(state, source, SessionCapability::ComputerUse).await
    }
    .map_err(|e| io::Error::other(e.to_utf8_lossy().to_string()))?;
    Ok(JsValue::Bool(allowed))
}

async fn check_server_control(state: &ServerState, source: &SharedWorker) -> io::Result<JsValue> {
    let (id, path) = {
        let worker = source.lock().expect("worker lock");
        (worker.session_id.clone(), worker.session_path.clone())
    };
    let registered = crate::cli::server_command_handlers::find_worker(state, &id);
    if id.is_empty() || !registered.is_some_and(|worker| Arc::ptr_eq(&worker, source)) {
        return Ok(JsValue::Bool(false));
    }
    let Some(path) = path else {
        return Ok(JsValue::Bool(false));
    };
    let db = crate::cli::server_worker::control_db_path()
        .map_err(|error| io::Error::other(error.message().to_utf8_lossy().to_string()))?;
    let allowed = crate::core::session_control_db::read_session_capability(db, SessionCapability::ServerControl, path)
        .map_err(|error| io::Error::other(error.message().to_utf8_lossy().to_string()))?;
    if !allowed {
        eprintln!(
            "pi server: refused command server_control: Pi server control is off for session {}; peer=worker pid={} cgroup=- mapped_session={} caller_peer=worker-pipe",
            id.to_utf8_lossy(),
            source
                .lock()
                .expect("worker lock")
                .pid
                .map_or_else(|| "-".to_owned(), |pid| pid.to_string()),
            id.to_utf8_lossy()
        );
    }
    Ok(JsValue::Bool(allowed))
}

async fn check_mailbox_session(state: &ServerState, payload: &JsValue) -> io::Result<JsValue> {
    let host = payload["toHost"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing host"))?;
    let id = payload["recipientSessionId"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing recipient session"))?;
    let child_questions = payload["remoteChildQuestions"].as_bool() == Some(true);
    crate::cli::server_relay::check_remote_session(state, host, id, child_questions).await
}

async fn dispatch(state: &Arc<ServerState>, source: &SharedWorker, frame: JsValue) -> io::Result<JsValue> {
    let method = frame["method"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing worker method"))?;
    if method == "computer_use" {
        return check_worker_permission(state, source).await;
    }
    if method == "server_control" {
        return check_server_control(state, source).await;
    }
    let sender = read_sender(state, source);
    let method = method.to_utf8_lossy();
    if matches!(
        method.as_str(),
        "schedule_resume"
            | "has_scheduled_resume"
            | "get_scheduled_resume"
            | "promote_scheduled_resume"
            | "cancel_scheduled_resume"
    ) {
        return schedule_request(source, sender, &method, &frame["payload"]);
    }
    if method == "inspect_session" {
        return inspect::session(state, &sender, &frame["payload"]).await;
    }
    if method == "web_search" {
        return search_web(&sender, &frame["payload"]).await;
    }
    if method == "subscription_quota" {
        return read_subscription_quota(state, &sender, &frame["payload"]).await;
    }
    if method.starts_with("hub_") {
        hub_sender(&sender)?;
        let payload = &frame["payload"];
        return match method.as_str() {
            "hub_check_mailbox_session" => check_mailbox_session(state, payload).await,
            #[cfg(target_os = "linux")]
            "hub_open" => hub::open(state, source, payload.clone()).await,
            #[cfg(target_os = "linux")]
            "hub_frame" => hub::frame(state, source, payload.clone()).await,
            #[cfg(target_os = "linux")]
            "hub_close" => hub::close(state, source, payload.clone()).await,
            _ => Err(io::Error::other(format!("Unknown worker method {method}"))),
        };
    }
    #[cfg(target_os = "linux")]
    return dispatch_project(state, sender, &method, &frame["payload"]).await;
    #[cfg(not(target_os = "linux"))]
    Err(io::Error::other(format!("Unknown worker method {method}")))
}

/// Any registered worker may search: the daemon holds the Exa key, so no project needs a copy.
async fn search_web(sender: &WorkerSender, payload: &JsValue) -> io::Result<JsValue> {
    if !sender.registered {
        return Err(io::Error::other("Unregistered worker sender"));
    }
    let query = payload["query"]
        .as_string()
        .ok_or_else(|| io::Error::other("Missing query"))?;
    let found = crate::core::exa_search::ExaSearch::for_current_user()
        .search(query)
        .await;
    found
        .map(JsValue::String)
        .map_err(|error| io::Error::other(error.to_string()))
}

/// Any registered worker may read the quotas; the reply has no key.
async fn read_subscription_quota(state: &ServerState, sender: &WorkerSender, payload: &JsValue) -> io::Result<JsValue> {
    if !sender.registered {
        return Err(io::Error::other("Unregistered worker sender"));
    }
    crate::cli::server_subscription_quota::request(state, payload)
        .await
        .map_err(|error| io::Error::other(error.to_utf8_lossy()))
}

fn schedule_request(
    source: &SharedWorker,
    sender: WorkerSender,
    method: &str,
    payload: &JsValue,
) -> io::Result<JsValue> {
    // Mail can arrive during pipe binding, before get_state supplies the session path.
    if method == "has_scheduled_resume" && sender.reserved && !sender.tool_session {
        let waits = super::scheduled_resume::has_deferral(&sender.session_id)?;
        source.lock().expect("worker lock").waits_for_schedule = false;
        return Ok(JsValue::Bool(waits));
    }
    if !sender.registered || sender.tool_session {
        return Err(io::Error::other("Only a registered main can schedule its own resume"));
    }
    let path = source
        .lock()
        .expect("worker lock")
        .session_path
        .clone()
        .ok_or_else(|| io::Error::other("Missing session path"))?;
    let reply = super::scheduled_resume::request(sender.session_id, path, method, payload)?;
    if method != "get_scheduled_resume" {
        source.lock().expect("worker lock").waits_for_schedule =
            method == "schedule_resume" && payload["reminder"].as_bool() != Some(true);
    }
    Ok(reply)
}

#[cfg(target_os = "linux")]
async fn dispatch_project(
    state: &ServerState,
    sender: WorkerSender,
    method: &str,
    payload: &JsValue,
) -> io::Result<JsValue> {
    let (sender, project) = project_sender(sender)?;
    match method {
        "mailbox_list" => project_mailbox::list(state),
        "mailbox_send" => project_mailbox::send(state, sender, &project, payload.clone()).await,
        "mailbox_target" => project_mailbox::target(state, &sender, payload),
        "answer_user_question" => project_mailbox::answer_user_question(&sender, payload),
        _ => Err(io::Error::other(format!(
            "Unknown worker method from {project}/{}",
            sender.to_utf8_lossy()
        ))),
    }
}
