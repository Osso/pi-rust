//! An aborted host= call and main-session shutdown stop the same remote tool worker once.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_coding_agent::core::extensions::ExtensionRunner;
use pi_coding_agent::core::extensions::create_extension_runtime;
use pi_coding_agent::core::remote_host::{server_host_id, stop_remote_tool_sessions};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent::core::tools::bash::{BashToolOptions, create_bash_tool_definition};
use pi_coding_agent_base::server_wire::socket_path;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsObject;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

const CWD: &str = "/inert/work";
const TIMEOUT: Duration = Duration::from_secs(40);
/// Long enough that the second closer runs while the first `stop_session` is in flight.
const STOP_REPLY_DELAY: Duration = Duration::from_millis(300);

fn response(frame: &Value, data: Value) -> Value {
    json!({"type":"response","id":frame["id"],"command":frame["type"],"success":true,"data":data})
}

/// Holds `call_tool` forever and answers `stop_session` late, reporting each step to the test.
async fn serve_connection(
    socket: UnixStream,
    call_started: mpsc::UnboundedSender<()>,
    stop_seen: mpsc::UnboundedSender<()>,
) -> Vec<Value> {
    let (read, mut write) = socket.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut frames = Vec::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let frame: Value = serde_json::from_str(&line).unwrap();
        let reply = match frame["type"].as_str().unwrap() {
            "hello" => Some(json!({})),
            "start_session" => Some(json!({"session":{"sessionId":"inert-worker","runtimeInstanceId":"inert-start"}})),
            "attach_session" => Some(json!({"runtimeInstanceId":"inert-attached"})),
            "session_rpc" => {
                call_started.send(()).unwrap();
                None
            }
            "stop_session" => {
                stop_seen.send(()).unwrap();
                tokio::time::sleep(STOP_REPLY_DELAY).await;
                Some(json!({}))
            }
            other => panic!("unexpected hub command: {other}"),
        };
        if let Some(data) = reply {
            // The caller may already have closed the connection.
            let _ = write
                .write_all(format!("{}\n", response(&frame, data)).as_bytes())
                .await;
        }
        frames.push(frame);
    }
    frames
}

fn caller_runner() -> ExtensionRunner {
    let manager = SessionManager::in_memory(Some(&CWD.into()), None).unwrap();
    let settings = pi_js_compat::js_json!({"server":{"hub":server_host_id(), "hubCommand":[]}});
    let settings = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(JsObject::new());
    let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap();
    ExtensionRunner::new(
        Vec::new(),
        create_extension_runtime(),
        CWD,
        Arc::new(Mutex::new(manager)),
        Arc::new(models),
        Some(Arc::new(Mutex::new(settings))),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_an_aborted_remote_call_stops_the_worker_once() {
    let socket = socket_path().unwrap();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    if socket.exists() {
        std::fs::remove_file(&socket).unwrap();
    }
    let listener = UnixListener::bind(&socket).unwrap();
    let (call_started, mut running) = mpsc::unbounded_channel();
    let (stop_seen, mut stopping) = mpsc::unbounded_channel();
    let peer =
        tokio::spawn(
            async move { serve_connection(listener.accept().await.unwrap().0, call_started, stop_seen).await },
        );
    let runner = caller_runner();
    let definition = create_bash_tool_definition(CWD, BashToolOptions::default());
    let controller = AbortController::new();
    let params = json!({"command":"sleep 600","host":"inert-target"});
    let call = (definition.execute)(
        "call-remote-bash".into(),
        params.into(),
        Some(controller.signal()),
        None,
        Some(runner.create_context()),
    );
    let call = tokio::spawn(call);
    tokio::time::timeout(TIMEOUT, running.recv()).await.unwrap().unwrap();

    let shutdown = tokio::spawn(stop_remote_tool_sessions());
    tokio::time::timeout(TIMEOUT, stopping.recv()).await.unwrap().unwrap();
    controller.abort(None);
    let aborted = tokio::time::timeout(TIMEOUT, call).await.unwrap().unwrap();
    assert!(aborted.is_err(), "the aborted call fails");
    tokio::time::timeout(TIMEOUT, shutdown).await.unwrap().unwrap();

    let frames = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    let stops = frames.iter().filter(|frame| frame["type"] == "stop_session").count();
    assert_eq!(stops, 1, "{frames:?}");
    std::fs::remove_file(socket).unwrap();
}
