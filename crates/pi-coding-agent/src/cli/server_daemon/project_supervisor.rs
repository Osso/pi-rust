//! Only registered managed sessions may submit decisions to the host Supervisor.
use super::{
    ServerState,
    project_models::{Relay, bind_relay},
};
use crate::cli::server_worker::{control_db_path, project_location};
use crate::core::session_control_db::{SupervisorRequestKind, SupervisorResponse};
use crate::supervisor::client::{
    RequestSupervisorDecisionInput, SupervisorClientDependencies, request_supervisor_decision_with_dependencies,
};
use pi_js_compat::{
    abort::AbortController,
    js_json::{self, JsObject, JsString},
};
use std::{io, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};

const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_TIMEOUT_MS: f64 = 900_000.0;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    kind: SupervisorRequestKind,
    #[serde(deserialize_with = "js_json::deserialize_object")]
    payload: JsObject,
    sender_session_id: JsString,
    sender_agent_id: Option<JsString>,
    timeout_ms: f64,
}

pub(super) fn start(path: &Path, state: &Arc<ServerState>) -> io::Result<Option<Relay>> {
    if !state.file_manager_pilot {
        return Ok(None);
    }
    let dir = path.with_file_name("project-models");
    bind_relay(&dir, "supervisor.sock", |listener| {
        tokio::spawn(serve(listener, state.clone()))
    })
    .map(Some)
}

async fn serve(listener: UnixListener, state: Arc<ServerState>) {
    loop {
        let socket = match listener.accept().await {
            Ok((socket, _)) => socket,
            Err(error) => {
                eprintln!("Project Supervisor listener: {error}");
                return;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = connection(socket, &state).await {
                eprintln!("Project Supervisor: {error}");
            }
        });
    }
}

async fn read_decision(socket: &mut UnixStream) -> io::Result<Decision> {
    let mut frame = String::new();
    let mut reader = BufReader::new(socket.take(MAX_FRAME as u64));
    tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut frame)).await??;
    if !frame.ends_with('\n') {
        return Err(io::Error::other("Incomplete Supervisor request"));
    }
    let value = js_json::parse_lossless(&frame).map_err(io::Error::other)?;
    js_json::from_value(&value).map_err(io::Error::other)
}

fn registered_project(state: &ServerState, id: &JsString) -> Option<String> {
    let workers = state.workers.lock().expect("workers lock");
    let worker = workers.get(id)?.lock().expect("worker lock");
    if !worker.project_worker || worker.session_id != *id || id.is_empty() {
        return None;
    }
    Some(project_location(&worker.cwd)?.0)
}

fn authorized(mapping: &str, project: &str, uid: u32) -> bool {
    let row = mapping
        .lines()
        .find(|line| line.split_whitespace().next() == Some(project));
    let owner = row.and_then(|line| line.split_whitespace().nth(1)?.parse::<u32>().ok());
    owner == Some(uid)
}

pub(super) fn authenticate(state: &ServerState, uid: u32, sender: &JsString, service: &str) -> io::Result<String> {
    let denied = || io::Error::other(format!("Unregistered project {service} sender"));
    let project = registered_project(state, sender).ok_or_else(denied)?;
    let mapping = std::fs::read_to_string("/etc/pi-projects/projects")?;
    if !authorized(&mapping, &project, uid) {
        return Err(denied());
    }
    Ok(project)
}

fn prepare(state: &ServerState, uid: u32, request: Decision) -> io::Result<RequestSupervisorDecisionInput> {
    let project = authenticate(state, uid, &request.sender_session_id, "Supervisor")?;
    if request.kind == SupervisorRequestKind::ApprovalReview
        || !(0.0 < request.timeout_ms && request.timeout_ms <= MAX_TIMEOUT_MS)
    {
        return Err(io::Error::other("Unsupported project Supervisor request"));
    }
    Ok(RequestSupervisorDecisionInput {
        control_db_path: control_db_path().map_err(|e| io::Error::other(e.message().to_utf8_lossy()))?,
        kind: request.kind,
        payload: request.payload,
        project_id: project.into(),
        sender_session_id: request.sender_session_id,
        sender_agent_id: request.sender_agent_id,
        timeout_ms: request.timeout_ms,
        signal: None,
    })
}

async fn decide(socket: &mut UnixStream, state: &ServerState) -> io::Result<SupervisorResponse> {
    let request = read_decision(socket).await?;
    let input = prepare(state, socket.peer_cred()?.uid(), request)?;
    relay(socket, input, &SupervisorClientDependencies::default()).await
}

