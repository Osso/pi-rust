//! Linux session process attestation over a dedicated abstract socket.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener as StdUnixListener};
use std::sync::Arc;
use std::time::Duration;

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, stringify_lossless};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::cli::server_command::{ServerState, SharedWorker};
use crate::cli::server_hub_requests::HubRequest;
use crate::cli::server_session_identity::read_local_identity;
use crate::core::runtime_process::{ProcessIdentity, is_process_identity_alive, read_live_process_parent};
use crate::core::session_control_db::{
    SessionCapability, SessionIdentity, list_session_capability, read_foreign_root_state,
    read_server_runner_identities, read_session_capability, read_session_identity,
};

const LIMIT: usize = 4096;
const DEADLINE: Duration = Duration::from_secs(2);
/// How long an attestation waits for a foreign root's host to answer its local network flag.
const ORIGIN_DEADLINE: Duration = Duration::from_secs(1);
/// How long an origin's answer (on, off or unanswered) is reused. appfw asks on every new flow
/// from a single synchronous queue, so a hub round trip per flow would stall the whole host.
const ORIGIN_ANSWER_TTL: Duration = Duration::from_secs(5);
pub(super) type WorkerSnapshot = Arc<dyn Fn() -> Vec<(ProcessIdentity, JsString)> + Send + Sync>;

pub(super) fn launch(state: Arc<ServerState>, host: &JsString) -> Option<JoinHandle<()>> {
    let name = format!("pi-attest-{}", rustix::process::getuid().as_raw());
    let listener = match bind_listener(&name) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("pi server: attestation unavailable at @{name}: {error}");
            return None;
        }
    };
    let db = match super::server_worker::control_db_path() {
        Ok(db) => db,
        Err(error) => {
            eprintln!(
                "pi server: attestation unavailable: {}",
                error.message().to_utf8_lossy()
            );
            return None;
        }
    };
    Some(tokio::spawn(serve(
        listener,
        db,
        host.to_utf8_lossy(),
        worker_snapshot(Arc::clone(&state)),
        Arc::new(OriginFlags::new(origin_requests(state), ORIGIN_ANSWER_TTL)),
    )))
}

/// Hub requests through the daemon's hub link of the moment: a spoke link can open after launch.
pub(in crate::cli) fn origin_requests(state: Arc<ServerState>) -> HubRequest {
    HubRequest::new(move |frame| {
        let hub = state.hub_request.lock().expect("hub request lock").clone();
        Box::pin(async move {
            match hub {
                Some(hub) => hub.request(frame).await,
                None => JsValue::Null,
            }
        })
    })
}

/// Process identities of the live session workers, read when a request arrives.
pub(super) fn worker_snapshot(state: Arc<ServerState>) -> WorkerSnapshot {
    Arc::new(move || {
        state
            .workers
            .lock()
            .expect("server worker map lock")
            .values()
            .filter_map(|worker| {
                let worker = worker.lock().expect("worker state lock");
                if worker.session_id.is_empty() || worker.session_path.is_none() {
                    return None;
                }
                Some((worker.process_identity.clone()?, worker.session_id.clone()))
            })
            .collect()
    })
}

pub(super) fn bind_listener(name: &str) -> io::Result<UnixListener> {
    let addr = SocketAddr::from_abstract_name(name)?;
    let listener = StdUnixListener::bind_addr(&addr)?;
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener)
}

