//! Capability signing for tool processes of this server's sessions, on `project-models/capability.sock`.
//!
//! Contract: `docs/specs/capability-signing.md`. The requester is the `SO_PEERCRED` process,
//! attested to a session by process ancestry; request fields never name the session.

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_js_compat::js_json::JsString;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;

use super::server_attest::{ProcessRequest, project_process_session, resolve_process, worker_snapshot};
use super::server_capability_token::{CapabilityKey, LIFETIME_MS, check_operation, random_nonce};
use super::server_command::ServerState;
use super::server_daemon::project_models::{Relay, bind_relay};
use super::server_daemon::project_supervisor::{authenticate, registered_project};
use super::server_deployments::{self, LEASE_WAIT, SignRefusal};
use super::server_worker::read_projects_mapping;
use crate::core::runtime_process::read_process_identity;
use crate::core::session_control_db::{ReleasePermission, SessionCapability};

const LIMIT: usize = 4096;
const DEADLINE: Duration = Duration::from_secs(2);

/// Whether a session's effective computer use or browser use flag is on now.
pub(super) type Permission = Arc<
    dyn Fn(JsString, SessionCapability) -> Pin<Box<dyn Future<Output = Result<Access, JsString>> + Send>> + Send + Sync,
>;

#[derive(Debug, PartialEq)]
pub(super) enum Access {
    Allowed,
    Off,
    /// A remote tool session admitted without a remote grant never inherits its origin's flag.
    NoRemoteGrant {
        origin: String,
    },
}

impl From<bool> for Access {
    fn from(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Off }
    }
}

pub(super) struct Signer {
    key: CapabilityKey,
    host: String,
    db: JsString,
    state: Arc<ServerState>,
    permission: Permission,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    PublicKey,
    Sign {
        verifier: String,
        op: Map<String, Value>,
        #[serde(flatten)]
        extra: Map<String, Value>,
    },
}

struct AttestedSession {
    id: JsString,
    name: Value,
    root_ref: Value,
    deploy_project: Option<String>,
}

pub(super) const SOCKET: &str = "capability.sock";

pub(super) fn launch(path: &Path, state: &Arc<ServerState>, host: &JsString) -> Option<Relay> {
    let signer = super::server_worker::control_db_path()
        .map_err(|error| error.message().to_utf8_lossy().to_string())
        .and_then(|db| {
            Ok(Signer {
                key: CapabilityKey::load(secrets_broker_client::DEFAULT_SOCKET_PATH.as_ref())?,
                host: host.to_utf8_lossy().to_string(),
                db,
                state: Arc::clone(state),
                permission: session_permission(Arc::clone(state)),
            })
        });
    if let Err(error) = &signer {
        eprintln!("pi server: capability signing unavailable: {error}");
    }
    let uid = rustix::process::getuid().as_raw();
    match bind(&path.with_file_name("project-models"), uid, signer) {
        Ok(relay) => Some(relay),
        Err(error) => {
            eprintln!("pi server: capability socket unavailable: {error}");
            None
        }
    }
}

fn bind(dir: &Path, host_uid: u32, signer: Result<Signer, String>) -> io::Result<Relay> {
    bind_relay(dir, SOCKET, |listener| {
        tokio::spawn(serve(listener, host_uid, Arc::new(signer)))
    })
}

/// The permission rule of [`super::server_daemon`] worker requests, by session ID and flag.
fn session_permission(state: Arc<ServerState>) -> Permission {
    Arc::new(move |id: JsString, capability: SessionCapability| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            let worker = super::server_command_handlers::find_worker(&state, &id);
            let remote = worker.as_ref().is_some_and(|worker| {
                let worker = worker.lock().expect("worker state lock");
                worker.tool_session || worker.remote_tool_grant_hash.is_some()
            });
            match worker {
                Some(worker) if remote => match super::server_command_handlers::ungranted_origin(&worker)? {
                    Some(origin) => Ok(Access::NoRemoteGrant { origin }),
                    None => super::server_command_handlers::check_remote_input(&state, &worker, capability)
                        .await
                        .map(Access::from),
                },
                _ => super::server_computer_use_commands::running_permission(&state, &id, capability).map(Access::from),
            }
        })
    })
}

async fn serve(listener: UnixListener, host_uid: u32, signer: Arc<Result<Signer, String>>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.spawn(serve_client(stream, host_uid, Arc::clone(&signer)));
                }
                Err(error) => {
                    eprintln!("pi server: capability accept failed: {error}");
                    return;
                }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

