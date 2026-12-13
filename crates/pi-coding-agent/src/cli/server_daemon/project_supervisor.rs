//! Only registered managed sessions may submit decisions to the host Supervisor.
use super::{
    ServerState,
    project_models::{Relay, bind_relay},
};
use crate::cli::server_worker::{control_db_path, project_location};
use crate::core::session_control_db::{SupervisorRequestKind, SupervisorResponse};
use crate::supervisor::{RequestSupervisorDecisionInput, request_supervisor_decision};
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

fn prepare(state: &ServerState, uid: u32, request: Decision) -> io::Result<RequestSupervisorDecisionInput> {
    let denied = || io::Error::other("Unregistered project Supervisor sender");
    let project = registered_project(state, &request.sender_session_id).ok_or_else(denied)?;
    let mapping = std::fs::read_to_string("/etc/pi-projects/projects")?;
    if !authorized(&mapping, &project, uid) {
        return Err(denied());
    }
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
    let mut input = prepare(state, socket.peer_cred()?.uid(), request)?;
    let cancel = AbortController::new();
    input.signal = Some(cancel.signal());
    let reply = request_supervisor_decision(&input);
    tokio::pin!(reply);
    tokio::select! {
        result = &mut reply => result,
        _ = socket.read_u8() => { cancel.abort(None); reply.await }
    }
    .map_err(|e| io::Error::other(e.to_string()))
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
    #[test]
    fn supervisor_peer_must_match_the_registered_project() {
        let mapping = "files 42001 /srv/files\nother 42002 /srv/other\n";
        assert!(super::authorized(mapping, "files", 42001));
        assert!(!super::authorized(mapping, "files", 42002));
        assert!(!super::authorized(mapping, "unknown", 42001));
    }
}
