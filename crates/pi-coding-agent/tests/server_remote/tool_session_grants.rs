//! Exercise the native remote tool sender against an inert JSONL peer.

use std::sync::{Arc, Mutex};

use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
use pi_coding_agent::core::extensions::{ExtensionContext, ExtensionRunner, create_extension_runtime};
use pi_coding_agent::core::remote_host::{run_remote_tool, server_host_id, stop_remote_tool_sessions};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent_base::server_wire::socket_path;
use pi_js_compat::js_json::{JsObject, JsValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use super::TIMEOUT;

const HOST: &str = "inert-target";
const CWD: &str = "/inert/work";
const TOOL: &str = "inert_fixture";
/// Both tests serve the one `server.sock` of this process; `cargo test` runs them on parallel threads.
static SERVER_SOCKET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[path = "../support/extensions.rs"]
mod support;

fn caller() -> (ExtensionContext, String) {
    make_caller(false)
}

fn make_caller(child: bool) -> (ExtensionContext, String) {
    let manager = SessionManager::in_memory(Some(&CWD.into()), None).unwrap();
    let id = manager.get_session_id().to_utf8().unwrap();
    let settings = pi_js_compat::js_json!({"server":{"hub":server_host_id(), "hubCommand":[]}});
    let settings = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(JsObject::new());
    let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap();
    let mut runner = ExtensionRunner::new(
        vec![],
        create_extension_runtime(),
        CWD,
        Arc::new(Mutex::new(manager)),
        Arc::new(models),
        Some(Arc::new(Mutex::new(settings))),
    );
    if child {
        let mut actions = support::context_actions();
        actions.get_multi_agent_agent_id = Some(Arc::new(|| Some("agent_7".into())));
        actions.get_multi_agent_parent_session_id = Some(Arc::new(|| Some("origin-main".into())));
        runner.bind_core(support::actions(), actions, None).unwrap();
    }
    (runner.create_context(), id)
}

fn tool_result(text: &Value) -> Value {
    json!({"content":[{"type":"text","text":text}]})
}

fn reply(frame: &Value) -> Value {
    let command = frame["type"].as_str().unwrap();
    let data = match command {
        "hello" | "stop_session" => json!({}),
        "start_session" => json!({"session":{"sessionId":"inert-worker","runtimeInstanceId":"inert-start"}}),
        "attach_session" => json!({"runtimeInstanceId":"inert-attached"}),
        "session_rpc" => {
            assert_eq!(frame["command"]["type"], "call_tool");
            assert_eq!(frame["command"]["toolName"], TOOL);
            json!({"response":{"success":true,"data":{"result":tool_result(&frame["command"]["params"]["text"])}}})
        }
        _ => panic!("unexpected inert peer command: {command}"),
    };
    json!({"type":"response","id":frame["id"],"command":command,"success":true,"data":data})
}

async fn serve_connection(socket: UnixStream) -> Vec<Value> {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut frames = Vec::new();
    while let Some(line) = lines.next_line().await.unwrap() {
        let frame: Value = serde_json::from_str(&line).unwrap();
        write
            .write_all(format!("{}\n", reply(&frame)).as_bytes())
            .await
            .unwrap();
        frames.push(frame);
    }
    frames
}

async fn call_inert_tool(caller: &ExtensionContext, text: &str) {
    let host = JsValue::String(HOST.into());
    let call = run_remote_tool(caller, Some(&host), CWD.into(), TOOL, json!({"text":text}).into(), None);
    let result = tokio::time::timeout(TIMEOUT, call).await.unwrap().unwrap();
    assert_eq!(serde_json::to_value(result).unwrap(), tool_result(&json!(text)));
}

fn assert_connection(frames: &[Value], caller_id: &str, grant: Option<&str>, texts: &[&str]) {
    let types: Vec<_> = frames.iter().map(|frame| frame["type"].as_str().unwrap()).collect();
    let mut expected = vec!["hello", "start_session", "attach_session"];
    expected.extend(std::iter::repeat_n("session_rpc", texts.len()));
    expected.push("stop_session");
    assert_eq!(types, expected);
    assert_eq!(frames[1]["hostId"], HOST);
    assert_eq!(frames[1]["cwd"], CWD);
    assert_eq!(frames[1]["toolSession"], true);
    // The remote tool worker attests as the caller's root session (session-grants spec).
    let root = format!("{}/{caller_id}", server_host_id().to_utf8_lossy());
    assert_eq!(frames[1]["rootRef"], root.as_str());
    // The caller's address receives the notice of a remote job that moved to the background.
    let caller = json!({"hostId":server_host_id().to_utf8_lossy(),"sessionId":caller_id,"agentId":"main"});
    assert_eq!(frames[1]["caller"], caller);
    assert_eq!(frames[1].get("grant"), grant.map(|text| json!(text)).as_ref());
    for (frame, text) in frames[3..3 + texts.len()].iter().zip(texts) {
        assert_eq!(frame["command"]["params"], json!({"text":text}));
        assert!(frame.get("grant").is_none());
    }
    assert!(
        frames[0].get("grant").is_none()
            && frames[2].get("grant").is_none()
            && frames.last().unwrap().get("grant").is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_gap_remote_tool_sender_grant_only_on_fresh_start() {
    let _socket = SERVER_SOCKET.lock().await;
    let dir = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap());
    let socket = socket_path().unwrap();
    assert_eq!(socket, dir.parent().unwrap().join("run/pi/server.sock"));
    assert_ne!(server_host_id(), HOST);
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let peer = tokio::spawn(async move {
        let first = serve_connection(listener.accept().await.unwrap().0).await;
        let second = serve_connection(listener.accept().await.unwrap().0).await;
        (first, second)
    });
    let (caller, id) = caller();
    let store = RemoteGrantStore::new(&dir);
    store
        .store_held_remote_grant(&id, &HOST.into(), &"synthetic-held".into())
        .unwrap();
    call_inert_tool(&caller, "fresh").await;
    let held_path = dir.join("remote-grants").join(format!("{id}.json"));
    std::fs::write(&held_path, "not JSON").unwrap();
    call_inert_tool(&caller, "cached").await;
    tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
        .await
        .unwrap();
    std::fs::remove_file(&held_path).unwrap();
    call_inert_tool(&caller, "no held grant").await;
    tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
        .await
        .unwrap();
    let (fresh, reopened) = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    assert_connection(&fresh, &id, Some("synthetic-held"), &["fresh", "cached"]);
    assert_connection(&reopened, &id, None, &["no held grant"]);
    std::fs::remove_file(socket).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_child_identifies_the_running_grantee_on_remote_tool_start() {
    let _socket = SERVER_SOCKET.lock().await;
    let socket = socket_path().unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let peer = tokio::spawn(async move { serve_connection(listener.accept().await.unwrap().0).await });
    let (child, id) = make_caller(true);
    let dir = std::env::var_os("PI_CODING_AGENT_DIR").unwrap();
    let store = RemoteGrantStore::new(&dir);
    store
        .store_held_remote_grant("origin-main", &HOST.into(), &"child-test".into())
        .unwrap();
    store.copy_held_remote_grants("origin-main", &id).unwrap();
    call_inert_tool(&child, "child").await;
    stop_remote_tool_sessions().await;
    let frames = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    std::fs::remove_file(socket).unwrap();
    assert_eq!(frames[1]["caller"]["agentId"], "agent_7");
    assert_eq!(frames[1]["caller"]["sessionId"], "origin-main");
    assert_eq!(frames[1]["grant"], "child-test");
}

/// A host that restarted keeps answering the hub but has lost the cached tool worker.
fn reply_after_worker_loss(frame: &Value) -> Value {
    let command = frame["type"].as_str().unwrap();
    let code = match command {
        "session_rpc" => "not_attached",
        "attach_session" => "not_attachable",
        _ => return reply(frame),
    };
    json!({"type":"response","id":frame["id"],"command":command,"success":false,
           "error":{"code":code,"message":"Session is not an RPC worker owned by this server"}})
}

/// Serves `served` frames normally, then answers as a host that lost its worker.
async fn serve_until_worker_loss(socket: UnixStream, served: usize) -> Vec<Value> {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut frames = Vec::new();
    while let Some(line) = lines.next_line().await.unwrap() {
        let frame: Value = serde_json::from_str(&line).unwrap();
        let answer = if frames.len() < served {
            reply(&frame)
        } else {
            reply_after_worker_loss(&frame)
        };
        write.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
        frames.push(frame);
    }
    frames
}

fn frame_types(frames: &[Value]) -> Vec<&str> {
    frames.iter().map(|frame| frame["type"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_after_the_host_lost_its_worker_runs_once_on_a_new_worker() {
    let _socket = SERVER_SOCKET.lock().await;
    let socket = socket_path().unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let peer = tokio::spawn(async move {
        // hello, start_session, attach_session and the first call succeed.
        let lost = serve_until_worker_loss(listener.accept().await.unwrap().0, 4).await;
        let replaced = serve_connection(listener.accept().await.unwrap().0).await;
        (lost, replaced)
    });
    let (caller, _) = caller();
    call_inert_tool(&caller, "before restart").await;
    call_inert_tool(&caller, "after restart").await;
    tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
        .await
        .unwrap();
    let (lost, replaced) = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    let expected_lost = [
        "hello",
        "start_session",
        "attach_session",
        "session_rpc",
        "session_rpc",
        "attach_session",
        "stop_session",
    ];
    assert_eq!(frame_types(&lost), expected_lost);
    assert_eq!(lost[4]["command"]["params"], json!({"text":"after restart"}));
    let expected_replaced = [
        "hello",
        "start_session",
        "attach_session",
        "session_rpc",
        "stop_session",
    ];
    assert_eq!(frame_types(&replaced), expected_replaced);
    assert_eq!(replaced[3]["command"]["params"], json!({"text":"after restart"}));
    std::fs::remove_file(socket).unwrap();
}

use pi_coding_agent::core::extensions::types::{BoxFuture, WorkerTransport};
use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use tokio::sync::mpsc;

/// Fake owning daemon: `hub_open` yields one channel; each `hub_frame` the worker
/// sends is recorded and answered immediately over that channel's event stream.
struct FakeDaemon {
    frames: mpsc::UnboundedSender<Value>,
    events: Arc<Mutex<HashMap<JsString, mpsc::UnboundedSender<JsValue>>>>,
}

impl FakeDaemon {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Value>) {
        let (frames, received) = mpsc::unbounded_channel();
        let daemon = Self {
            frames,
            events: Arc::new(Mutex::new(HashMap::new())),
        };
        (Arc::new(daemon), received)
    }
}

impl WorkerTransport for FakeDaemon {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        Box::pin(async move {
            match method {
                "hub_open" => {
                    let channel: JsString = "worker-channel-1".into();
                    let (sender, _receiver) = mpsc::unbounded_channel();
                    self.events.lock().unwrap().insert(channel.clone(), sender);
                    Ok(pi_js_compat::js_json!({"channel": channel}))
                }
                "hub_frame" => {
                    let frame = payload["frame"].clone();
                    let value: Value = serde_json::to_value(frame).unwrap();
                    let channel = payload["channel"].as_string().unwrap().clone();
                    let response = hub_response_for(&value);
                    let sender = self.events.lock().unwrap().get(&channel).cloned();
                    if let Some(sender) = sender {
                        sender.send(response.into()).unwrap();
                    }
                    self.frames.send(value).unwrap();
                    Ok(JsValue::Object(JsObject::new()))
                }
                "hub_close" => Ok(JsValue::Object(JsObject::new())),
                other => Err(JsString::from(format!("unexpected worker method {other}"))),
            }
        })
    }

    fn subscribe(&self, channel: JsString) -> mpsc::UnboundedReceiver<JsValue> {
        let (sender, receiver) = mpsc::unbounded_channel();
        self.events.lock().unwrap().insert(channel, sender);
        receiver
    }

    fn unregister(&self, channel: &JsString) {
        self.events.lock().unwrap().remove(channel);
    }
}

/// The inert peer's reply for one hub frame, as a hub protocol response.
fn hub_response_for(frame: &Value) -> Value {
    let command = frame["type"].as_str().unwrap();
    let data = match command {
        "hello" | "stop_session" => json!({}),
        "start_session" => json!({"session":{"sessionId":"inert-worker","runtimeInstanceId":"inert-start"}}),
        "attach_session" => json!({"runtimeInstanceId":"inert-attached"}),
        "session_rpc" => {
            json!({"response":{"success":true,"data":{"result":tool_result(&frame["command"]["params"]["text"])}}})
        }
        _ => panic!("unexpected hub command {command}"),
    };
    json!({"type":"response","id":frame["id"],"command":command,"success":true,"data":data})
}

/// A caller with no `server.hub` setting, routed only through the worker pipe.
fn worker_caller(daemon: Arc<FakeDaemon>) -> ExtensionContext {
    let manager = SessionManager::in_memory(Some(&CWD.into()), None).unwrap();
    let settings = SettingsManager::in_memory(JsObject::new(), Default::default());
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(JsObject::new());
    let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap();
    let mut runner = ExtensionRunner::new(
        vec![],
        create_extension_runtime(),
        CWD,
        Arc::new(Mutex::new(manager)),
        Arc::new(models),
        Some(Arc::new(Mutex::new(settings))),
    );
    runner.set_worker_rpc(Some(daemon));
    runner.create_context()
}

async fn recvhub(frames: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        while let Some(frame) = frames.recv().await {
            if frame["type"] == json!(kind) {
                return frame;
            }
        }
        panic!("hub channel closed waiting for {kind}");
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_hub_transport_runs_remote_tool_without_hub_settings() {
    // The remote tool session cache and stop_remote_tool_sessions() are process-wide.
    let _socket = SERVER_SOCKET.lock().await;
    let (daemon, mut frames) = FakeDaemon::new();
    let caller = worker_caller(daemon);
    let host = JsValue::String(HOST.into());
    let call = run_remote_tool(
        &caller,
        Some(&host),
        CWD.into(),
        TOOL,
        json!({"text":"via pipe"}).into(),
        None,
    );
    let result = tokio::time::timeout(TIMEOUT, call).await.unwrap().unwrap();
    assert_eq!(serde_json::to_value(result).unwrap(), tool_result(&json!("via pipe")));

    let hello = recvhub(&mut frames, "hello").await;
    assert_eq!(hello["version"], 1);
    let start = recvhub(&mut frames, "start_session").await;
    assert_eq!(start["hostId"], HOST);
    assert_eq!(start["toolSession"], true);
    // The worker neither reads a held grant nor reports a namespace-local owner.
    assert!(start.get("grant").is_none(), "{start}");
    assert!(start.get("toolOwner").is_none(), "{start}");
    let attach = recvhub(&mut frames, "attach_session").await;
    assert_eq!(attach["sessionId"], "inert-worker");
    let rpc = recvhub(&mut frames, "session_rpc").await;
    assert_eq!(rpc["command"]["params"], json!({"text":"via pipe"}));

    tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
        .await
        .unwrap();
    let stop = recvhub(&mut frames, "stop_session").await;
    assert_eq!(stop["sessionId"], "inert-worker");
}