async fn serve_client(mut stream: UnixStream, host_uid: u32, signer: Arc<Result<Signer, String>>) {
    let result = tokio::time::timeout(DEADLINE + LEASE_WAIT, async {
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        let project_uid = (peer.uid.as_raw() != host_uid).then_some(peer.uid.as_raw());
        let pid = peer.pid.as_raw_nonzero().get() as u32;
        let request = tokio::time::timeout(DEADLINE, read_request(&mut stream)).await??;
        let reply = match (request, signer.as_ref()) {
            (None, _) => error("invalid_request", "Expected a public_key or sign request"),
            (_, Err(message)) => error("unavailable", message),
            (Some(Request::PublicKey), Ok(signer)) if project_uid.is_none() => public_key(signer),
            (Some(Request::PublicKey), Ok(signer)) => match attest(signer, pid, project_uid, false).await {
                Ok(Some(_)) => public_key(signer),
                _ => error("unknown_session", "Unregistered project peer"),
            },
            (Some(Request::Sign { verifier, extra, .. }), Ok(_)) if verifier == "deploy" && !extra.is_empty() => {
                error("invalid_request", "Deploy accepts only type, verifier and op")
            }
            (Some(Request::Sign { verifier, op, .. }), Ok(signer)) => {
                sign(signer, pid, project_uid, &verifier, op).await
            }
        };
        stream.write_all(format!("{reply}\n").as_bytes()).await
    })
    .await;
    if let Ok(Err(error)) = result
        && !matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::TimedOut
        )
    {
        eprintln!("pi server: capability client: {error}");
    }
}

async fn read_request(stream: &mut UnixStream) -> io::Result<Option<Request>> {
    let mut bytes = Vec::with_capacity(LIMIT);
    let mut reader = BufReader::new(stream).take((LIMIT + 1) as u64);
    reader.read_until(b'\n', &mut bytes).await?;
    let complete = bytes.len() <= LIMIT && bytes.last() == Some(&b'\n');
    Ok(complete.then(|| serde_json::from_slice(&bytes).ok()).flatten())
}

fn error(code: &str, message: impl Into<String>) -> Value {
    json!({"status":"error","code":code,"message":message.into()})
}

fn public_key(signer: &Signer) -> Value {
    json!({
        "status":"ok",
        "host":signer.host,
        "algorithm":"ed25519",
        "publicKey":signer.key.public_key(),
        "fingerprint":signer.key.fingerprint(),
    })
}

async fn sign(signer: &Signer, pid: u32, project_uid: Option<u32>, verifier: &str, op: Map<String, Value>) -> Value {
    let capability = match check_operation(verifier, &op) {
        Ok(capability) => capability,
        Err(message) => return error("invalid_request", message),
    };
    let session = match attest_restored(signer, pid, project_uid, verifier == "deploy").await {
        Ok(Some(session)) => session,
        Ok(None) => return error("unknown_session", "The requester is not a process of an active session"),
        Err(message) => return error("unavailable", message),
    };
    // Browser commands follow the browser use flag; niri follows computer use. Enpass needs only an
    // attested active session: Secrets Broker asks the human before it grants.
    let (flag, label) = match verifier {
        "browser" => (SessionCapability::BrowserUse, "Browser use"),
        "deploy" => return sign_deploy(signer, capability, session, op).await,
        "enpass" => return signed(signer, verifier, capability, session, op),
        _ => (SessionCapability::ComputerUse, "Computer use"),
    };
    let id = session.id.to_utf8_lossy();
    match (signer.permission)(id.as_str().into(), flag).await {
        Ok(Access::Allowed) => {}
        Ok(Access::Off) => return error("not_allowed", format!("{label} is off for session {id}")),
        Ok(Access::NoRemoteGrant { origin }) => {
            let message =
                format!("{label} is off for session {id}: this host has no remote grant for its origin {origin}");
            return error("not_allowed", message);
        }
        Err(message) => return error("unavailable", message.to_utf8_lossy().to_string()),
    }
    signed(signer, verifier, capability, session, op)
}

async fn sign_deploy(
    signer: &Signer,
    capability: &'static str,
    session: AttestedSession,
    op: Map<String, Value>,
) -> Value {
    let Some(project) = session.deploy_project.as_deref() else {
        return error(
            "not_allowed",
            "Deploy requires a managed project session or a session listed in /etc/pi-projects/sessions",
        );
    };
    let (permission, label) = if op["action"] == "app.logs" {
        (ReleasePermission::Journal, "Journal access")
    } else {
        (ReleasePermission::Deployments, "Deploy")
    };
    let checked = server_deployments::check_signing(&signer.state, &signer.db, &session.id, project, permission).await;
    if let Err(refusal) = checked {
        let id = session.id.to_utf8_lossy();
        return match refusal {
            SignRefusal::Off => error("not_allowed", format!("{label} is off for session {id}")),
            SignRefusal::Ineligible => error(
                "not_allowed",
                format!("Session {id} is not a live main session of a registered project"),
            ),
            SignRefusal::Unavailable(reason) => error(
                "unavailable",
                format!("{label} cannot sign for session {id}: {}", reason.to_utf8_lossy()),
            ),
        };
    }
    signed(signer, "deploy", capability, session, op)
}

