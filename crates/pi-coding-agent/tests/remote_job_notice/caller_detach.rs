//! A caller moves its running host= Pyrun or bash call to the background on the remote tool worker.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_coding_agent::bundled_extensions::pyrun::index::{PyrunExtensionOptions, install_pyrun_extension};
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::Extension;
use pi_coding_agent::core::extensions::types::{BoxFuture, HandlerError, ToolDefinition};
use pi_coding_agent::core::extensions::{
    ExtensionFactory, ExtensionRunner, ExtensionRuntime, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::remote_host::{server_host_id, stop_remote_tool_sessions};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent::core::tool_detach_registry::ToolDetachRegistry;
use pi_coding_agent::core::tools::bash::{BashToolOptions, create_bash_tool_definition};
use pi_coding_agent_base::server_wire::socket_path;
use pi_js_compat::js_json::{JsObject, JsString};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

const HOST: &str = "inert-target";
const CWD: &str = "/inert/work";
const CALL_ID: &str = "call-remote-pyrun";
const TIMEOUT: Duration = Duration::from_secs(40);
/// Both tests serve the one `server.sock` of this process.
static SERVER_SOCKET: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const MOVED: &str = "Pyrun evaluation moved to background as job pyrun_7. Output will be written to /remote/out.jsonl.";

fn response(frame: &Value, data: Value) -> Value {
    json!({"type":"response","id":frame["id"],"command":frame["type"],"success":true,"data":data})
}

fn worker_reply(data: Value) -> Value {
    json!({"response":{"success":true,"data":data}})
}

/// Answers like a host whose tool worker holds `call_tool` until `detach_running_tool` moves it to a job.
fn replies(frame: &Value, held_call: &mut Option<Value>) -> Vec<Value> {
    let command = frame["type"].as_str().unwrap();
    let data = match command {
        "hello" | "stop_session" => json!({}),
        "start_session" => json!({"session":{"sessionId":"inert-worker","runtimeInstanceId":"inert-start"}}),
        "attach_session" => json!({"runtimeInstanceId":"inert-attached"}),
        "session_rpc" if frame["command"]["type"] == "call_tool" => {
            *held_call = Some(frame.clone());
            return Vec::new();
        }
        "session_rpc" if frame["command"]["type"] == "detach_running_tool" => {
            let call = held_call.take().expect("the remote call is running");
            let moved = json!({"result":{"content":[{"type":"text","text":MOVED}]}});
            return vec![
                response(frame, worker_reply(json!({"detached":true}))),
                response(&call, worker_reply(moved)),
            ];
        }
        _ => panic!("unexpected hub command: {frame}"),
    };
    vec![response(frame, data)]
}

/// Serves one hub connection and reports when the remote call is running.
async fn serve_connection(socket: UnixStream, call_started: mpsc::UnboundedSender<()>) -> Vec<Value> {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let (mut frames, mut held_call) = (Vec::new(), None);
    while let Some(line) = lines.next_line().await.unwrap() {
        let frame: Value = serde_json::from_str(&line).unwrap();
        for reply in replies(&frame, &mut held_call) {
            write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
        }
        if frame["command"]["type"] == "call_tool" {
            call_started.send(()).unwrap();
        }
        frames.push(frame);
    }
    frames
}

/// A caller context whose hub is this host.
fn caller_runner(extensions: Vec<Extension>, runtime: ExtensionRuntime) -> ExtensionRunner {
    let manager = SessionManager::in_memory(Some(&CWD.into()), None).unwrap();
    let settings = pi_js_compat::js_json!({"server":{"hub":server_host_id(), "hubCommand":[]}});
    let settings = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(JsObject::new());
    let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap();
    ExtensionRunner::new(
        extensions,
        runtime,
        CWD,
        Arc::new(Mutex::new(manager)),
        Arc::new(models),
        Some(Arc::new(Mutex::new(settings))),
    )
}

/// The installed Pyrun tool of a caller, with `registry` as its detach registry.
async fn pyrun_caller(registry: Arc<ToolDetachRegistry>) -> (ExtensionRunner, ToolDefinition) {
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let options = PyrunExtensionOptions {
            detach_registry: Some(Arc::clone(&registry)),
            ..Default::default()
        };
        let result = install_pyrun_extension(api, options);
        Box::pin(async move { result }) as BoxFuture<'static, Result<(), HandlerError>>
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(factory, &CWD.into(), bus, runtime.clone(), &"pyrun".into())
        .await
        .unwrap();
    let runner = caller_runner(vec![extension], runtime);
    let definition = runner.get_tool_definition("pyrun_eval").expect("Pyrun is installed");
    (runner, definition)
}

/// The session bash tool of a caller, with `registry` as its detach registry.
fn bash_caller(registry: Arc<ToolDetachRegistry>) -> (ExtensionRunner, ToolDefinition) {
    let options = BashToolOptions {
        detach_registry: Some(registry),
        ..Default::default()
    };
    (
        caller_runner(Vec::new(), create_extension_runtime()),
        create_bash_tool_definition(CWD, options),
    )
}

fn result_text(result: &pi_agent_core::AgentToolResult) -> Value {
    serde_json::to_value(result).unwrap()["content"][0]["text"].clone()
}

/// Runs `params` through `definition` on the inert host, moves it to the background through
/// `registry`, and checks the result and the hub frames.
async fn assert_caller_moves_call_to_background(
    (runner, definition): (ExtensionRunner, ToolDefinition),
    registry: Arc<ToolDetachRegistry>,
    params: Value,
) {
    let _socket = SERVER_SOCKET.lock().await;
    let socket = socket_path().unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    // A failed test leaves its socket behind; the next test must still bind.
    if socket.exists() {
        std::fs::remove_file(&socket).unwrap();
    }
    let listener = UnixListener::bind(&socket).unwrap();
    let (call_started, mut running) = mpsc::unbounded_channel();
    let peer = tokio::spawn(async move { serve_connection(listener.accept().await.unwrap().0, call_started).await });
    let call = (definition.execute)(CALL_ID.into(), params.into(), None, None, Some(runner.create_context()));
    let call = tokio::spawn(call);
    tokio::time::timeout(TIMEOUT, running.recv()).await.unwrap().unwrap();

    assert_eq!(registry.running_tool_call_ids(), vec![JsString::from(CALL_ID)]);
    assert!(registry.detach_running().unwrap(), "the remote call accepts detachment");
    let result = tokio::time::timeout(TIMEOUT, call).await.unwrap().unwrap().unwrap();
    assert_eq!(result_text(&result), MOVED);
    assert!(!registry.has_running(), "a finished remote call leaves the registry");

    tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
        .await
        .unwrap();
    let frames = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    let call = frames
        .iter()
        .find(|frame| frame["command"]["type"] == "call_tool")
        .unwrap();
    assert_eq!(call["command"]["toolName"], definition.name.as_str());
    let detach = frames
        .iter()
        .find(|frame| frame["command"]["type"] == "detach_running_tool")
        .expect("the caller asked the worker to detach");
    assert_eq!(detach["hostId"], HOST);
    assert_eq!(detach["sessionId"], "inert-worker");
    assert_eq!(detach["runtimeInstanceId"], "inert-attached");
    std::fs::remove_file(socket).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_moves_a_running_remote_pyrun_call_to_the_background() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let caller = pyrun_caller(Arc::clone(&registry)).await;
    let params = json!({"code":"import time\ntime.sleep(600)","host":HOST});
    assert_caller_moves_call_to_background(caller, registry, params).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_moves_a_running_remote_bash_call_to_the_background() {
    let registry = Arc::new(ToolDetachRegistry::new());
    let caller = bash_caller(Arc::clone(&registry));
    let params = json!({"command":"sleep 600","host":HOST});
    assert_caller_moves_call_to_background(caller, registry, params).await;
}