async fn serve(listener: UnixListener, db: JsString, host: String, workers: WorkerSnapshot, origin: Arc<OriginFlags>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.spawn(serve_client(stream, db.clone(), host.clone(), Arc::clone(&workers), Arc::clone(&origin)));
                }
                Err(error) => {
                    eprintln!("pi server: attestation accept failed: {error}");
                    return;
                }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Process(ProcessRequest),
    Root(RootRequest),
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ProcessRequest {
    pub(super) pid: u32,
    pub(super) start_time: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RootRequest {
    root_ref: String,
}

async fn serve_client(
    mut stream: UnixStream,
    db: JsString,
    host: String,
    workers: WorkerSnapshot,
    origin: Arc<OriginFlags>,
) {
    let result = tokio::time::timeout(DEADLINE, async {
        let mut bytes = Vec::with_capacity(LIMIT);
        let mut reader = BufReader::new(&mut stream).take((LIMIT + 1) as u64);
        reader.read_until(b'\n', &mut bytes).await?;
        let reply = if bytes.len() <= LIMIT && bytes.last() == Some(&b'\n') {
            match serde_json::from_slice::<Request>(&bytes) {
                Ok(request) => {
                    let requested_root = match &request {
                        Request::Root(request) => Some(request.root_ref.clone()),
                        Request::Process(_) => None,
                    };
                    let resolver_host = host.clone();
                    let mut reply =
                        tokio::task::spawn_blocking(move || resolve(request, &db, &resolver_host, &workers))
                            .await
                            .unwrap_or_else(|_| json!({"status":"error"}));
                    let root_ref = requested_root.or_else(|| reply["rootRef"].as_str().map(str::to_owned));
                    follow_origin_local_network(&mut reply, root_ref.as_deref(), &host, &origin).await;
                    reply
                }
                Err(_) => json!({"status":"error"}),
            }
        } else {
            json!({"status":"error"})
        };
        stream.write_all(format!("{reply}\n").as_bytes()).await
    })
    .await;
    if let Ok(Err(error)) = result
        && error.kind() != io::ErrorKind::BrokenPipe
        && error.kind() != io::ErrorKind::ConnectionReset
    {
        eprintln!("pi server: attestation client: {error}");
    }
}

/// The local network flags of foreign roots, asked of their hosts and reused for `ttl`.
pub(super) struct OriginFlags {
    hub: HubRequest,
    ttl: Duration,
    answers: std::sync::Mutex<HashMap<String, (tokio::time::Instant, bool)>>,
}

impl OriginFlags {
    fn new(hub: HubRequest, ttl: Duration) -> Self {
        Self {
            hub,
            ttl,
            answers: Default::default(),
        }
    }

    async fn local_network(&self, host: &str, root_host: &str, root_id: &str) -> bool {
        let key = format!("{root_host}/{root_id}");
        let now = tokio::time::Instant::now();
        if let Some((asked, enabled)) = self.answers.lock().expect("origin answers lock").get(&key)
            && now.duration_since(*asked) < self.ttl
        {
            return *enabled;
        }
        let enabled = origin_local_network(&self.hub, host, root_host, root_id).await;
        let mut answers = self.answers.lock().expect("origin answers lock");
        answers.retain(|_, (asked, _)| now.duration_since(*asked) < self.ttl);
        answers.insert(key, (now, enabled));
        enabled
    }
}

/// A session whose root lives on another host follows that root's local network flag, asked of
/// the root's host (user decision 2026-12-15: no remote grant is needed) and reused for
/// `ORIGIN_ANSWER_TTL`. Only an `active` reply whose own flag is off asks; an unanswered question
/// leaves it off.
async fn follow_origin_local_network(reply: &mut Value, root_ref: Option<&str>, host: &str, origin: &OriginFlags) {
    let field = SessionCapability::LocalNetwork.field();
    let Some((root_host, root_id)) = root_ref.and_then(|root| root.split_once('/')) else {
        return;
    };
    if root_host == host || reply.get(field) != Some(&json!(false)) {
        return;
    }
    reply[field] = json!(origin.local_network(host, root_host, root_id).await);
}

pub(super) async fn origin_local_network(origin: &HubRequest, host: &str, root_host: &str, root_id: &str) -> bool {
    let frame = JsObject::from([
        ("type".into(), JsValue::String("check_remote_computer_use".into())),
        ("hostId".into(), JsValue::String(root_host.into())),
        ("sessionId".into(), JsValue::String(root_id.into())),
        ("grantorHostId".into(), JsValue::String(host.into())),
        (
            "capability".into(),
            JsValue::String(SessionCapability::LocalNetwork.name().into()),
        ),
    ]);
    let Ok(reply) = tokio::time::timeout(ORIGIN_DEADLINE, origin.request(frame)).await else {
        eprintln!("pi server: attestation: local network of {root_host}/{root_id} timed out");
        return false;
    };
    if reply.get("success") != Some(&JsValue::Bool(true)) {
        eprintln!(
            "pi server: attestation: local network of {root_host}/{root_id}: {}",
            stringify_lossless(&reply)
        );
        return false;
    }
    reply.get("data").and_then(|data| data.get("enabled")) == Some(&JsValue::Bool(true))
}

fn resolve(request: Request, db: &JsString, host: &str, workers: &WorkerSnapshot) -> Value {
    match request {
        Request::Root(request) => resolve_root(&request.root_ref, db, host),
        Request::Process(request) => attest_process(request, db, host, workers),
    }
}

/// The lifecycle state of the root session named by a `<host>/<id>` reference.
fn resolve_root(root_ref: &str, db: &JsString, host: &str) -> Value {
    let Some((root_host, id)) = root_ref.split_once('/') else {
        return json!({"status":"error"});
    };
    if root_host.is_empty() || id.is_empty() || id.contains('/') {
        return json!({"status":"error"});
    }
    if root_host != host {
        return match read_foreign_root_state(db, root_ref) {
            // Only a main session of this host can sign a deployment.
            Ok((state, generation)) => root_reply(state, generation, false, |_| false),
            Err(error) => database_error(error),
        };
    }
    match read_local_identity(db, &id.into(), host) {
        Ok(Some(identity)) => {
            // The root's own flags only: its path is its metadata row, sub-agents do not inherit here.
            let deployments = root_allows_deployments(db, &identity);
            root_reply(identity.state, identity.authsudo_generation, deployments, |flag| {
                root_flag(db, &identity, flag)
            })
        }
        Ok(None) => json!({"state":"deleted"}),
        Err(error) => identity_error(&error),
    }
}

/// The flags appfw reads from an `active` reply.
const ATTESTED_FLAGS: [SessionCapability; 2] = [SessionCapability::LocalNetwork, SessionCapability::WarpAccess];

/// Whether the root session itself (not an ancestor) has `flag` on.
fn root_flag(db: &JsString, identity: &SessionIdentity, flag: SessionCapability) -> bool {
    match list_session_capability(db, flag) {
        Ok(rows) => rows.iter().any(|row| {
            encode_node_utf8(&row.session_path) == identity.session_path
                && encode_node_utf8(&row.session_id) == identity.session_id
        }),
        Err(error) => {
            eprintln!("pi server: attestation control DB: {}", error.message().to_utf8_lossy());
            false
        }
    }
}

/// Whether the root session may sign a deployment, so that appfw lets it reach the Release Manager.
fn root_allows_deployments(db: &JsString, identity: &SessionIdentity) -> bool {
    let (id, path) = (
        identity.session_id.as_str().into(),
        identity.session_path.as_str().into(),
    );
    super::server_deployments::allows_deployments(db, &id, &path).unwrap_or_else(|error| {
        eprintln!("pi server: attestation control DB: {}", error.to_utf8_lossy());
        false
    })
}

fn root_reply(
    state: &str,
    generation: u64,
    allow_deployments: bool,
    flag_on: impl Fn(SessionCapability) -> bool,
) -> Value {
    let mut reply = json!({"state":state});
    if state == "active" {
        reply["authsudoGeneration"] = json!(generation);
        reply["allowDeployments"] = json!(allow_deployments);
        for flag in ATTESTED_FLAGS {
            reply[flag.field()] = json!(flag_on(flag));
        }
    }
    reply
}

fn database_error(error: crate::core::session_control_db::ControlDbError) -> Value {
    identity_error(error.message())
}

fn identity_error(message: &JsString) -> Value {
    eprintln!("pi server: attestation control DB: {}", message.to_utf8_lossy());
    json!({"status":"error"})
}

type RegisteredProcesses = HashMap<(u32, u64), JsString>;

fn read_registered_processes(
    db: &JsString,
    workers: &WorkerSnapshot,
) -> Result<RegisteredProcesses, crate::core::session_control_db::ControlDbError> {
    let workers = workers();
    let runners = read_server_runner_identities(db)?;
    let mut registered = HashMap::new();
    for (identity, session) in workers.into_iter().chain(runners) {
        registered
            .entry((identity.pid, identity.start_time_ticks))
            .or_insert(session);
    }
    Ok(registered)
}

/// Also knows the worker process of a managed project session, so that authd can verify a grant.
/// Processes below that worker run in the project's sandbox and stay unknown.
pub(super) fn attest_process(request: ProcessRequest, db: &JsString, host: &str, workers: &WorkerSnapshot) -> Value {
    let reply = resolve_process(request, db, workers);
    if reply["status"] != "unknown" {
        return reply;
    }
    let requested = |identity: &ProcessIdentity| {
        (identity.pid, identity.start_time_ticks) == (request.pid, request.start_time)
            && is_process_identity_alive(identity)
    };
    let Some((_, session)) = workers().into_iter().find(|(identity, _)| requested(identity)) else {
        return reply;
    };
    match read_local_identity(db, &session, host) {
        Ok(Some(identity)) => process_reply(&identity, db),
        Ok(None) => reply,
        Err(error) => identity_error(&error),
    }
}

pub(super) fn resolve_process(request: ProcessRequest, db: &JsString, workers: &WorkerSnapshot) -> Value {
    let registered = match read_registered_processes(db, workers) {
        Ok(registered) => registered,
        Err(error) => return database_error(error),
    };
    let Some((session, chain)) = match_ancestor(request, &registered) else {
        return json!({"status":"unknown"});
    };
    match read_session_identity(db, session) {
        Ok(Some(identity)) if chain_is_live(&chain) => process_reply(&identity, db),
        Ok(_) => json!({"status":"unknown"}),
        Err(error) => database_error(error),
    }
}

fn process_reply(identity: &SessionIdentity, db: &JsString) -> Value {
    let mut reply = serde_json::to_value(identity).expect("session identity is serializable");
    if identity.state == "active" {
        reply["authsudoGeneration"] = json!(identity.authsudo_generation);
        for flag in ATTESTED_FLAGS {
            match read_session_capability(db, flag, identity.session_path.as_str()) {
                Ok(enabled) => reply[flag.field()] = json!(enabled),
                Err(error) => return database_error(error),
            }
        }
    }
    reply["status"] = json!("known");
    reply
}

type ProcessChain = Vec<(ProcessIdentity, u32)>;

fn chain_is_live(chain: &ProcessChain) -> bool {
    chain
        .iter()
        .all(|(identity, parent)| read_live_process_parent(identity.pid).as_ref() == Some(&(identity.clone(), *parent)))
}

/// Project signing accepts runner reports only for the lifetime of their worker registration.
pub(super) fn project_process_session(
    request: ProcessRequest,
    state: &ServerState,
) -> Option<(JsString, SharedWorker)> {
    let workers = state.workers.lock().expect("server worker map lock").clone();
    let (live, runners) = project_processes(&workers);
    // A report must not override the ancestry of a registered worker.
    let matched = match_ancestor(request, &live).or_else(|| match_ancestor(request, &runners))?;
    let (id, chain) = matched;
    if !chain_is_live(&chain) {
        return None;
    }
    Some((id.clone(), Arc::clone(workers.get(id)?)))
}

fn project_processes(
    workers: &indexmap::IndexMap<JsString, SharedWorker>,
) -> (RegisteredProcesses, RegisteredProcesses) {
    let mut live = RegisteredProcesses::new();
    let mut runners = RegisteredProcesses::new();
    let mut conflicting = HashSet::new();
    for (id, worker) in workers {
        let worker = worker.lock().expect("worker state lock");
        if id.is_empty() || &worker.session_id != id || worker.session_path.is_none() {
            continue;
        }
        if let Some(process) = &worker.process_identity {
            live.insert((process.pid, process.start_time_ticks), id.clone());
        }
        for runner in &worker.project_runners {
            let key = (runner.pid, runner.start_time_ticks);
            if runners.insert(key, id.clone()).is_some() {
                conflicting.insert(key);
            }
        }
    }
    runners.retain(|key, _| !conflicting.contains(key));
    (live, runners)
}

/// Whether `process` is `ancestor` or runs below it. Both must be alive.
pub(super) fn runs_below(process: ProcessRequest, ancestor: &ProcessRequest) -> bool {
    let target = RegisteredProcesses::from([((ancestor.pid, ancestor.start_time), JsString::default())]);
    match_ancestor(process, &target).is_some_and(|(_, chain)| chain_is_live(&chain))
}

fn match_ancestor(request: ProcessRequest, registered: &RegisteredProcesses) -> Option<(&JsString, ProcessChain)> {
    let mut pid = request.pid;
    let mut newest_start = request.start_time;
    let mut chain = Vec::new();
    while pid != 0 && chain.len() < 256 {
        let (identity, parent) = read_live_process_parent(pid)?;
        if identity.start_time_ticks > newest_start
            || (chain.is_empty() && identity.start_time_ticks != request.start_time)
        {
            return None;
        }
        newest_start = identity.start_time_ticks;
        chain.push((identity, parent));
        if let Some(session) = registered.get(&(pid, newest_start)) {
            return Some((session, chain));
        }
        if parent == pid {
            return None;
        }
        pid = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::runtime_process::read_process_identity;
    use crate::core::session_control_db::{
        archive_session, register_server_session, remove_session_metadata, serialize_process_identity, with_control_db,
    };
    use tokio::process::Command;

    fn seed_session(db: &JsString, id: &str) {
        with_control_db(db, |conn| {
            conn.execute("INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES (?,?,'/tmp','Test label','test-host/root','now','now',0,'','now')", [format!("/{id}.jsonl"), id.to_owned()])?;
            Ok(())
        }).unwrap();
        register_server_session(db, &format!("/{id}.jsonl").into(), None, false, None).unwrap();
    }

    fn connect(name: &str) -> UnixStream {
        let addr = SocketAddr::from_abstract_name(name).unwrap();
        let stream = std::os::unix::net::UnixStream::connect_addr(&addr).unwrap();
        stream.set_nonblocking(true).unwrap();
        UnixStream::from_std(stream).unwrap()
    }

    async fn call(name: &str, bytes: &[u8]) -> Value {
        let mut stream = connect(name);
        stream.write_all(bytes).await.unwrap();
        let mut reply = String::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut reply))
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    async fn attest(name: &str, pid: u32, start: u64) -> Value {
        call(name, format!("{}\n", json!({"pid":pid,"startTime":start})).as_bytes()).await
    }

    fn fixture_listener(db: &JsString, workers: WorkerSnapshot) -> (String, JoinHandle<()>) {
        let no_hub = HubRequest::new(|_| Box::pin(async { JsValue::Null }));
        fixture_listener_with_hub(db, workers, no_hub, ORIGIN_ANSWER_TTL)
    }

    fn fixture_listener_with_hub(
        db: &JsString,
        workers: WorkerSnapshot,
        hub: HubRequest,
        ttl: Duration,
    ) -> (String, JoinHandle<()>) {
        let name = format!("pi-attest-test-{}", pi_ai::utils::random_uuid::random_uuid().unwrap());
        let listener = bind_listener(&name).unwrap();
        let task = tokio::spawn(serve(
            listener,
            db.clone(),
            "test-host".into(),
            workers,
            Arc::new(OriginFlags::new(hub, ttl)),
        ));
        (name, task)
    }

    fn temporary_db() -> (tempfile::TempDir, JsString) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("control.sqlite").to_string_lossy().as_ref().into();
        (dir, db)
    }

    #[tokio::test]
    async fn attestation_listener_checks_live_processes_and_untrusted_frames() {
        let (_dir, db) = temporary_db();
        seed_session(&db, "root");
        let pid = std::process::id();
        let identity = read_process_identity(pid).unwrap();
        let start = identity.start_time_ticks;
        let workers = Arc::new(move || vec![(identity.clone(), JsString::from("root"))]);
        let (name, task) = fixture_listener(&db, workers);
        let mut child = Command::new("sleep").arg("30").kill_on_drop(true).spawn().unwrap();
        let child_pid = child.id().unwrap();
        let child_start = read_process_identity(child_pid).unwrap().start_time_ticks;
        let known = json!({"status":"known","sessionId":"root","rootRef":"test-host/root","label":"Test label","state":"active","authsudoGeneration":0,"localNetwork":false,"warpAccess":false});
        assert_eq!(attest(&name, pid, start).await, known);
        assert_eq!(attest(&name, child_pid, child_start).await, known);
        assert_eq!(
            attest(&name, child_pid, child_start + 1).await,
            json!({"status":"unknown"})
        );
        let unrelated = read_process_identity(1).unwrap();
        assert_eq!(
            attest(&name, unrelated.pid, unrelated.start_time_ticks).await,
            json!({"status":"unknown"})
        );
        let mut silent_client = connect(&name);
        assert_eq!(call(&name, b"bad\n").await["status"], "error");
        assert_eq!(call(&name, &vec![b'x'; LIMIT + 1]).await["status"], "error");
        assert_eq!(attest(&name, pid, start).await, known);
        assert_eq!(
            call(&name, b"{\"rootRef\":\"other-host/root\"}\n").await,
            json!({"state":"deleted"})
        );
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(DEADLINE + Duration::from_secs(1), silent_client.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        archive_session(db.clone(), "/root.jsonl").unwrap();
        assert_eq!(attest(&name, child_pid, child_start).await["state"], "archived");
        assert_eq!(
            call(&name, b"{\"rootRef\":\"test-host/root\"}\n").await,
            json!({"state":"archived"})
        );
        remove_session_metadata(db.clone(), "/root.jsonl").unwrap();
        assert_eq!(
            call(&name, b"{\"rootRef\":\"test-host/root\"}\n").await,
            json!({"state":"deleted"})
        );
        child.kill().await.unwrap();
        child.wait().await.unwrap();
        task.abort();
    }

    #[tokio::test]
    async fn restored_root_and_child_attest_a_new_authsudo_generation_without_authd() {
        use crate::core::session_control_db::{
            relocate_and_archive_session, relocate_and_unarchive_session, unarchive_session,
        };
        let (_dir, db) = temporary_db();
        seed_session(&db, "root");
        seed_session(&db, "child");
        let pid = std::process::id();
        let identity = read_process_identity(pid).unwrap();
        let start = identity.start_time_ticks;
        let workers = Arc::new(move || vec![(identity.clone(), JsString::from("child"))]);
        let (name, task) = fixture_listener(&db, workers);
        let root = b"{\"rootRef\":\"test-host/root\"}\n";
        let active = |generation: u64| json!({"state":"active","authsudoGeneration":generation,"allowDeployments":false,"localNetwork":false,"warpAccess":false});
        assert_eq!(call(&name, root).await, active(0));
        archive_session(&db, "/child.jsonl").unwrap();
        unarchive_session(&db, "/child.jsonl").unwrap();
        assert_eq!(call(&name, root).await, active(0));
        relocate_and_archive_session(&db, "/root.jsonl", "/root.jsonl.zst").unwrap();
        assert_eq!(call(&name, root).await, json!({"state":"archived"}));
        relocate_and_unarchive_session(&db, "/root.jsonl.zst", "/root.jsonl").unwrap();
        assert_eq!(call(&name, root).await, active(1));
        assert_eq!(attest(&name, pid, start).await["authsudoGeneration"], 1);
        archive_session(&db, "/root.jsonl").unwrap();
        archive_session(&db, "/root.jsonl").unwrap();
        unarchive_session(&db, "/root.jsonl").unwrap();
        assert_eq!(call(&name, root).await, active(2));
        assert_eq!(attest(&name, pid, start).await["authsudoGeneration"], 2);
        register_server_session(&db, &"/child.jsonl".into(), Some("foreign/root"), false, None).unwrap();
        assert_eq!(call(&name, b"{\"rootRef\":\"foreign/root\"}\n").await, active(0));
        assert_eq!(attest(&name, pid, start).await["authsudoGeneration"], 0);
        archive_session(&db, "/child.jsonl").unwrap();
        unarchive_session(&db, "/child.jsonl").unwrap();
        assert_eq!(call(&name, b"{\"rootRef\":\"foreign/root\"}\n").await, active(1));
        assert_eq!(attest(&name, pid, start).await["authsudoGeneration"], 1);
        task.abort();
    }

    #[test]
    fn restoring_a_root_archived_before_upgrade_invalidates_generation_zero() {
        use crate::core::session_control_db::unarchive_session;
        let (_dir, db) = temporary_db();
        seed_session(&db, "root");
        with_control_db(&db, |conn| {
            conn.execute_batch(
                "DROP TRIGGER authsudo_archive_foreign_root; DROP TRIGGER authsudo_delete_foreign_root; DROP TRIGGER IF EXISTS authsudo_archive_root;
                                DROP TABLE IF EXISTS authsudo_root_generations;
                                UPDATE session_metadata SET archived_at='2026-12-01' WHERE id='root';",
            )?;
            Ok(())
        })
        .unwrap();
        unarchive_session(&db, "/root.jsonl").unwrap();
        let active = json!({"state":"active","authsudoGeneration":1,"allowDeployments":false,"localNetwork":false,"warpAccess":false});
        assert_eq!(resolve_root("test-host/root", &db, "test-host"), active);
        remove_session_metadata(&db, "/root.jsonl").unwrap();
        seed_session(&db, "root");
        assert_eq!(resolve_root("test-host/root", &db, "test-host"), active);
    }

    #[tokio::test]
    async fn root_reply_reports_allow_deployments_only_for_a_listed_session_with_the_choice_on() {
        use crate::core::session_control_db::{ReleasePermission, write_session_capability};
        if !crate::cli::server_capability::tests::run_with_project_mapping() {
            return;
        }
        let listed = std::env::var_os("PI_PROJECT_SESSIONS").unwrap();
        let (_dir, db) = temporary_db();
        seed_session(&db, "root");
        let (name, task) = fixture_listener(&db, Arc::new(Vec::new));
        let reply = |root: &str| {
            let request = format!("{}\n", json!({ "rootRef": root }));
            let name = name.clone();
            async move { call(&name, request.as_bytes()).await }
        };
        let choose = |permission: ReleasePermission, enabled| {
            permission
                .write(&db, &"/root.jsonl".into(), &"root".into(), "enpass-gui", enabled)
                .unwrap();
        };
        let network = SessionCapability::LocalNetwork;
        std::fs::write(&listed, "enpass-gui root\n").unwrap();
        write_session_capability(&db, network, "/root.jsonl", "root", true).unwrap();
        choose(ReleasePermission::Journal, true);
        let other_choices = reply("test-host/root").await;
        assert_eq!(other_choices["allowDeployments"], false, "{other_choices}");

        write_session_capability(&db, network, "/root.jsonl", "root", false).unwrap();
        choose(ReleasePermission::Deployments, true);
        let allowed = reply("test-host/root").await;
        assert_eq!(allowed["allowDeployments"], true, "{allowed}");
        assert_eq!(allowed["localNetwork"], false, "{allowed}");

        std::fs::write(&listed, "enpass-gui another-session\n").unwrap();
        let unlisted = reply("test-host/root").await;
        assert_eq!(unlisted["allowDeployments"], false, "{unlisted}");
        std::fs::write(&listed, "enpass-gui root\n").unwrap();
        archive_session(&db, "/root.jsonl").unwrap();
        let archived = reply("test-host/root").await;
        assert_eq!(archived, json!({"state":"archived"}));
        task.abort();
    }

    #[tokio::test]
    async fn attestation_reports_the_effective_local_network_and_warp_access_flags() {
        use crate::core::session_control_db::write_session_capability;
        for (flag, field, other) in [
            (SessionCapability::LocalNetwork, "localNetwork", "warpAccess"),
            (SessionCapability::WarpAccess, "warpAccess", "localNetwork"),
        ] {
            let (_dir, db) = temporary_db();
            let set = |path: &str, id: &str, on: bool| write_session_capability(&db, flag, path, id, on).unwrap();
            seed_session(&db, "root");
            seed_session(&db, "child");
            with_control_db(&db, |conn| {
                conn.execute(
                    "UPDATE session_metadata SET is_subagent = 1, parent_session_path = '/root.jsonl' WHERE id = 'child'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
            let pid = std::process::id();
            let identity = read_process_identity(pid).unwrap();
            let start = identity.start_time_ticks;
            let workers = Arc::new(move || vec![(identity.clone(), JsString::from("child"))]);
            let (name, task) = fixture_listener(&db, workers);
            assert_eq!(attest(&name, pid, start).await[field], false);
            set("/root.jsonl", "root", true);
            let reply = attest(&name, pid, start).await;
            assert_eq!(reply[field], true, "a sub-agent inherits its main session's {field}");
            assert_eq!(reply[other], false, "{field} does not turn on {other}");
            set("/child.jsonl", "child", true);
            set("/root.jsonl", "root", false);
            assert_eq!(
                attest(&name, pid, start).await[field],
                true,
                "the child's own {field} still applies"
            );
            // The rootRef form carries the root's own flag: the child's own row does not count.
            let root = || call(&name, b"{\"rootRef\":\"test-host/root\"}\n");
            let mut expected = json!({"state":"active","authsudoGeneration":0,"allowDeployments":false,"localNetwork":false,"warpAccess":false});
            assert_eq!(root().await, expected);
            set("/root.jsonl", "root", true);
            expected[field] = json!(true);
            assert_eq!(root().await, expected);
            // A foreign root reports false; a missing root omits the field.
            assert_eq!(
                call(&name, b"{\"rootRef\":\"other-host/root\"}\n").await,
                json!({"state":"deleted"})
            );
            archive_session(&db, "/child.jsonl").unwrap();
            let archived = attest(&name, pid, start).await;
            assert_eq!(archived["state"], "archived");
            assert!(archived.get(field).is_none(), "{archived}");
            task.abort();
        }
    }

    /// A remote tool session (root on `origin-host`) attests the origin root's local network flag,
    /// asked of the origin host once per TTL for the process and rootRef forms together; a change
    /// at the origin shows after the TTL. WARP access stays local.
    #[tokio::test]
    async fn remote_tool_session_attests_the_origin_roots_local_network_flag() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, Ordering};
        let (_dir, db) = temporary_db();
        seed_session(&db, "tool");
        register_server_session(&db, &"/tool.jsonl".into(), Some("origin-host/origin-root"), true, None).unwrap();
        let origin_on = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(Mutex::new(Vec::<Value>::new()));
        let hub = {
            let (origin_on, frames) = (Arc::clone(&origin_on), Arc::clone(&frames));
            HubRequest::new(move |frame| {
                let frame = JsValue::Object(frame).to_serde().unwrap();
                frames.lock().unwrap().push(frame);
                let enabled = origin_on.load(Ordering::SeqCst);
                Box::pin(async move {
                    JsValue::Object(JsObject::from([
                        ("type".into(), JsValue::String("response".into())),
                        ("success".into(), JsValue::Bool(true)),
                        ("data".into(), JsValue::object([("enabled", JsValue::Bool(enabled))])),
                    ]))
                })
            })
        };
        let pid = std::process::id();
        let identity = read_process_identity(pid).unwrap();
        let start = identity.start_time_ticks;
        let workers = Arc::new(move || vec![(identity.clone(), JsString::from("tool"))]);
        let ttl = Duration::from_millis(500);
        let (name, task) = fixture_listener_with_hub(&db, workers, hub, ttl);
        let root = || call(&name, b"{\"rootRef\":\"origin-host/origin-root\"}\n");
        for enabled in [false, true, false, true] {
            origin_on.store(enabled, Ordering::SeqCst);
            tokio::time::sleep(ttl + Duration::from_millis(15)).await;
            let process = attest(&name, pid, start).await;
            assert_eq!(process["rootRef"], "origin-host/origin-root");
            assert_eq!(
                process["localNetwork"], enabled,
                "process attestation, origin {enabled}"
            );
            assert_eq!(process["warpAccess"], false);
            let expected = json!({"state":"active","authsudoGeneration":0,"allowDeployments":false,"localNetwork":enabled,"warpAccess":false});
            assert_eq!(root().await, expected, "rootRef attestation, origin {enabled}");
            origin_on.store(!enabled, Ordering::SeqCst);
            assert_eq!(
                attest(&name, pid, start).await["localNetwork"],
                enabled,
                "a fresh answer is reused"
            );
        }
        let asked = json!({"type":"check_remote_computer_use","hostId":"origin-host","sessionId":"origin-root","grantorHostId":"test-host","capability":"local_network"});
        let sent = std::mem::take(&mut *frames.lock().unwrap());
        assert_eq!(sent.len(), 4, "one origin question per TTL");
        assert!(sent.iter().all(|frame| frame == &asked), "{sent:?}");
        // A local root and an unknown foreign root never ask the hub.
        seed_session(&db, "root");
        assert_eq!(
            call(&name, b"{\"rootRef\":\"test-host/root\"}\n").await["localNetwork"],
            false
        );
        assert_eq!(
            call(&name, b"{\"rootRef\":\"other-host/root\"}\n").await,
            json!({"state":"deleted"})
        );
        assert!(frames.lock().unwrap().is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn detached_runner_and_its_descendant_are_attested_without_a_live_worker() {
        let (_dir, db) = temporary_db();
        seed_session(&db, "root");
        let runner = read_process_identity(std::process::id()).unwrap();
        with_control_db(&db, |conn| {
            conn.execute("INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES ('/root.jsonl','pyrun-1',?, 'now')", [json!({"agentType":"background","detached":true,"createdAt":"now"}).to_string()])?;
            conn.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity,owner_session_id) VALUES ('/root.jsonl','pyrun-1',?,'root')", [serialize_process_identity(&runner)])?;
            Ok(())
        }).unwrap();
        let (name, task) = fixture_listener(&db, Arc::new(Vec::new));
        let mut child = Command::new("sleep").arg("30").kill_on_drop(true).spawn().unwrap();
        let child_id = read_process_identity(child.id().unwrap()).unwrap();
        assert_eq!(
            attest(&name, runner.pid, runner.start_time_ticks).await["sessionId"],
            "root"
        );
        assert_eq!(
            attest(&name, child_id.pid, child_id.start_time_ticks).await["sessionId"],
            "root"
        );
        with_control_db(&db, |conn| {
            conn.execute(
                "UPDATE multi_agent_runtime_owners SET process_identity=?",
                [serialize_process_identity(&ProcessIdentity {
                    start_time_ticks: runner.start_time_ticks + 1,
                    ..runner.clone()
                })],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            attest(&name, child_id.pid, child_id.start_time_ticks).await,
            json!({"status":"unknown"})
        );
        child.kill().await.unwrap();
        child.wait().await.unwrap();
        task.abort();
    }
}
