//! Capability signing for tool processes of this server's sessions, on `@pi-capability-<uid>`.
//!
//! Contract: `docs/specs/capability-signing.md`. The requester is the `SO_PEERCRED` process,
//! attested to a session by process ancestry; request fields never name the session.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_js_compat::js_json::JsString;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;

use super::server_attest::{ProcessRequest, WorkerSnapshot, bind_listener, resolve_process, worker_snapshot};
use super::server_capability_token::{CapabilityKey, KEY_FILE, LIFETIME_MS, check_operation, random_nonce};
use super::server_command::ServerState;
use crate::core::runtime_process::read_process_identity;
use crate::core::session_control_db::SessionCapability;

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
    workers: WorkerSnapshot,
    permission: Permission,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    PublicKey,
    Sign { verifier: String, op: Map<String, Value> },
}

struct AttestedSession {
    id: String,
    name: Value,
    root_ref: Value,
}

pub(super) fn socket_name() -> String {
    format!("pi-capability-{}", rustix::process::getuid().as_raw())
}

/// Starts the capability socket; signing is unavailable when the key or control DB is.
pub(super) fn launch(state: &Arc<ServerState>, host: &JsString) {
    let name = socket_name();
    let signer = super::server_worker::control_db_path()
        .map_err(|error| error.message().to_utf8_lossy().to_string())
        .and_then(|db| {
            Ok(Signer {
                key: CapabilityKey::load(&key_path()?)?,
                host: host.to_utf8_lossy().to_string(),
                db,
                workers: worker_snapshot(Arc::clone(state)),
                permission: session_permission(Arc::clone(state)),
            })
        });
    let listener = bind_listener(&name).map_err(|error| error.to_string());
    match signer.and_then(|signer| Ok((signer, listener?))) {
        Ok((signer, listener)) => {
            tokio::spawn(serve(listener, Arc::new(signer)));
        }
        Err(error) => eprintln!("pi server: capability signing unavailable at @{name}: {error}"),
    }
}

fn key_path() -> Result<std::path::PathBuf, String> {
    let root = crate::config::get_user_state_root().map_err(|error| error.message().to_utf8_lossy().to_string())?;
    Ok(std::path::Path::new(&*root.to_utf8_lossy()).join(KEY_FILE))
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

pub(super) async fn serve(listener: UnixListener, signer: Arc<Signer>) {
    let uid = rustix::process::getuid().as_raw();
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Some(pid) = peer_pid(&stream, uid) {
                        clients.spawn(serve_client(stream, pid, Arc::clone(&signer)));
                    }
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

/// The peer's pid when it runs as this server's uid.
fn peer_pid(stream: &UnixStream, uid: u32) -> Option<u32> {
    match rustix::net::sockopt::socket_peercred(stream) {
        Ok(peer) if peer.uid.as_raw() == uid => Some(peer.pid.as_raw_nonzero().get() as u32),
        Ok(peer) => {
            eprintln!("pi server: capability request refused for uid {}", peer.uid.as_raw());
            None
        }
        Err(error) => {
            eprintln!("pi server: capability peer check failed: {error}");
            None
        }
    }
}

async fn serve_client(mut stream: UnixStream, pid: u32, signer: Arc<Signer>) {
    let result = tokio::time::timeout(DEADLINE, async {
        let reply = match read_request(&mut stream).await? {
            Some(Request::PublicKey) => public_key(&signer),
            Some(Request::Sign { verifier, op }) => sign(&signer, pid, &verifier, op).await,
            None => error("invalid_request", "Expected a public_key or sign request"),
        };
        stream.write_all(format!("{reply}\n").as_bytes()).await
    })
    .await;
    if let Ok(Err(error)) = result
        && !matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset)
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

async fn sign(signer: &Signer, pid: u32, verifier: &str, op: Map<String, Value>) -> Value {
    let capability = match check_operation(verifier, &op) {
        Ok(capability) => capability,
        Err(message) => return error("invalid_request", message),
    };
    let session = match attest(signer, pid).await {
        Ok(Some(session)) => session,
        Ok(None) => return error("unknown_session", "The requester is not a process of an active session"),
        Err(message) => return error("unavailable", message),
    };
    // Browser commands follow the browser use flag; niri follows computer use.
    let (flag, label) = match verifier {
        "browser" => (SessionCapability::BrowserUse, "Browser use"),
        _ => (SessionCapability::ComputerUse, "Computer use"),
    };
    match (signer.permission)(session.id.as_str().into(), flag).await {
        Ok(Access::Allowed) => {}
        Ok(Access::Off) => return error("not_allowed", format!("{label} is off for session {}", session.id)),
        Ok(Access::NoRemoteGrant { origin }) => {
            let message = format!(
                "{label} is off for session {}: this host has no remote grant for its origin {origin}",
                session.id
            );
            return error("not_allowed", message);
        }
        Err(message) => return error("unavailable", message.to_utf8_lossy().to_string()),
    }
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

/// The active session that `pid` belongs to, by the attestation ancestry rule.
async fn attest(signer: &Signer, pid: u32) -> Result<Option<AttestedSession>, String> {
    let Ok(identity) = read_process_identity(pid) else {
        return Ok(None);
    };
    let request = ProcessRequest {
        pid,
        start_time: identity.start_time_ticks,
    };
    let (db, host, workers) = (signer.db.clone(), signer.host.clone(), Arc::clone(&signer.workers));
    let reply = tokio::task::spawn_blocking(move || resolve_process(request, &db, &host, &workers))
        .await
        .map_err(|error| error.to_string())?;
    if reply["status"] == "error" {
        return Err("Session attestation failed".to_owned());
    }
    let active = reply["status"] == "known" && reply["state"] == "active";
    Ok(active.then(|| AttestedSession {
        id: reply["sessionId"].as_str().unwrap_or_default().to_owned(),
        name: reply["label"].clone(),
        root_ref: reply["rootRef"].clone(),
    }))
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
        Ok(json!({
            "v":1,
            "host":signer.host,
            "fingerprint":signer.key.fingerprint(),
            "verifier":self.verifier,
            "capability":self.capability,
            "sessionId":self.session.id,
            "sessionName":self.session.name,
            "rootRef":self.session.root_ref,
            "op":self.op,
            "nonce":random_nonce()?,
            "issuedAtMs":issued,
            "expiresAtMs":issued + LIFETIME_MS,
        }))
    }
}

#[cfg(test)]
mod tests;
