//! Per-session Pi server control: which socket peer a command comes from, and which commands a
//! Server-side peer identity and authorization for the Pi server control capability.

#[cfg(target_os = "linux")]
use std::sync::Arc;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};

use super::server_command::{AgentPeer, ClientPeer, CommandContext, PeerDetails, ServerState};
use super::server_worker::control_db_path;
use crate::core::session_control_db::{
    SessionCapability, list_session_capability, read_session_capability, read_session_identity, read_session_metadata,
    tool_session_caller,
};
use pi_coding_agent_base::server_wire::server_host_id;

/// A classified socket peer plus the origin details recorded for refusal logs.
pub(in crate::cli) struct SocketPeer {
    pub peer: ClientPeer,
    pub details: PeerDetails,
}

/// Socket peer credentials are only available on Linux here.
#[cfg(target_os = "linux")]
pub(in crate::cli) fn classify_socket_peer(state: &Arc<ServerState>, pid: Option<u32>) -> SocketPeer {
    let Some(pid) = pid else {
        return SocketPeer {
            peer: ClientPeer::User,
            details: PeerDetails::default(),
        };
    };
    let mut details = PeerDetails {
        pid: Some(pid),
        cgroup: crate::cli::server_local_network::read_cgroup(pid),
        ..PeerDetails::default()
    };
    let Some(session_id) = attested_session_id(state, pid) else {
        return SocketPeer {
            peer: unmapped_or_user(pid),
            details,
        };
    };
    details.mapped_session = Some(session_id.clone());
    SocketPeer {
        peer: ClientPeer::Agent(AgentPeer {
            host_id: server_host_id(),
            session_id: JsString::from(session_id),
        }),
        details,
    }
}

#[cfg(target_os = "linux")]
fn attested_session_id(state: &Arc<ServerState>, pid: u32) -> Option<String> {
    let identity = crate::core::runtime_process::read_process_identity(pid).ok()?;
    let db = control_db_path().ok()?;
    let request = super::server_attest::ProcessRequest {
        pid,
        start_time: identity.start_time_ticks,
    };
    let workers = super::server_attest::worker_snapshot(Arc::clone(state));
    let reply = super::server_attest::resolve_process(request, &db, &workers);
    (reply["status"] == "known")
        .then(|| reply["sessionId"].as_str().map(str::to_owned))
        .flatten()
}

#[cfg(target_os = "linux")]
fn unmapped_or_user(pid: u32) -> ClientPeer {
    if process_in_worker_scope(pid) {
        ClientPeer::UnmappedAgent
    } else {
        ClientPeer::User
    }
}

/// A process inside a `pi-worker-*.scope` or a managed project's `pi-project-*.scope` that
/// cannot be mapped to a session fails closed.
#[cfg(target_os = "linux")]
fn process_in_worker_scope(pid: u32) -> bool {
    crate::cli::server_local_network::read_cgroup(pid).is_some_and(|cgroup| scope_path_marks_agent(&cgroup))
}

#[cfg(target_os = "linux")]
fn scope_path_marks_agent(cgroup: &str) -> bool {
    if crate::core::detached_runner_scope::worker_network_slice(cgroup).is_some() {
        return true;
    }
    cgroup.lines().any(|line| {
        let path = line.rsplit(':').next().unwrap_or("").trim();
        path.split('/')
            .any(|part| part.ends_with(".scope") && (part.starts_with("pi-worker-") || part.starts_with("pi-project-")))
    })
}

#[cfg(target_os = "linux")]
pub(in crate::cli) fn socket_peer_pid(stream: &tokio::net::UnixStream) -> Option<u32> {
    let credentials = rustix::net::sockopt::socket_peercred(stream).ok()?;
    Some(credentials.pid.as_raw_nonzero().get() as u32)
}

