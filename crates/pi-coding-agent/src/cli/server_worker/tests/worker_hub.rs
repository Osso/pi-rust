//! Managed worker hub relay: frames over the RPC pipe reach a fake spoke through the hub.
//! The daemon reader owns the worker stdout pipe; a driver thread answers hub snapshots.

use super::*;
use crate::cli::server_command::ServerState;
use crate::cli::server_daemon::test_mailbox_state;
use crate::cli::server_hub::{HubLinkToken, ServerHub};
use crate::cli::server_remote_grants::RemoteGrantStore;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

const CHILD: &str = "PI_TEST_HUB_WORKER";
const SPOKE: &str = "spoke-test";
const WORKER_SESSION: &str = "hub-worker-session";

/// Runs inside the fake worker process: echoes daemon stdin lines into a log file
/// and answers commands. The test reads the log to observe `worker_event` frames.
#[test]
fn hub_pipe_fixture() {
    let Ok(log) = std::env::var("PI_TEST_HUB_LOG") else {
        return;
    };
    let mut lines = std::io::stdin().lock().lines();
    while let Some(line) = lines.next() {
        let line = line.unwrap();
        let command = parse_lossless(&line).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        writeln!(file, "{line}").unwrap();
        let data = match command["type"].as_string().unwrap().to_utf8_lossy().as_ref() {
            "probe" => {
                let request = stringify_lossless(&command["request"]);
                writeln!(std::io::stdout(), "\n{request}").unwrap();
                std::io::stdout().flush().unwrap();
                match lines.next() {
                    Some(Ok(next)) => {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log)
                            .unwrap();
                        writeln!(file, "{next}").unwrap();
                        parse_lossless(&next).unwrap()
                    }
                    _ => JsValue::Null,
                }
            }
            _ => JsValue::Null,
        };
        let response = js_json!({"type":"response","id":command["id"],"success":true,"data":data});
        writeln!(std::io::stdout(), "\n{}", stringify_lossless(&response)).unwrap();
        std::io::stdout().flush().unwrap();
    }
}

fn launch(state: &ServerState, root: &Path, id: &str) -> SharedWorker {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "cli::server_worker::tests::worker_hub::hub_pipe_fixture",
            "--nocapture",
        ])
        .env(CHILD, id)
        .env("PI_TEST_HUB_LOG", root.join("hub-log.txt"))
        .env(crate::config::env_state_dir(), root.join("one"));
    let cwd = "/home/osso/one";
    let worker = spawn_worker_command(&mut command, cwd.into(), None, Some(state)).unwrap();
    {
        let mut row = worker.lock().unwrap();
        row.session_id = id.into();
        row.session_path = Some(format!("{cwd}/{id}.jsonl").into());
        row.pid = Some(std::process::id());
        row.process_identity = crate::core::runtime_process::read_process_identity(std::process::id()).ok();
    }
    state.workers.lock().unwrap().insert(id.into(), worker.clone());
    worker
}

/// Sends one worker_request through the fake pipe. While the fixture waits for the
/// daemon reply, the hub `worker_event` arrives on stdin and becomes the echoed data.
async fn probe(source: &SharedWorker, method: &str, payload: JsValue) -> JsValue {
    let mut command = rpc_frame("probe");
    let frame = js_json!({"type":"worker_request","id":"probe-id","method":method,"payload":payload});
    command.insert("request".into(), frame);
    let reply = rpc_command(source, command).await.unwrap();
    reply["data"].clone()
}

fn hub_payload(channel: &str, frame: JsValue) -> JsValue {
    js_json!({"channel": channel, "frame": frame})
}

struct FakeSpoke {
    received: Arc<Mutex<Vec<JsValue>>>,
    token: HubLinkToken,
}

fn install_fake_spoke(state: &Arc<ServerState>) -> FakeSpoke {
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let mut hub = ServerHub::new("local".into());
    let token = hub
        .register(
            &SPOKE.into(),
            "spoke-instance".into(),
            Arc::new(move |frame| {
                sink.lock().unwrap().push(frame);
            }),
            None,
        )
        .expect("spoke registers");
    *state.hub.lock().unwrap() = Some(hub);
    FakeSpoke { received, token }
}

