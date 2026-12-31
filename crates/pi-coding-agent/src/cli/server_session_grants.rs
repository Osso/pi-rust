//! Server-owned clients for session grants.
mod authsudo;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_js_compat::js_json::{JsString, JsValue};
use secrets_broker_client::{Client, ClientError, TransportStage};
use serde_json::{Value, json};

use super::server_command::CommandContext;
use super::server_session_identity::read_local_identity;
use crate::core::runtime_process::{ProcessIdentity, is_process_identity_alive};
use pi_coding_agent_base::server_wire::server_host_id;

const SHORT_DEADLINE: Duration = Duration::from_secs(2);
const NETWORK_REQUEST_LIMIT: usize = 4096;
const RESPONSE_LIMIT: usize = 65536;

#[derive(Debug)]
enum GrantAction {
    List,
    RevokeBroker(Option<String>),
    RevokeNetwork(Option<u64>),
}

#[derive(Clone, Copy)]
enum Source {
    Broker,
    Network,
}

#[derive(Clone)]
struct GrantDaemons {
    authd: PathBuf,
    broker: PathBuf,
    network: String,
}

impl Default for GrantDaemons {
    fn default() -> Self {
        Self {
            authd: "/run/authd.sock".into(),
            broker: secrets_broker_client::DEFAULT_SOCKET_PATH.into(),
            network: format!("appfw-control-{}", rustix::process::getuid().as_raw()),
        }
    }
}

impl GrantDaemons {
    fn request(&self, root: &str, source: Source, action: &GrantAction) -> Result<Value, String> {
        match source {
            Source::Broker => broker_request(&self.broker, root, action),
            Source::Network => network_request(&self.network, root, action),
        }
    }
}

fn unavailable(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

fn broker_request(socket: &Path, root: &str, action: &GrantAction) -> Result<Value, String> {
    let client = Client::new(socket);
    let result = match action {
        GrantAction::List => client.list_session_grants(root).map(|grants| {
            let grants: Vec<_> = grants
                .into_iter()
                .map(|grant| json!({"scope":grant.scope,"grantedAt":grant.granted_at,"label":grant.label}))
                .collect();
            json!({"status":"ok","grants":grants})
        }),
        GrantAction::RevokeBroker(scope) => client
            .revoke_session_grant(root, scope.as_deref())
            .map(|change| json!({"status":"ok","scopes":change.scopes})),
        GrantAction::RevokeNetwork(_) => return Err("Invalid broker operation".into()),
    };
    match result {
        Ok(value) => Ok(value),
        Err(ClientError::Transport {
            stage: TransportStage::Connect,
            source,
        }) if unavailable(&source) => Ok(json!({"status":"unavailable"})),
        Err(error) => Err(format!("Secrets Broker: {error}")),
    }
}

fn network_request(socket: &str, root: &str, action: &GrantAction) -> Result<Value, String> {
    let request = match action {
        GrantAction::List => json!({"op":"list","rootRef":root}),
        GrantAction::RevokeNetwork(None) => json!({"op":"revoke","rootRef":root}),
        GrantAction::RevokeNetwork(Some(id)) => json!({"op":"revoke","rootRef":root,"id":id}),
        GrantAction::RevokeBroker(_) => return Err("Invalid network operation".into()),
    };
    let bytes = format!("{request}\n");
    if bytes.len() > NETWORK_REQUEST_LIMIT {
        return Err("Network grant request too large".into());
    }
    let address = SocketAddr::from_abstract_name(socket).map_err(|error| error.to_string())?;
    let stream = match UnixStream::connect_addr(&address) {
        Ok(stream) => stream,
        Err(error) if unavailable(&error) => return Ok(json!({"status":"unavailable"})),
        Err(error) => return Err(format!("appfw: {error}")),
    };
    exchange_network(stream, bytes.as_bytes()).map_err(|error| format!("appfw: {error}"))
}

fn exchange_network(mut stream: UnixStream, request: &[u8]) -> io::Result<Value> {
    stream.set_read_timeout(Some(SHORT_DEADLINE))?;
    stream.set_write_timeout(Some(SHORT_DEADLINE))?;
    stream.write_all(request)?;
    let mut response = Vec::new();
    BufReader::new(stream)
        .take((RESPONSE_LIMIT + 1) as u64)
        .read_until(b'\n', &mut response)?;
    if response.len() > RESPONSE_LIMIT || response.last() != Some(&b'\n') {
        return Err(io::Error::other("Invalid network grant response frame"));
    }
    let reply: Value = serde_json::from_slice(&response)?;
    match reply["status"].as_str() {
        Some("ok") => Ok(reply),
        Some("error") => Err(io::Error::other(
            reply["message"].as_str().unwrap_or("Request rejected"),
        )),
        _ => Err(io::Error::other("Invalid network grant response")),
    }
}

fn parse_request(frame: &Value) -> Result<(Source, GrantAction), &'static str> {
    let source = match frame["source"].as_str() {
        Some("broker") => Source::Broker,
        Some("network") => Source::Network,
        _ => return Err("source must be broker, network or authsudo"),
    };
    let action = match (frame["action"].as_str(), source) {
        (Some("list"), _) if frame.get("scope").is_none() && frame.get("ruleId").is_none() => GrantAction::List,
        (Some("revoke"), Source::Broker) if frame.get("ruleId").is_none() => {
            let scope = frame
                .get("scope")
                .map(|scope| {
                    scope
                        .as_str()
                        .filter(|scope| !scope.is_empty())
                        .map(str::to_owned)
                        .ok_or("scope must be a nonempty string")
                })
                .transpose()?;
            GrantAction::RevokeBroker(scope)
        }
        (Some("revoke"), Source::Network) if frame.get("scope").is_none() => {
            let id = frame
                .get("ruleId")
                .map(|id| id.as_u64().ok_or("ruleId must be an unsigned integer"))
                .transpose()?;
            GrantAction::RevokeNetwork(id)
        }
        _ => return Err("Invalid grant action or selector"),
    };
    Ok((source, action))
}