pub(in crate::cli) fn peer_from_value(value: Option<&JsValue>) -> Option<ClientPeer> {
    match value {
        None | Some(JsValue::Null) => None,
        Some(JsValue::String(kind)) => match encode_node_utf8(kind).as_str() {
            "user" => Some(ClientPeer::User),
            "unmapped" => Some(ClientPeer::UnmappedAgent),
            _ => Some(ClientPeer::UnmappedAgent),
        },
        Some(JsValue::Object(record)) => {
            let host_id = record.get("hostId").and_then(JsValue::as_string)?;
            let session_id = record.get("sessionId").and_then(JsValue::as_string)?;
            if host_id.is_empty() || session_id.is_empty() {
                return Some(ClientPeer::UnmappedAgent);
            }
            Some(ClientPeer::Agent(AgentPeer {
                host_id: host_id.clone(),
                session_id: session_id.clone(),
            }))
        }
        Some(_) => Some(ClientPeer::UnmappedAgent),
    }
}

/// Reads the forwarded caller identity; a frame without one is an unmapped agent.
pub(in crate::cli) fn caller_peer_from_frame(frame: &JsObject) -> ClientPeer {
    peer_from_value(frame.get("callerPeer")).unwrap_or(ClientPeer::UnmappedAgent)
}

pub(in crate::cli) fn peer_to_value(peer: &ClientPeer) -> JsValue {
    match peer {
        ClientPeer::User => JsValue::String("user".into()),
        ClientPeer::UnmappedAgent => JsValue::String("unmapped".into()),
        ClientPeer::Agent(peer) => JsValue::object([
            ("hostId", JsValue::String(peer.host_id.clone())),
            ("sessionId", JsValue::String(peer.session_id.clone())),
        ]),
    }
}

pub(in crate::cli) fn peer_details_to_value(details: &PeerDetails) -> JsValue {
    let mut value = JsObject::new();
    if let Some(pid) = details.pid {
        value.insert("pid".into(), JsValue::Number(pid as f64));
    }
    if let Some(cgroup) = &details.cgroup {
        value.insert("cgroup".into(), JsValue::String(cgroup.as_str().into()));
    }
    if let Some(session) = &details.mapped_session {
        value.insert("mappedSession".into(), JsValue::String(session.as_str().into()));
    }
    JsValue::Object(value)
}

pub(in crate::cli) fn peer_details_from_value(value: Option<&JsValue>) -> PeerDetails {
    let Some(record) = value.and_then(JsValue::as_object) else {
        return PeerDetails::default();
    };
    let pid = record
        .get("pid")
        .and_then(JsValue::as_f64)
        .filter(|pid| *pid >= 0.0 && pid.fract() == 0.0)
        .map(|pid| pid as u32);
    let text = |key: &str| {
        record
            .get(key)
            .and_then(JsValue::as_string)
            .map(encode_node_utf8)
            .filter(|value| !value.is_empty())
    };
    PeerDetails {
        pid,
        cgroup: text("cgroup"),
        mapped_session: text("mappedSession"),
        caller_peer: None,
    }
}

fn log_refusal(context: &CommandContext<'_>, peer: &ClientPeer, message: &JsString) {
    let command = command_type(context.frame).unwrap_or_else(|| "unknown".into());
    let target = frame_string(context.frame, "sessionId").unwrap_or_else(|| "-".into());
    eprintln!(
        "pi server: refused command {command}: {}; target={} {}",
        encode_node_utf8(message),
        target.replace(['\r', '\n'], ";"),
        refusal_peer_fields(context, peer)
    );
}

fn refusal_peer_fields(context: &CommandContext<'_>, peer: &ClientPeer) -> String {
    let details = context.client.lock().expect("client lock").peer_details.clone();
    let kind = match peer {
        ClientPeer::User => "user",
        ClientPeer::Agent(_) => "agent",
        ClientPeer::UnmappedAgent => "unmapped",
    };
    let pid = details.pid.map_or_else(|| "-".to_owned(), |pid| pid.to_string());
    let cgroup = details
        .cgroup
        .map_or_else(|| "-".to_owned(), |cgroup| cgroup.replace(['\r', '\n'], ";"));
    let mapped = details
        .mapped_session
        .or_else(|| match peer {
            ClientPeer::Agent(agent) => Some(encode_node_utf8(&agent.session_id)),
            _ => None,
        })
        .unwrap_or_else(|| "-".to_owned());
    let caller_peer = details
        .caller_peer
        .unwrap_or_else(|| stringify_lossless(&peer_to_value(peer)));
    format!("peer={kind} pid={pid} cgroup={cgroup} mapped_session={mapped} caller_peer={caller_peer}")
}