fn spoke_frames(spoke: &FakeSpoke) -> Vec<JsValue> {
    spoke.received.lock().unwrap().clone()
}

fn spoke_frames_of(spoke: &FakeSpoke, kind: &str) -> Vec<JsValue> {
    spoke_frames(spoke)
        .into_iter()
        .filter(|f| f["type"] == js_json!(kind))
        .collect()
}

fn spoke_reply(state: &Arc<ServerState>, spoke: &FakeSpoke, frame: &JsValue, data: JsValue, success: bool) {
    let mut reply = frame.clone();
    reply["command"] = frame["type"].clone();
    reply["type"] = js_json!("response");
    reply["success"] = js_json!(success);
    reply["data"] = data;
    let mut guard = state.hub.lock().unwrap();
    guard.as_mut().unwrap().accept(&spoke.token, &reply);
}

/// Answers the two hub snapshots a fresh spoke registration requests, with empty data.
fn answer_snapshots(state: &Arc<ServerState>, spoke: &FakeSpoke) {
    for frame in spoke_frames_of(spoke, "list_sessions") {
        spoke_reply(state, spoke, &frame, js_json!({"sessions":[]}), true);
    }
    for frame in spoke_frames_of(spoke, "list_questions") {
        spoke_reply(state, spoke, &frame, js_json!({"questions":[]}), true);
    }
}

async fn wait_for_spoke_frame(spoke: &FakeSpoke, kind: &str, count: usize) -> JsValue {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frames = spoke_frames_of(spoke, kind);
        if frames.len() >= count {
            return frames[count - 1].clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {kind} x{count}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn local_host() -> String {
    encode_node_utf8(&crate::core::remote_host::server_host_id())
}

fn start_frame() -> JsValue {
    js_json!({
        "type":"start_session","id":"hub-1","hostId":SPOKE,"cwd":"/work","toolSession":true,
        "caller":{"hostId":"forged-host","sessionId":"forged-caller","agentId":"main"},
        "grant":"worker-forged-grant",
        "toolOwner":{"hostId":"forged-host","process":{"pid":1,"startTimeTicks":1}}
    })
}

fn child_start_frame(id: &str) -> JsValue {
    // The real remote-child shape: a parent ref, no caller and no toolSession.
    js_json!({
        "type":"start_session","id":id,"hostId":SPOKE,"cwd":"/work","name":"child",
        "parent":{"hostId":local_host(),"sessionId":WORKER_SESSION,"agentId":"child-agent"},
        "rootRef":"remote-root/remote-root-session",
        "grant":"worker-forged-grant",
        "toolOwner":{"hostId":"forged-host","process":{"pid":1,"startTimeTicks":1}}
    })
}

fn seed_held_grant(agent_dir: &Path, session: &str, host: &str, token: &str) {
    RemoteGrantStore::new(agent_dir)
        .store_held_remote_grant(session, &host.into(), &token.into())
        .unwrap();
}

struct AgentDirGuard(Option<String>);

impl AgentDirGuard {
    fn set(dir: &Path) -> Self {
        let previous = pi_js_compat::process_env::get("PI_CODING_AGENT_DIR");
        pi_js_compat::process_env::set("PI_CODING_AGENT_DIR", dir.display().to_string().as_str());
        Self(previous)
    }
}

impl Drop for AgentDirGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => pi_js_compat::process_env::set("PI_CODING_AGENT_DIR", value.as_str()),
            None => pi_js_compat::process_env::remove("PI_CODING_AGENT_DIR"),
        }
    }
}

#[tokio::test]
async fn worker_hub_relay_injects_identity_grant_and_owner_and_refuses_unsafe_frames() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let spoke = install_fake_spoke(&state);
    answer_snapshots(&state, &spoke);

    // The daemon resolves the held-grant store through the agent dir env.
    let _guard = AgentDirGuard::set(&agent_dir);
    run_hub_scenario(&state, &spoke, root.path(), &agent_dir).await;
}