pub(super) async fn session_grants(context: &CommandContext<'_>) -> Result<(), JsString> {
    let db = super::server_worker::control_db_path().map_err(|error| error.message().clone())?;
    session_grants_with(context, &db, GrantDaemons::default()).await
}

async fn session_grants_with(
    context: &CommandContext<'_>,
    db: &JsString,
    daemons: GrantDaemons,
) -> Result<(), JsString> {
    let frame: Value = serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&JsValue::Object(
        context.frame.clone(),
    )))
    .map_err(|error| JsString::from(error.to_string()))?;
    if frame["source"] == "authsudo" {
        return handle_authsudo(context, db, &daemons.authd, &frame).await;
    }
    let (source, action) = match parse_request(&frame) {
        Ok(request) => request,
        Err(error) => {
            context.fail("invalid_request", error);
            return Ok(());
        }
    };
    let Some(session_id) = frame["sessionId"].as_str() else {
        context.fail("invalid_request", "sessionId must be a string");
        return Ok(());
    };
    // UI calls include the current worker PID; standalone sessions cannot use this surface.
    if let Some(pid) = frame.get("workerPid")
        && !matches_worker_pid(context, session_id, pid)
    {
        context.fail("not_server_session", "Session grants need pi server");
        return Ok(());
    }
    let host = server_host_id().to_utf8_lossy();
    let Some(identity) = read_local_identity(db, &session_id.into(), &host)? else {
        context.fail("not_found", "Session metadata not found");
        return Ok(());
    };
    let result = tokio::task::spawn_blocking(move || daemons.request(&identity.root_ref, source, &action))
        .await
        .map_err(|error| JsString::from(error.to_string()))?;
    reply(context, result);
    Ok(())
}

fn reply(context: &CommandContext<'_>, result: Result<Value, String>) {
    match result {
        Ok(value) => context.respond(JsValue::from(value)),
        Err(error) => context.fail("grant_failed", error),
    }
}

/// Answers a target host's question about the authsudo grant of a root session on this host.
pub(in crate::cli) async fn check_remote_authsudo(context: &CommandContext<'_>) -> Result<(), JsString> {
    let id = context
        .frame
        .get("sessionId")
        .and_then(JsValue::as_string)
        .ok_or_else(|| JsString::from("Missing authsudo root session"))?;
    let db = crate::cli::server_worker::control_db_path().map_err(|error| error.message().clone())?;
    let host = server_host_id().to_utf8_lossy();
    let root = format!("{host}/{}", id.to_utf8_lossy());
    let eligible = read_local_identity(&db, id, &host)?
        .is_some_and(|identity| identity.is_main && identity.state == "active" && identity.root_ref == root);
    let refusal = if eligible {
        match authsudo_granted(&GrantDaemons::default().authd, &root).await {
            Ok(true) => None,
            Ok(false) => Some(GRANT_OFF),
            Err(error) => {
                eprintln!("pi server: authsudo grant check for {root}: {error}");
                context.fail("grant_check_failed", error);
                return Ok(());
            }
        }
    } else {
        Some("it is not an active main session")
    };
    context.respond(JsValue::from(match refusal {
        None => json!({"enabled":true}),
        Some(reason) => json!({"enabled":false,"reason":reason}),
    }));
    Ok(())
}