const NOT_ALLOWED: &str = "not_allowed";
const UNKNOWN_SESSION: &str = "unknown_session";

/// A refused command: its error code and message.
pub(in crate::cli) type Refusal = (&'static str, JsString);

/// Refuse a control command for an agent session without `server_control`.
pub(in crate::cli) async fn authorize_command(context: &CommandContext<'_>, peer: &ClientPeer) -> Result<(), Refusal> {
    match peer {
        ClientPeer::User => Ok(()),
        ClientPeer::Agent(agent) => {
            if agent_has_server_control(context.state, agent).await.unwrap_or(false)
                || command_allowed_for_agent(context.frame, agent)
            {
                Ok(())
            } else if let Some(target) = unknown_target(context) {
                let message = js_format!("Unknown session {} on host {}", target, server_host_id());
                Err((UNKNOWN_SESSION, message))
            } else {
                let message = js_format!("Pi server control is off for session {}", agent.session_id);
                log_refusal(context, peer, &message);
                Err((NOT_ALLOWED, message))
            }
        }
        ClientPeer::UnmappedAgent => {
            if command_allowed_unmapped(context.frame) {
                Ok(())
            } else {
                let message = JsString::from("Pi server control is off for this process");
                log_refusal(context, peer, &message);
                Err((NOT_ALLOWED, message))
            }
        }
    }
}

/// The target of a command on one session, when this host has no record of it. A caller whose tool
/// session ended with a daemon restart must learn that it is gone, not that it lacks a grant.
fn unknown_target(context: &CommandContext<'_>) -> Option<JsString> {
    use crate::core::host_relay_store::RelaySessions;
    let kind = command_type(context.frame)?;
    if !matches!(
        kind.as_str(),
        "attach_session" | "session_rpc" | "stop_session" | "interrupt_session" | "restart_session"
    ) {
        return None;
    }
    let target = context.frame.get("sessionId").and_then(JsValue::as_string)?;
    let db = control_db_path().ok()?;
    let known = !matches!(read_session_identity(&db, target), Ok(None))
        || !matches!(context.state.knows_session(target), Ok(false));
    (!known).then(|| target.clone())
}

async fn agent_has_server_control(state: &ServerState, peer: &AgentPeer) -> Result<bool, JsString> {
    let db = control_db_path().map_err(|error| error.message().clone())?;
    let local_host = encode_node_utf8(&server_host_id());
    let local = encode_node_utf8(&peer.host_id) == local_host;
    if local
        && let Some(identity) = read_session_identity(&db, &peer.session_id).map_err(|error| error.message().clone())?
    {
        if identity.state != "active" {
            return Ok(false);
        }
        let Some((root_host, root_id)) = identity.root_ref.split_once('/') else {
            return Ok(false);
        };
        if root_host != local_host {
            return Ok(remote_root_has_server_control(state, root_host, root_id).await);
        }
        if root_id == encode_node_utf8(&peer.session_id)
            && read_session_capability(&db, SessionCapability::ServerControl, identity.session_path)
                .map_err(|error| error.message().clone())?
        {
            return Ok(true);
        }
        return Ok(local_root_has_server_control(&db, root_id));
    }
    if !local {
        return Ok(remote_root_has_server_control(
            state,
            &encode_node_utf8(&peer.host_id),
            &encode_node_utf8(&peer.session_id),
        )
        .await);
    }
    let rows =
        list_session_capability(db, SessionCapability::ServerControl).map_err(|error| error.message().clone())?;
    Ok(rows.iter().any(|row| row.session_id == peer.session_id))
}

/// Whether the root session on this host has `server_control` on. A missing metadata row still
/// accepts the seeded default grant row for the Maintenance session.
pub(in crate::cli) fn local_root_has_server_control(db: &JsString, root_id: &str) -> bool {
    match read_session_identity(db, &JsString::from(root_id)) {
        Ok(Some(identity)) => {
            if identity.state != "active" {
                return false;
            }
            if read_session_capability(db.clone(), SessionCapability::ServerControl, identity.session_path)
                .unwrap_or(false)
            {
                return true;
            }
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!(
                "pi server: server control identity check: {}",
                error.message().to_utf8_lossy()
            );
            return false;
        }
    }
    list_session_capability(db.clone(), SessionCapability::ServerControl)
        .map(|rows| rows.iter().any(|row| encode_node_utf8(&row.session_id) == root_id))
        .unwrap_or(false)
}

async fn remote_root_has_server_control(state: &ServerState, root_host: &str, root_id: &str) -> bool {
    let hub = state.hub_request.lock().expect("hub request lock").clone();
    let Some(hub) = hub else {
        return false;
    };
    let frame = JsObject::from([
        ("type".into(), JsValue::String("check_remote_computer_use".into())),
        ("hostId".into(), JsValue::String(root_host.into())),
        ("sessionId".into(), JsValue::String(root_id.into())),
        (
            "grantorHostId".into(),
            JsValue::String(encode_node_utf8(&server_host_id()).into()),
        ),
        (
            "capability".into(),
            JsValue::String(SessionCapability::ServerControl.name().into()),
        ),
    ]);
    let Ok(reply) = tokio::time::timeout(std::time::Duration::from_secs(5), hub.request(frame)).await else {
        eprintln!("pi server: server control grant of {root_host}/{root_id} timed out");
        return false;
    };
    reply.get("success") == Some(&JsValue::Bool(true))
        && reply.get("data").and_then(|data| data.get("enabled")) == Some(&JsValue::Bool(true))
}

/// Commands handled locally before spoke forwarding even when they name another host.
pub(in crate::cli) fn is_local_admin_command(kind: &str) -> bool {
    if matches!(
        kind,
        "set_allow_deployments"
            | "list_allow_deployments"
            | "set_journal_access"
            | "list_journal_access"
            | "grant_remote_execution"
            | "list_remote_grants"
            | "revoke_remote_execution"
            | "stop_project_workers"
            | "resume_project_workers"
            | "preview_project_move"
            | "project_move"
            | "session_grants"
            | "list_project_quotas"
            | "set_project_quota"
            | "set_account_quota"
            | "create_project"
    ) {
        return true;
    }
    kind.strip_prefix("set_")
        .or_else(|| kind.strip_prefix("list_"))
        .is_some_and(|name| SessionCapability::from_name(name).is_some())
}

fn command_type(frame: &JsObject) -> Option<String> {
    frame.get("type").and_then(JsValue::as_string).map(encode_node_utf8)
}

fn frame_string(frame: &JsObject, key: &str) -> Option<String> {
    frame.get(key).and_then(JsValue::as_string).map(encode_node_utf8)
}

fn command_allowed_unmapped(frame: &JsObject) -> bool {
    let Some(kind) = command_type(frame) else {
        return false;
    };
    kind == "hello" || kind.starts_with("list_") || kind == "send_session_message"
}

fn command_allowed_for_agent(frame: &JsObject, peer: &AgentPeer) -> bool {
    let Some(kind) = command_type(frame) else {
        return false;
    };
    if kind == "hello"
        || kind.starts_with("list_")
        || matches!(
            kind.as_str(),
            "send_session_message"
                | "check_mailbox_session"
                | "check_remote_computer_use"
                | "check_remote_authsudo"
                | "detach_session"
        )
    {
        return true;
    }
    match kind.as_str() {
        "start_session" => start_session_is_own(frame, peer),
        "attach_session" | "session_rpc" => target_is_self_or_own_child(frame, peer),
        "stop_session" | "interrupt_session" => target_is_own_child_or_tool(frame, peer),
        "restart_session" => target_is_self(frame, peer) || target_is_own_child_or_tool(frame, peer),
        "store_remote_grant" => target_is_own_child_or_tool(frame, peer),
        "session_grants" => target_is_self(frame, peer) && !source_is_authsudo(frame),
        _ => false,
    }
}

/// Broker and network requests can only list or revoke; an authsudo request can also grant.
fn source_is_authsudo(frame: &JsObject) -> bool {
    frame_string(frame, "source").is_some_and(|source| source == "authsudo")
}

fn target_is_self(frame: &JsObject, peer: &AgentPeer) -> bool {
    frame_string(frame, "sessionId").is_some_and(|id| id == encode_node_utf8(&peer.session_id))
}

fn target_is_self_or_own_child(frame: &JsObject, peer: &AgentPeer) -> bool {
    target_is_self(frame, peer) || target_is_own_child_or_tool(frame, peer)
}

fn target_is_own_child_or_tool(frame: &JsObject, peer: &AgentPeer) -> bool {
    let Some(target) = frame_string(frame, "sessionId") else {
        return false;
    };
    let Ok(db) = control_db_path() else {
        return false;
    };
    let target_id: JsString = target.as_str().into();
    let Ok(Some(identity)) = read_session_identity(&db, &target_id) else {
        return false;
    };
    let path = identity.session_path;
    let path_js: JsString = path.as_str().into();
    let own_prefix = format!(
        "pi-host://{}/{}/",
        encode_node_utf8(&peer.host_id),
        encode_node_utf8(&peer.session_id)
    );
    if let Ok(Some(caller)) = tool_session_caller(&db, &path_js) {
        return caller.starts_with(&own_prefix);
    }
    let Ok(Some(metadata)) = read_session_metadata(&db, path_js) else {
        return false;
    };
    if metadata.is_subagent != Some(true) {
        return false;
    }
    let Some(parent) = metadata.parent_session_path else {
        return false;
    };
    let parent_text = encode_node_utf8(&parent);
    if parent_text.starts_with(&own_prefix) {
        return true;
    }
    // A local child names its parent by transcript path.
    if encode_node_utf8(&peer.host_id) != encode_node_utf8(&server_host_id()) {
        return false;
    }
    let parent: JsString = parent_text.into();
    read_session_metadata(&db, parent)
        .ok()
        .flatten()
        .is_some_and(|parent| parent.id == peer.session_id)
}

fn start_session_is_own(frame: &JsObject, peer: &AgentPeer) -> bool {
    if frame.get("resumeSessionId").is_some() {
        return false;
    }
    let reference = if frame.get("toolSession") == Some(&JsValue::Bool(true)) {
        frame.get("caller")
    } else {
        frame.get("parent")
    };
    let Some(reference) = reference else {
        return false;
    };
    reference.get("hostId").and_then(JsValue::as_string) == Some(&peer.host_id)
        && reference.get("sessionId").and_then(JsValue::as_string) == Some(&peer.session_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn peer_values_round_trip() {
        for peer in [
            ClientPeer::User,
            ClientPeer::UnmappedAgent,
            ClientPeer::Agent(AgentPeer {
                host_id: "h".into(),
                session_id: "s".into(),
            }),
        ] {
            assert_eq!(peer_from_value(Some(&peer_to_value(&peer))), Some(peer));
        }
        assert_eq!(peer_from_value(None), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn worker_and_project_scopes_are_agent_scopes_but_user_slices_are_not() {
        assert!(scope_path_marks_agent(
            "0::/pi.slice/piworker.slice/piworker-0123456789abcdef0123456789abcdef.slice/run-p123.scope\n"
        ));
        assert!(scope_path_marks_agent(
            "0::/pi.slice/piworker.slice/pi-worker-abc.scope\n"
        ));
        assert!(scope_path_marks_agent(
            "0::/pi.slice/pi-project.slice/pi-project-pi\\x2drust.slice/pi-project-pi\\x2drust-2077460.scope\n"
        ));
        assert!(!scope_path_marks_agent(
            "0::/user.slice/user-1000.slice/user@1000.service/app.scope\n"
        ));
        assert!(!scope_path_marks_agent(
            "0::/pi.slice/pi-project.slice/pi-project-pi\\x2drust.slice/pi-project-sandbox@pi\\x2drust.service\n"
        ));
    }

    #[test]
    fn missing_forwarded_caller_peer_is_an_unmapped_agent() {
        let frame = pi_js_compat::js_json::parse_lossless(r#"{"type":"start_session"}"#)
            .unwrap()
            .into_object()
            .unwrap();
        assert_eq!(caller_peer_from_frame(&frame), ClientPeer::UnmappedAgent);
        let user = pi_js_compat::js_json::parse_lossless(r#"{"callerPeer":"user"}"#)
            .unwrap()
            .into_object()
            .unwrap();
        assert_eq!(caller_peer_from_frame(&user), ClientPeer::User);
    }

    #[test]
    fn unmapped_agents_fail_closed_for_control_but_keep_listings_and_messages() {
        let frame = |value: &str| {
            pi_js_compat::js_json::parse_lossless(value)
                .unwrap()
                .into_object()
                .unwrap()
        };
        assert!(!command_allowed_unmapped(&frame(r#"{"type":"start_session"}"#)));
        assert!(!command_allowed_unmapped(&frame(r#"{"type":"stop_session"}"#)));
        assert!(!command_allowed_unmapped(&frame(r#"{"type":"set_server_control"}"#)));
        assert!(command_allowed_unmapped(&frame(r#"{"type":"list_sessions"}"#)));
        assert!(command_allowed_unmapped(&frame(r#"{"type":"send_session_message"}"#)));
    }
    #[test]
    fn local_root_server_control_follows_the_root_grant_and_archive_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = JsString::from(dir.path().join("control.sqlite").to_str().unwrap());
        crate::core::session_control_db::initialize_schema(
            &rusqlite::Connection::open(dir.path().join("control.sqlite")).unwrap(),
            None,
        )
        .unwrap();
        let path = JsString::from("/root.jsonl");
        crate::core::session_control_db::with_control_db(&db, |conn| {
            conn.execute(
                "INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES (?,'root','/work','Root','local/root','now','now',1,'hi','now')",
                [&path.to_utf8_lossy()],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!local_root_has_server_control(&db, "root"));
        crate::core::session_control_db::write_session_capability(
            db.clone(),
            SessionCapability::ServerControl,
            path.clone(),
            "root",
            true,
        )
        .unwrap();
        assert!(local_root_has_server_control(&db, "root"));
        crate::core::session_control_db::write_project_capability(
            &db,
            SessionCapability::ServerControl,
            &path,
            &"root".into(),
            false,
        )
        .unwrap();
        assert!(!local_root_has_server_control(&db, "root"));
        crate::core::session_control_db::write_project_capability(
            &db,
            SessionCapability::ServerControl,
            &"pi-host://origin/root/main".into(),
            &"seeded-root".into(),
            true,
        )
        .unwrap();
        assert!(local_root_has_server_control(&db, "seeded-root"));
    }

    #[tokio::test]
    async fn remote_root_server_control_asks_the_home_host_through_the_hub() {
        let state = crate::cli::server_daemon::test_mailbox_state();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = Arc::clone(&seen);
        *state.hub_request.lock().unwrap() = Some(crate::cli::server_hub_requests::HubRequest::new(move |frame| {
            output
                .lock()
                .unwrap()
                .push(pi_js_compat::js_json::stringify_lossless(&JsValue::Object(frame)));
            Box::pin(async {
                JsValue::object([
                    ("success", JsValue::Bool(true)),
                    ("data", JsValue::object([("enabled", JsValue::Bool(true))])),
                ])
            })
        }));
        assert!(remote_root_has_server_control(&state, "origin-host", "origin-root").await);
        let frame: serde_json::Value = {
            let frames = seen.lock().unwrap();
            serde_json::from_str(&frames[0]).unwrap()
        };
        assert_eq!(frame["type"], "check_remote_computer_use");
        assert_eq!(frame["hostId"], "origin-host");
        assert_eq!(frame["sessionId"], "origin-root");
        assert_eq!(frame["capability"], "server_control");

        *state.hub_request.lock().unwrap() = Some(crate::cli::server_hub_requests::HubRequest::new(|_| {
            Box::pin(async {
                JsValue::object([
                    ("success", JsValue::Bool(true)),
                    ("data", JsValue::object([("enabled", JsValue::Bool(false))])),
                ])
            })
        }));
        assert!(!remote_root_has_server_control(&state, "origin-host", "origin-root").await);
    }
}