fn signed(
    signer: &Signer,
    verifier: &str,
    capability: &'static str,
    session: AttestedSession,
    op: Map<String, Value>,
) -> Value {
    let claims = Claims {
        verifier,
        capability,
        session,
        op,
    };
    match claims.payload(signer) {
        Ok(payload) => json!({"status":"ok","token":signer.key.sign_token(&payload)}),
        Err(message) => error("unavailable", message),
    }
}

/// A job can ask while its session is still reopening after a server start: check again after each
/// finished restore before refusing.
async fn attest_restored(
    signer: &Signer,
    pid: u32,
    project_uid: Option<u32>,
    deploy: bool,
) -> Result<Option<AttestedSession>, String> {
    let found = async {
        loop {
            let next_restore = signer.state.restoring.next_finish();
            let session = attest(signer, pid, project_uid, deploy).await?;
            match next_restore {
                Some(finished) if session.is_none() => finished.await,
                _ => return Ok(session),
            }
        }
    };
    tokio::time::timeout(LEASE_WAIT, found).await.unwrap_or(Ok(None))
}

/// The active session that `pid` belongs to, by the attestation ancestry rule.
async fn attest(
    signer: &Signer,
    pid: u32,
    project_uid: Option<u32>,
    deploy: bool,
) -> Result<Option<AttestedSession>, String> {
    let Ok(identity) = read_process_identity(pid) else {
        return Ok(None);
    };
    let request = ProcessRequest {
        pid,
        start_time: identity.start_time_ticks,
    };
    if let Some(uid) = project_uid {
        let state = Arc::clone(&signer.state);
        let host = signer.host.clone();
        return tokio::task::spawn_blocking(move || project_session(request, &state, uid, &host, deploy))
            .await
            .map_err(|error| error.to_string());
    }
    let workers = worker_snapshot(Arc::clone(&signer.state));
    let db = signer.db.clone();
    let reply = tokio::task::spawn_blocking(move || resolve_process(request, &db, &workers))
        .await
        .map_err(|error| error.to_string())?;
    if reply["status"] == "error" {
        return Err("Session attestation failed".to_owned());
    }
    let active = reply["status"] == "known" && reply["state"] == "active";
    if !active {
        return Ok(None);
    }
    let id = reply["sessionId"].as_str().unwrap_or_default().into();
    Ok(Some(AttestedSession {
        deploy_project: deploy
            .then(|| server_deployments::read_host_session_project(&id))
            .flatten(),
        id,
        name: reply["label"].clone(),
        root_ref: reply["rootRef"].clone(),
    }))
}

/// The peer UID selects the project. The worker registration can only veto that selection.
fn deploy_project_id(state: &ServerState, session: &JsString, uid: u32) -> Option<String> {
    let mapping = read_projects_mapping().ok()?;
    let mut owners = mapping.lines().filter_map(|row| {
        let mut fields = row.split_whitespace();
        let id = fields.next()?;
        let owner = fields.next()?.parse::<u32>().ok()?;
        fields.next()?;
        (owner == uid).then_some(id)
    });
    let id = owners.next()?;
    if owners.next().is_some() || registered_project(state, session)? != id {
        return None;
    }
    Some(id.to_owned())
}

fn project_session(
    request: ProcessRequest,
    state: &ServerState,
    uid: u32,
    host: &str,
    deploy: bool,
) -> Option<AttestedSession> {
    let (session, attested_worker) = project_process_session(request, state)?;
    let deploy_project = if deploy {
        Some(deploy_project_id(state, &session, uid)?)
    } else {
        authenticate(state, uid, &session, "capability").ok()?;
        None
    };
    let worker = super::server_command_handlers::find_worker(state, &session)?;
    if !Arc::ptr_eq(&worker, &attested_worker) {
        return None;
    }
    let worker = worker.lock().expect("worker lock");
    let id = session.to_utf8_lossy();
    let label = worker.name.as_ref().unwrap_or(&session).to_utf8_lossy();
    Some(AttestedSession {
        root_ref: json!(format!("{host}/{id}")),
        name: json!(label),
        id: session,
        deploy_project,
    })
}

struct Claims<'a> {
    verifier: &'a str,
    capability: &'static str,
    session: AttestedSession,
    op: Map<String, Value>,
}

impl Claims<'_> {
    fn payload(self, signer: &Signer) -> Result<Value, String> {
        let issued = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_millis() as u64;
        let mut payload = json!({
            "v":1,
            "host":signer.host,
            "fingerprint":signer.key.fingerprint(),
            "verifier":self.verifier,
            "capability":self.capability,
            "sessionId":self.session.id.to_utf8_lossy(),
            "sessionName":self.session.name,
            "rootRef":self.session.root_ref,
            "op":self.op,
            "nonce":random_nonce()?,
            "issuedAtMs":issued,
            "expiresAtMs":issued + LIFETIME_MS,
        });
        if let Some(project) = self.session.deploy_project {
            payload["projectId"] = Value::String(project);
        }
        Ok(payload)
    }
}

#[cfg(test)]
pub(super) mod tests;