async fn run_hub_scenario(state: &Arc<ServerState>, spoke: &FakeSpoke, root: &Path, agent_dir: &Path) {
    let worker = launch(state, root, WORKER_SESSION);

    let opened = probe(&worker, "hub_open", js_json!({})).await;
    assert_eq!(opened["type"], js_json!("worker_response"));
    assert_eq!(opened["success"], js_json!(true), "{}", stringify_lossless(&opened));
    let channel = opened["data"]["channel"].as_string().unwrap().clone();

    let relay = WorkerRelay {
        worker: &worker,
        channel: channel.to_utf8_lossy().to_owned(),
        state,
        spoke,
        root,
    };
    relay.refuse_ungranted_tool().await;
    seed_held_grant(agent_dir, WORKER_SESSION, SPOKE, "held-token-for-worker");
    relay.start_tool().await;
    relay.attach_tool().await;
    relay.call_tool().await;
    relay.start_child().await;
    relay.grant_child_host_access().await;
    relay.attach_child().await;
    relay.prompt_and_read_reply().await;
    assert_refusals(&worker, &channel).await;
    assert_child_refusals(&worker, &channel).await;

    let closed = probe(&worker, "hub_close", js_json!({"channel": channel})).await;
    assert_eq!(closed["success"], js_json!(true), "{}", stringify_lossless(&closed));

    // A reattached worker channel reuses the same child: the target host, not the origin
    // channel's started-session set, authorizes the worker's caller.
    let reopened = probe(&worker, "hub_open", js_json!({})).await;
    let reopened_channel = reopened["data"]["channel"]
        .as_string()
        .unwrap()
        .to_utf8_lossy()
        .to_owned();
    probe(
        &worker,
        "hub_frame",
        hub_payload(
            &reopened_channel,
            js_json!({"type":"attach_session","id":"child-reattach","hostId":SPOKE,"sessionId":"child","mode":"control"}),
        ),
    )
    .await;
    let reattach = wait_for_spoke_frame(spoke, "attach_session", 3).await;
    assert_eq!(reattach["sessionId"], js_json!("child"));
    let closed = probe(&worker, "hub_close", js_json!({"channel": reopened_channel})).await;
    assert_eq!(closed["success"], js_json!(true), "{}", stringify_lossless(&closed));
    stop_worker(worker).await
}

struct WorkerRelay<'a> {
    worker: &'a SharedWorker,
    channel: String,
    state: &'a Arc<ServerState>,
    spoke: &'a FakeSpoke,
    root: &'a Path,
}

