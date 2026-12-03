use super::{ProcessEnvironment, source_oracle::TsOracle};
use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{Client, RevisionCounters, ServerState, SharedClient};
use pi_coding_agent::cli::server_command_handlers::handle_command;
use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = "fixture-grantor";
const PARENT_HOST: &str = "fixture-grantee";
const PARENT_SESSION: &str = "fixture-grantee-session";
const WORKER_SESSION: &str = "dispatch-session";
const TOKEN: &str = "synthetic-worker-grant";
const NEIGHBOR_GRANTS: [(&str, &str, &str); 2] = [
    ("synthetic-other-host", "fixture-other-host", PARENT_SESSION),
    ("synthetic-other-session", PARENT_HOST, "fixture-other-session"),
];
const DENIED: &str = "remote_execution_refused";
const BARRIER_ENV: &str = "PI_SERVER_GRANT_FIXTURE_BARRIER";
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone)]
struct Receiver {
    state: Arc<ServerState>,
    client: SharedClient,
    responses: Arc<Mutex<Vec<JsValue>>>,
}

impl Receiver {
    fn new(allow_remote_execution: bool) -> Self {
        let responses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&responses);
        let client = Arc::new(Mutex::new(Client {
            send: Arc::new(move |response| sink.lock().unwrap().push(response)),
            attachments: Mutex::new(IndexMap::new()),
            subscriptions: Mutex::new(IndexSet::new()),
            hub_client: None,
            via_hub_link: true,
        }));
        let state = Arc::new(ServerState {
            workers: Arc::new(Mutex::new(IndexMap::new())),
            server_instance_id: "grant-fixture-server".into(),
            revisions: Arc::new(Mutex::new(RevisionCounters::default())),
            publish_updates: Arc::new(|| {}),
            hub: Mutex::new(None),
            default_worker_executable: std::env::current_exe().unwrap(),
            worker_executables: Default::default(),
            allow_remote_execution,
            hub_request: Mutex::new(None),
        });
        Self {
            state,
            client,
            responses,
        }
    }

    async fn exchange(&self, frame: &Value) -> JsValue {
        let request = parse_lossless(frame.to_string()).unwrap().into_object().unwrap();
        tokio::time::timeout(TIMEOUT, handle_command(request, Arc::clone(&self.client), &self.state))
            .await
            .expect("receiver answers the fixture frame");
        let mut responses = self.responses.lock().unwrap();
        assert_eq!(responses.len(), 1);
        responses.pop().unwrap()
    }

    fn runtime_id(&self) -> String {
        let workers = self.state.workers.lock().unwrap();
        workers[WORKER_SESSION]
            .lock()
            .unwrap()
            .runtime_instance_id
            .to_utf8_lossy()
    }
}

pub(super) async fn run() {
    let private = tempfile::tempdir().unwrap();
    let root = private.path();
    let agent = root.join("agent");
    let native_state = root.join("native-state");
    let source_state = root.join("source-state");
    for directory in [&agent, &native_state, &source_state] {
        fs::create_dir(directory).unwrap();
    }
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let _environment = [
        ("PI_SERVER_HOST_ID", HOST),
        (&agent_env, agent.to_str().unwrap()),
        (&state_env, native_state.to_str().unwrap()),
        ("PI_SERVER_WORKER_TEST_VALUE", "grant-fixture"),
        (BARRIER_ENV, root.to_str().unwrap()),
    ]
    .map(|(key, value)| ProcessEnvironment::set(key, value));
    let mut source = TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &[
            ("PI_SERVER_HOST_ID", HOST.into()),
            (&agent_env, agent.as_os_str().to_owned()),
            (&state_env, source_state.into_os_string()),
            (
                "PI_SERVER_GRANT_FIXTURE_EXECUTABLE",
                std::env::current_exe().unwrap().into_os_string(),
            ),
        ],
    );
    seed_issued_grants(&agent);
    let receiver = Receiver::new(false);
    prove_admission(&receiver, &mut source, root).await;
    prove_cached_rpc(&receiver, &mut source, root, &agent).await;
}