async fn relay(
    socket: &mut UnixStream,
    mut input: RequestSupervisorDecisionInput,
    dependencies: &SupervisorClientDependencies,
) -> io::Result<SupervisorResponse> {
    use crate::core::session_control_db::{RuntimeMailboxAddress, register_temporary_runtime_mailbox_waiter};

    // The project owns its main mailbox in a different database. Only this
    // connection may collect its reply from the host database.
    let id = pi_ai::utils::random_uuid::random_uuid().map_err(|e| io::Error::other(e.to_string()))?;
    input.sender_agent_id = Some(format!("project-review-{id}").into());
    let recipient = RuntimeMailboxAddress {
        session_id: input.sender_session_id.clone(),
        agent_id: input.sender_agent_id.clone(),
    };
    let unregister = register_temporary_runtime_mailbox_waiter(&input.control_db_path, &recipient)
        .map_err(|e| io::Error::other(e.message().to_utf8_lossy()))?;
    let cancel = AbortController::new();
    input.signal = Some(cancel.signal());
    let reply = request_supervisor_decision_with_dependencies(&input, dependencies);
    tokio::pin!(reply);
    let result = tokio::select! {
        result = &mut reply => result,
        _ = socket.read_u8() => { cancel.abort(None); reply.await }
    };
    unregister().map_err(|e| io::Error::other(e.message().to_utf8_lossy()))?;
    result.map_err(|e| io::Error::other(e.to_string()))
}

async fn connection(mut socket: UnixStream, state: &ServerState) -> io::Result<()> {
    let response = decide(&mut socket, state)
        .await
        .unwrap_or_else(|error| SupervisorResponse::Error {
            reason: error.to_string().into(),
        });
    let value = js_json::to_value(&response).map_err(io::Error::other)?;
    let mut frame = js_json::stringify_lossless(&value);
    if frame.len() >= MAX_FRAME {
        return Err(io::Error::other("Supervisor response exceeds frame limit"));
    }
    frame.push('\n');
    socket.write_all(frame.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::{
        RuntimeMailboxAddress, SupervisorReplyRoute, claim_next_supervisor_request, complete_supervisor_request,
        read_runtime_mailbox_listener,
    };
    use crate::supervisor::mail::{SupervisorAddress, send_supervisor_reply};

    #[tokio::test]
    async fn project_relay_receives_completed_review_without_a_host_session_listener() {
        let dir = tempfile::tempdir().unwrap();
        let db: JsString = dir.path().join("control.sqlite").to_str().unwrap().into();
        let input = RequestSupervisorDecisionInput {
            control_db_path: db.clone(),
            kind: SupervisorRequestKind::GoalIdleReview,
            payload: JsObject::new(),
            project_id: "file-manager".into(),
            sender_session_id: "project-session".into(),
            sender_agent_id: None,
            signal: None,
            timeout_ms: 4000.0,
        };
        let deps = SupervisorClientDependencies {
            ensure_running: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(SupervisorAddress {
                        session_id: "supervisor".into(),
                        host: None,
                    })
                })
            })),
            ..Default::default()
        };
        let (_worker, mut socket) = UnixStream::pair().unwrap();
        let responder = async {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let request = claim_next_supervisor_request(&db, &"test-runtime".into())
                .unwrap()
                .unwrap();
            let route: SupervisorReplyRoute = js_json::from_value(request.reply_to.as_ref().unwrap()).unwrap();
            assert_eq!(route.session_id, "project-session");
            let response = pi_js_compat::js_json!({"kind":"continue","instructions":"resume","reason":"pending"});
            complete_supervisor_request(&db, request.id, request.claim_token.as_ref().unwrap(), &response).unwrap();
            let reply = pi_js_compat::js_json!({"requestKind":"goal_idle_review","response":response});
            send_supervisor_reply(&db, &"supervisor".into(), &route, reply.as_object().unwrap()).unwrap();
            RuntimeMailboxAddress {
                session_id: route.session_id,
                agent_id: route.agent_id,
            }
        };
        let (decision, recipient) = tokio::join!(biased; relay(&mut socket, input, &deps), responder);
        let decision = decision.unwrap();
        assert!(
            matches!(&decision, SupervisorResponse::Continue {instructions,..} if instructions == "resume"),
            "{decision:?}"
        );
        assert!(read_runtime_mailbox_listener(&db, &recipient).unwrap().is_none());
    }

    #[test]
    fn supervisor_peer_must_match_the_registered_project() {
        let mapping = "files 42001 /srv/files\nother 42002 /srv/other\n";
        assert!(super::authorized(mapping, "files", 42001));
        assert!(!super::authorized(mapping, "files", 42002));
        assert!(!super::authorized(mapping, "unknown", 42001));
    }
}