impl WorkerRelay<'_> {
    async fn refuse_ungranted_tool(&self) {
        // No held grant: the spoke sees injected identity/owner but no grant, and refuses.
        probe(self.worker, "hub_frame", hub_payload(&self.channel, start_frame())).await;
        let first_start = wait_for_spoke_frame(self.spoke, "start_session", 1).await;
        assert!(
            first_start.get("grant").is_none_or(|v| v.is_null()),
            "{}",
            stringify_lossless(&first_start)
        );
        assert_eq!(first_start["caller"]["hostId"], js_json!(local_host()));
        assert_eq!(first_start["caller"]["sessionId"], js_json!(WORKER_SESSION));
        assert_eq!(first_start["caller"]["agentId"], js_json!("main"));
        assert_eq!(first_start["toolOwner"]["hostId"], js_json!(local_host()));
        assert_eq!(first_start["toolOwner"]["process"]["pid"], js_json!(std::process::id()));
        spoke_reply(
            self.state,
            self.spoke,
            &first_start,
            js_json!({"error":{"code":"remote_execution_refused","message":"refused"}}),
            false,
        );
        let refused_event = hub_log_event(self.root, "start_session").await;
        assert_eq!(
            refused_event["frame"]["success"],
            js_json!(false),
            "{}",
            stringify_lossless(&refused_event)
        );
    }

    async fn start_tool(&self) {
        probe(self.worker, "hub_frame", hub_payload(&self.channel, start_frame())).await;
        let second_start = wait_for_spoke_frame(self.spoke, "start_session", 2).await;
        assert_eq!(second_start["grant"], js_json!("held-token-for-worker"));
        assert_eq!(second_start["caller"]["sessionId"], js_json!(WORKER_SESSION));
        spoke_reply(
            self.state,
            self.spoke,
            &second_start,
            js_json!({"session":{"sessionId":"remote-1","runtimeInstanceId":"rt-1"}}),
            true,
        );
        let started_event = hub_log_event_nth(self.root, "start_session", 1).await;
        assert_eq!(started_event["frame"]["success"], js_json!(true));
    }

    async fn attach_tool(&self) {
        let attach =
            js_json!({"type":"attach_session","id":"hub-2","hostId":SPOKE,"sessionId":"remote-1","mode":"control"});
        probe(self.worker, "hub_frame", hub_payload(&self.channel, attach)).await;
        let attach_frame = wait_for_spoke_frame(self.spoke, "attach_session", 1).await;
        spoke_reply(
            self.state,
            self.spoke,
            &attach_frame,
            js_json!({"runtimeInstanceId":"rt-1"}),
            true,
        );
    }

    async fn call_tool(&self) {
        let rpc = js_json!({"type":"session_rpc","id":"hub-3","hostId":SPOKE,"sessionId":"remote-1","runtimeInstanceId":"rt-1",
        "command":{"type":"call_tool","toolName":"pyrun_eval","params":{}}});
        probe(self.worker, "hub_frame", hub_payload(&self.channel, rpc)).await;
        let rpc_frame = wait_for_spoke_frame(self.spoke, "session_rpc", 1).await;
        assert_eq!(rpc_frame["command"]["type"], js_json!("call_tool"));
        spoke_reply(
            self.state,
            self.spoke,
            &rpc_frame,
            js_json!({"response":{"success":true,"data":{"result":"ok"}}}),
            true,
        );
    }

    async fn send(&self, frame: JsValue) {
        let reply = probe(self.worker, "hub_frame", hub_payload(&self.channel, frame)).await;
        assert_ne!(
            reply.get("success"),
            Some(&js_json!(false)),
            "{}",
            stringify_lossless(&reply)
        );
    }

    async fn start_child(&self) {
        let request = child_start_frame("child-start");
        self.send(request.clone()).await;
        let start = wait_for_spoke_frame(self.spoke, "start_session", 3).await;
        assert_eq!(start["parent"], request["parent"]);
        assert!(start.get("caller").is_none());
        assert!(start.get("toolSession").is_none());
        assert_eq!(start["grant"], js_json!("held-token-for-worker"));
        assert_eq!(start["toolOwner"]["hostId"], js_json!(local_host()));
        assert_eq!(start["toolOwner"]["process"]["pid"], js_json!(std::process::id()));
        let data = js_json!({"session":{"sessionId":"child","runtimeInstanceId":"rt"}});
        spoke_reply(self.state, self.spoke, &start, data, true);
        let event = hub_log_event_nth(self.root, "start_session", 2).await;
        assert_eq!(event["frame"]["data"]["session"]["sessionId"], js_json!("child"));
    }

    async fn grant_child_host_access(&self) {
        self.send(js_json!({"type":"store_remote_grant","id":"child-grant","hostId":SPOKE,
            "sessionId":"child","grantorHostId":"forged-host","token":"child-token"}))
            .await;
        let grant = wait_for_spoke_frame(self.spoke, "store_remote_grant", 1).await;
        assert_eq!(grant["sessionId"], js_json!("child"));
        assert_eq!(grant["grantorHostId"], js_json!(local_host()));
        assert_eq!(grant["token"], js_json!("child-token"));
        spoke_reply(self.state, self.spoke, &grant, js_json!({}), true);
        let event = hub_log_event(self.root, "store_remote_grant").await;
        assert_eq!(event["frame"]["success"], js_json!(true));
    }

    async fn attach_child(&self) {
        self.send(
            js_json!({"type":"attach_session","id":"child-attach","hostId":SPOKE,"sessionId":"child","mode":"control"}),
        )
        .await;
        let attach = wait_for_spoke_frame(self.spoke, "attach_session", 2).await;
        spoke_reply(
            self.state,
            self.spoke,
            &attach,
            js_json!({"runtimeInstanceId":"rt"}),
            true,
        );
        self.send(js_json!({"type":"list_machines","id":"machines"})).await;
        let event = hub_log_event(self.root, "list_machines").await;
        let machines = event["frame"]["data"]["machines"].as_array().unwrap();
        assert!(machines.iter().any(|machine| machine["hostId"] == js_json!(SPOKE)));
    }

    async fn rpc(&self, command: JsValue, n: usize, data: JsValue) -> JsValue {
        self.send(js_json!({"type":"session_rpc","id":command["type"],"hostId":SPOKE,
            "sessionId":"child","runtimeInstanceId":"rt","command":command}))
            .await;
        let frame = wait_for_spoke_frame(self.spoke, "session_rpc", n).await;
        assert_eq!(frame["command"], command);
        let response = js_json!({"response":{"success":true,"data":data}});
        spoke_reply(self.state, self.spoke, &frame, response, true);
        frame
    }

    async fn prompt_and_read_reply(&self) {
        let prompt = self
            .rpc(js_json!({"type":"prompt","message":"do the work"}), 2, js_json!({}))
            .await;
        let event = js_json!({"type":"session_event","client":prompt["client"],"sessionId":"child",
            "runtimeInstanceId":"rt","sequence":7,"event":{"type":"agent_settled"}});
        self.state
            .hub
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .accept(&self.spoke.token, &event);
        let settled = hub_log_frame(self.root, "type", "session_event", 0).await;
        assert_eq!(settled["frame"]["event"]["type"], js_json!("agent_settled"));
        let data = js_json!({"messages":[{"role":"assistant","content":[{"type":"text","text":"done"}]}]});
        self.rpc(js_json!({"type":"get_messages"}), 3, data.clone()).await;
        let reply = hub_log_event_nth(self.root, "session_rpc", 2).await;
        assert_eq!(reply["frame"]["data"]["response"]["data"], data);
    }
}