fn seed_issued_grants(agent: &Path) {
    let directory = agent.join("remote-grants-issued");
    fs::create_dir(&directory).unwrap();
    for (token, host_id, session_id) in [(TOKEN, PARENT_HOST, PARENT_SESSION)]
        .into_iter()
        .chain(NEIGHBOR_GRANTS)
    {
        let issued = directory.join(format!("{}.json", digest(token)));
        let record = json!({"hostId":host_id,"sessionId":session_id,"createdAt":"2026-12-02T00:00:00.000Z"});
        fs::write(issued, record.to_string()).unwrap();
    }
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token))
}

async fn prove_admission(receiver: &Receiver, source: &mut TsOracle, root: &Path) {
    let parent = json!({"hostId":PARENT_HOST,"sessionId":PARENT_SESSION,"agentId":"fixture-child"});
    let child = json!({"type":"start_session","id":"child","cwd":root,"parent":parent,"grant":TOKEN});
    let actual = receiver.exchange(&child).await;
    assert_wire(source, &child, true, false, None, &actual);
    assert_eq!(actual.get("success").and_then(JsValue::as_bool), Some(true));
    stop_mock(receiver).await;

    for (id, branch) in [
        ("tool", json!({"toolSession":true})),
        ("child", json!({"parent":parent})),
    ] {
        let mut request = branch;
        request["id"] = json!(id);
        request["type"] = json!("start_session");
        // Missing cwd ensures an incorrectly admitted request cannot start a process.
        for grant in [None, Some(json!("")), Some(json!(17)), Some(json!("unissued-fixture"))] {
            request.as_object_mut().unwrap().remove("grant");
            if let Some(grant) = grant {
                request["grant"] = grant;
            }
            let actual = receiver.exchange(&request).await;
            assert_wire(source, &request, true, false, None, &actual);
            assert_error(&actual, DENIED);
        }
    }

    let regular = json!({"id":"ordinary","type":"start_session"});
    let actual = receiver.exchange(&regular).await;
    assert_wire(source, &regular, true, false, None, &actual);
    assert_error(&actual, "invalid_request");
    let tool = json!({"id":"tool","type":"start_session","toolSession":true});
    let actual = Receiver::new(true).exchange(&tool).await;
    assert_wire(source, &tool, true, true, None, &actual);
    assert_error(&actual, "invalid_request");
    receiver.client.lock().unwrap().via_hub_link = false;
    let actual = receiver.exchange(&tool).await;
    assert_wire(source, &tool, false, false, None, &actual);
    assert_error(&actual, "invalid_request");
    receiver.client.lock().unwrap().via_hub_link = true;
}

async fn prove_cached_rpc(receiver: &Receiver, source: &mut TsOracle, root: &Path, agent: &Path) {
    let start = json!({"type":"start_session","id":"tool","cwd":root,"toolSession":true,"grant":TOKEN});
    let actual = receiver.exchange(&start).await;
    assert_wire(source, &start, true, false, None, &actual);
    assert_eq!(actual.get("success").and_then(JsValue::as_bool), Some(true));
    let attached = receiver
        .exchange(&json!({"type":"attach_session","id":"attach","sessionId":WORKER_SESSION,"mode":"control"}))
        .await;
    assert_eq!(attached.get("success").and_then(JsValue::as_bool), Some(true));
    let runtime = receiver.runtime_id();
    let hash = digest(TOKEN);
    let worker = json!({"sessionId":WORKER_SESSION,"runtimeInstanceId":runtime,"attachmentMode":"control",
        "cwd":root,"sessionPath":"/sessions/dispatch-session.jsonl","testEnv":"grant-fixture",
        "requestNumber":4,"rpcResponses":["call_tool","get_messages"],"remoteToolGrantHash":hash});

    let hold = rpc(
        &runtime,
        "inflight",
        json!({"type":"call_tool","toolName":"fixture-echo","params":{"holdMockReply":true}}),
    );
    let expected = source_replies(source, &hold, true, false, Some(worker.clone()));
    let inflight = tokio::spawn({
        let receiver = receiver.clone();
        async move { receiver.exchange(&hold).await }
    });
    wait_until_dispatched(root).await;
    RemoteGrantStore::new(agent)
        .revoke_remote_grants(&Grantee {
            host_id: PARENT_HOST.into(),
            session_id: PARENT_SESSION.into(),
        })
        .unwrap();
    assert_neighbor_grants_remain(receiver, source).await;

    let next_start = receiver.exchange(&start).await;
    assert_wire(source, &start, true, false, None, &next_start);
    assert_error(&next_start, DENIED);
    let next = rpc(&runtime, "next", json!({"type":"call_tool","toolName":"fixture-echo"}));
    let actual = receiver.exchange(&next).await;
    assert_wire(source, &next, true, false, Some(worker.clone()), &actual);
    assert_error(&actual, DENIED);
    assert!(
        !inflight.is_finished(),
        "revocation must not answer or cancel dispatched work"
    );
    fs::write(root.join("release"), []).unwrap();
    assert_eq!(stringify_lossless(&inflight.await.unwrap()), expected);

    let mut worker = worker;
    worker["requestNumber"] = json!(5);
    let read = rpc(&runtime, "read", json!({"type":"get_messages"}));
    let actual = receiver.exchange(&read).await;
    assert_wire(source, &read, true, false, Some(worker), &actual);
    assert_eq!(actual.get("success").and_then(JsValue::as_bool), Some(true));
    stop_mock(receiver).await;
}