const GRANT_OFF: &str = "the authsudo grant of this session is off; the user can turn it on in the session menu";

/// Whether authd reports an authsudo grant for `root` on this host.
async fn authsudo_granted(authd: &Path, root: &str) -> Result<bool, String> {
    let reply = authsudo::request(authd, root, authsudo::Action::List).await?;
    match (reply["status"].as_str(), reply["granted"].as_bool()) {
        (Some("ok"), granted) => Ok(granted == Some(true)),
        _ => Err("authd is not available".into()),
    }
}

async fn handle_authsudo(
    context: &CommandContext<'_>,
    db: &JsString,
    socket: &Path,
    frame: &Value,
) -> Result<(), JsString> {
    let Some(id) = frame["sessionId"].as_str().filter(|id| !id.is_empty()) else {
        context.fail("invalid_request", "Authsudo needs a sessionId");
        return Ok(());
    };
    let intent = super::server_authsudo_proof::Intent {
        action: frame["action"].as_str().unwrap_or_default(),
        session: id,
        question: "",
        decision: "",
    };
    if context
        .state
        .authsudo_proof
        .as_ref()
        .is_some_and(|proof| !proof.accepts(context, intent))
    {
        context.fail("not_allowed", "A fresh authsudo signature is required");
        return Ok(());
    }
    let host = server_host_id().to_utf8_lossy();
    let Some(identity) = read_local_identity(db, &id.into(), &host)? else {
        context.fail("not_found", "Session metadata not found");
        return Ok(());
    };
    let local_root = format!("{host}/{id}");
    if !identity.is_main || identity.state != "active" || identity.root_ref != local_root {
        context.fail("not_allowed", "Authsudo needs an active local main session");
        return Ok(());
    }
    match authsudo_action(context, frame, id) {
        Ok(action) => reply(context, authsudo::request(socket, &identity.root_ref, action).await),
        Err((code, reason)) => context.fail(code, reason),
    }
    Ok(())
}

fn authsudo_action(
    context: &CommandContext<'_>,
    frame: &Value,
    id: &str,
) -> Result<authsudo::Action, (&'static str, &'static str)> {
    const ALLOWED: [&str; 7] = ["type", "id", "sessionId", "source", "action", "hostId", "authsudoProof"];
    let fields = frame.as_object().expect("grant request object");
    if fields.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err((
            "invalid_request",
            "Authsudo does not accept selectors or worker identity",
        ));
    }
    match frame["action"].as_str() {
        Some("list") => Ok(authsudo::Action::List),
        Some("revoke") => Ok(authsudo::Action::Revoke),
        Some("grant") => {
            let worker = read_registered_worker(context, id)
                .filter(is_process_identity_alive)
                .ok_or(("not_server_session", "Authsudo needs a live session worker"))?;
            Ok(authsudo::Action::Grant(worker.pid, worker.start_time_ticks))
        }
        _ => Err(("invalid_request", "Invalid authsudo grant action")),
    }
}

fn read_registered_worker(context: &CommandContext<'_>, id: &str) -> Option<ProcessIdentity> {
    let worker = lookup_worker(context, id)?;
    let worker = worker.lock().expect("worker state lock");
    if worker.session_id != id || worker.session_path.is_none() || worker.tool_session {
        return None;
    }
    worker.process_identity.clone()
}

fn lookup_worker(context: &CommandContext<'_>, session_id: &str) -> Option<super::server_command::SharedWorker> {
    context
        .state
        .workers
        .lock()
        .expect("server worker map lock")
        .get(&JsString::from(session_id))
        .cloned()
}

fn matches_worker_pid(context: &CommandContext<'_>, session_id: &str, pid: &Value) -> bool {
    let Some(pid) = pid.as_u64() else {
        return false;
    };
    lookup_worker(context, session_id).is_some_and(|worker| {
        worker
            .lock()
            .expect("worker state lock")
            .process_identity
            .as_ref()
            .is_some_and(|identity| u64::from(identity.pid) == pid)
    })
}

pub(super) fn revoke_root(root: &str) {
    revoke_root_with(&GrantDaemons::default(), root);
}

fn revoke_root_with(daemons: &GrantDaemons, root: &str) {
    for (source, action, label) in [
        (Source::Broker, GrantAction::RevokeBroker(None), "Secrets Broker"),
        (Source::Network, GrantAction::RevokeNetwork(None), "appfw"),
    ] {
        match daemons.request(root, source, &action) {
            Ok(reply) if reply["status"] == "ok" => {}
            Ok(_) => eprintln!("Session grants {root}: {label} not available"),
            Err(error) => eprintln!("Session grants {root}: {error}"),
        }
    }
}

#[cfg(test)]
mod tests;