async fn refusal_probe(worker: &SharedWorker, payload: JsValue) -> JsValue {
    // A refused hub_frame answers `success:false` immediately; a queued worker_event may
    // arrive first (echoed during the probe wait), so keep probing until the response lands.
    let mut last = JsValue::Null;
    for _ in 0..20 {
        last = probe(worker, "hub_frame", payload.clone()).await;
        if last["type"] == js_json!("worker_response") {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    last
}

async fn assert_refusals(worker: &SharedWorker, channel: &JsString) {
    let local = js_json!({"type":"start_session","id":"r1","hostId":local_host(),"cwd":"/work","toolSession":true});
    let reply = refusal_probe(worker, hub_payload(channel.to_utf8_lossy().to_owned().as_str(), local)).await;
    assert_eq!(reply["success"], js_json!(false), "{}", stringify_lossless(&reply));
    assert!(
        stringify_lossless(&reply).contains("cannot target this host"),
        "{}",
        stringify_lossless(&reply)
    );

    let delete = js_json!({"type":"delete_session","id":"r2","hostId":SPOKE,"sessionId":"remote-1"});
    let reply = refusal_probe(worker, hub_payload(channel.to_utf8_lossy().to_owned().as_str(), delete)).await;
    assert_eq!(reply["success"], js_json!(false), "{}", stringify_lossless(&reply));

    // A session attach without hostId would dispatch locally; it is refused.
    let local_attach = js_json!({"type":"attach_session","id":"r3b","sessionId":"remote-1","mode":"control"});
    let reply = refusal_probe(
        worker,
        hub_payload(channel.to_utf8_lossy().to_owned().as_str(), local_attach),
    )
    .await;
    assert!(
        stringify_lossless(&reply).contains("require hostId"),
        "{}",
        stringify_lossless(&reply)
    );

    let stray = js_json!({"type":"hello","id":"r5","version":1});
    // Unknown channels need a fresh probe loop too (the previous reply may be an echo).
    let reply = refusal_probe(worker, hub_payload("no-such-channel", stray)).await;
    assert_eq!(reply["success"], js_json!(false), "{}", stringify_lossless(&reply));
}

async fn assert_child_refusals(worker: &SharedWorker, channel: &JsString) {
    let channel_text = channel.to_utf8_lossy().to_owned();
    for (field, value) in [
        ("hostId", "forged-host"),
        ("sessionId", "forged-session"),
        ("agentId", "bad/id"),
    ] {
        let mut start = child_start_frame("bad-parent");
        start["parent"][field] = js_json!(value);
        let reply = refusal_probe(worker, hub_payload(&channel_text, start)).await;
        assert_eq!(reply["success"], js_json!(false), "{field}");
    }
    for (field, value) in [
        ("caller", start_frame()["caller"].clone()),
        ("toolSession", js_json!(true)),
        ("resumeSessionId", js_json!("other")),
    ] {
        let mut start = child_start_frame("bad-child");
        start[field] = value;
        let reply = refusal_probe(worker, hub_payload(&channel_text, start)).await;
        assert_eq!(reply["success"], js_json!(false), "{field}");
    }
    let plain = js_json!({"type":"start_session","id":"r-plain","hostId":SPOKE,"cwd":"/work"});
    let reply = refusal_probe(worker, hub_payload(&channel_text, plain)).await;
    assert_eq!(reply["success"], js_json!(false));
}

/// Finds a `worker_event` frame in the fake worker's stdin log for one hub command.
async fn hub_log_event(root: &Path, command: &str) -> JsValue {
    hub_log_event_nth(root, command, 0).await
}

async fn hub_log_event_nth(root: &Path, command: &str, nth: usize) -> JsValue {
    hub_log_frame(root, "command", command, nth).await
}

async fn hub_log_frame(root: &Path, key: &str, command: &str, nth: usize) -> JsValue {
    let log = root.join("hub-log.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(&log) {
            let matches: Vec<JsValue> = text
                .lines()
                .filter_map(|line| parse_lossless(line).ok())
                .filter(|frame| frame["type"] == js_json!("worker_event") && frame["frame"][key] == js_json!(command))
                .collect();
            if let Some(frame) = matches.get(nth) {
                return frame.clone();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for worker_event {command}; log={}",
            std::fs::read_to_string(&log).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// On the hub, an ordinary (non-project) worker relays like a managed one; a remote tool session cannot.
#[tokio::test]
async fn ordinary_workers_relay_through_the_hub_and_tool_sessions_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let spoke = install_fake_spoke(&state);
    answer_snapshots(&state, &spoke);
    let worker = launch(&state, root.path(), WORKER_SESSION);
    worker.lock().unwrap().project_worker = false;

    let opened = probe(&worker, "hub_open", js_json!({})).await;
    assert_eq!(opened["success"], js_json!(true), "{}", stringify_lossless(&opened));
    let channel = opened["data"]["channel"]
        .as_string()
        .unwrap()
        .to_utf8_lossy()
        .to_owned();
    probe(&worker, "hub_frame", hub_payload(&channel, start_frame())).await;
    let start = wait_for_spoke_frame(&spoke, "start_session", 1).await;
    assert_eq!(start["caller"]["sessionId"], js_json!(WORKER_SESSION));
    assert_eq!(start["toolOwner"]["process"]["pid"], js_json!(std::process::id()));

    worker.lock().unwrap().tool_session = true;
    let refused = probe(&worker, "hub_open", js_json!({})).await;
    assert_eq!(refused["success"], js_json!(false), "{}", stringify_lossless(&refused));
    assert!(stringify_lossless(&refused).contains("Remote tool sessions cannot reach other hosts"));
    stop_worker(worker).await
}

async fn stop_worker(worker: SharedWorker) {
    worker.lock().unwrap().stdin.take();
    let child = worker.lock().unwrap().child.clone().unwrap();
    assert!(child.wait_exit().await.unwrap().success());
}