async fn assert_neighbor_grants_remain(receiver: &Receiver, source: &mut TsOracle) {
    for (token, _, _) in NEIGHBOR_GRANTS {
        let request = json!({"id":"neighbor","type":"start_session","toolSession":true,"grant":token});
        let actual = receiver.exchange(&request).await;
        assert_wire(source, &request, true, false, None, &actual);
        // Each bearer grant still passes the gate and reaches cwd validation.
        assert_error(&actual, "invalid_request");
    }
}

fn rpc(runtime: &str, id: &str, command: Value) -> Value {
    json!({"type":"session_rpc","id":id,"sessionId":WORKER_SESSION,"runtimeInstanceId":runtime,"command":command})
}

async fn stop_mock(receiver: &Receiver) {
    let runtime = receiver.runtime_id();
    let stop = json!({"type":"stop_session","id":"stop","sessionId":WORKER_SESSION,"runtimeInstanceId":runtime});
    let response = receiver.exchange(&stop).await;
    // The worker fixture does not write a transcript. It stops but has no directory summary.
    assert_error(&response, "not_found");
}

fn assert_error(response: &JsValue, code: &str) {
    assert_eq!(
        response.get("error").and_then(|error| error.get("code")),
        Some(&JsValue::String(code.into()))
    );
}

fn assert_wire(
    source: &mut TsOracle,
    frame: &Value,
    via_hub_link: bool,
    allow: bool,
    worker: Option<Value>,
    actual: &JsValue,
) {
    assert_eq!(
        stringify_lossless(actual),
        source_replies(source, frame, via_hub_link, allow, worker)
    );
}

fn source_replies(
    source: &mut TsOracle,
    frame: &Value,
    via_hub_link: bool,
    allow: bool,
    worker: Option<Value>,
) -> String {
    let request = json!({"id":1,"frame":frame,"hub":{"hostId":HOST,"viaHubLink":via_hub_link,"allowRemoteExecution":allow},"worker":worker});
    let reply = source.request(&parse_lossless(request.to_string()).unwrap());
    let responses = reply["result"]["responses"].as_array().unwrap();
    assert_eq!(responses.len(), 1);
    stringify_lossless(&responses[0])
}

async fn wait_until_dispatched(root: &Path) {
    let marker = root.join("dispatched");
    tokio::time::timeout(TIMEOUT, async {
        while !marker.is_file() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("worker received the inert mock call");
}

pub(super) fn wait_before_mock_reply(request: &JsValue) {
    if request["params"]["holdMockReply"].as_bool() != Some(true) {
        return;
    }
    let barrier = PathBuf::from(std::env::var_os(BARRIER_ENV).expect("private mock barrier directory"));
    fs::write(barrier.join("dispatched"), []).unwrap();
    let release = barrier.join("release");
    let deadline = Instant::now() + TIMEOUT;
    while !release.is_file() {
        assert!(Instant::now() < deadline, "the mock call was not released");
        std::thread::sleep(Duration::from_millis(5));
    }
}
