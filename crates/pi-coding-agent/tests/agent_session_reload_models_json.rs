//! Needs the real `anthropic-messages` provider; `agent_session` tests replace it process-wide.
use pi_agent_core::agent::types::ThinkingLevel;
use pi_coding_agent::core::agent_session::PromptOptions;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_js_compat::js_json::JsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct AnthropicRecorder {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    server_thread: JoinHandle<()>,
}

impl AnthropicRecorder {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local Anthropic server");
        listener.set_nonblocking(true).expect("set nonblocking listener");
        let base_url = format!("http://{}", listener.local_addr().expect("local address"));
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_requests = Arc::clone(&requests);
        let server_thread = thread::spawn(move || {
            for _ in 0..2 {
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "timed out waiting for Anthropic request");
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept Anthropic request: {error}"),
                    }
                };
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("set request read timeout");
                recorded_requests
                    .lock()
                    .expect("request recorder lock")
                    .push(read_anthropic_request(&socket));
                let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"recorded"}}"#;
                write!(
                    socket,
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .expect("write response headers");
                socket.write_all(body.as_bytes()).expect("write response body");
                socket.flush().expect("flush response");
            }
        });
        Self {
            base_url,
            requests,
            server_thread,
        }
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        self.requests.lock().expect("request recorder lock").clone()
    }

    fn finish(self) {
        self.server_thread.join().expect("Anthropic server thread");
    }
}

fn read_anthropic_request(socket: &TcpStream) -> serde_json::Value {
    let mut reader = BufReader::new(socket.try_clone().expect("clone request socket"));
    let mut request_line = String::new();
    reader.read_line(&mut request_line).expect("read request line");
    let mut content_length = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request headers");
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("valid request header");
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.trim().parse::<usize>().expect("content length"));
        }
    }
    let mut body = vec![0; content_length.expect("request content length")];
    reader.read_exact(&mut body).expect("read request body");
    serde_json::from_slice(&body).expect("JSON request body")
}

fn write_proxy_models(path: &std::path::Path, base_url: &str, adaptive: bool) {
    let mut model = serde_json::json!({
        "id":"claude-opus-5-5",
        "name":"Claude Opus 5.5",
        "api":"anthropic-messages",
        "reasoning":true,
        "baseUrl":base_url,
        "input":["text"],
        "contextWindow":1000000,
        "maxTokens":128000,
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}
    });
    if adaptive {
        model["compat"] = serde_json::json!({
            "forceAdaptiveThinking":true,
            "supportsTemperature":false
        });
        model["thinkingLevelMap"] = serde_json::json!({
            "off":null,
            "minimal":null,
            "low":"low",
            "medium":"medium",
            "high":"high"
        });
    }
    let config = serde_json::json!({
        "providers": {
            "proxy": {
                "baseUrl":base_url,
                "api":"anthropic-messages",
                "apiKey":"test-key",
                "models":[model]
            }
        }
    });
    std::fs::write(path, config.to_string()).expect("write models.json");
}

#[tokio::test]
async fn reload_refreshes_current_model_and_clamps_thinking_for_the_next_request() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).expect("create agent directory");
    let recorder = AnthropicRecorder::start();
    let models_path = agent_dir.join("models.json");
    write_proxy_models(&models_path, &recorder.base_url, false);

    let registry = ModelRegistry::create(
        AuthStorage::in_memory(serde_json::Map::new()),
        Some(JsString::from(models_path.to_string_lossy().as_ref())),
    )
    .expect("model registry");
    let model = registry.find("proxy", "claude-opus-5-5").expect("configured model");
    let cwd = JsString::from(temp.path().to_string_lossy().as_ref());
    let control_db_path = JsString::from(temp.path().join("control.db").to_string_lossy().as_ref());
    let settings_manager = Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(JsString::from(agent_dir.to_string_lossy().as_ref())),
        model_registry: Some(registry),
        model: Some(model),
        thinking_level: Some(ThinkingLevel::Off),
        settings_manager: Some(settings_manager),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).expect("session manager")),
        resource_loader: Some(StaticResourceLoader::new()),
        control_db_path: Some(control_db_path),
        ..Default::default()
    })
    .await
    .expect("create agent session");
    let session = result.session;

    tokio::time::timeout(
        Duration::from_secs(15),
        session.prompt("hello", PromptOptions::default()),
    )
    .await
    .expect("first prompt timed out")
    .expect("first provider request");
    assert_eq!(session.thinking_level(), ThinkingLevel::Off);
    let first_request = recorder.requests().into_iter().next().expect("first request");
    assert_eq!(first_request["thinking"], serde_json::json!({"type":"disabled"}));

    write_proxy_models(&models_path, &recorder.base_url, true);
    session.reload(None).await.expect("reload model registry");
    tokio::time::timeout(
        Duration::from_secs(15),
        session.prompt("hello again", PromptOptions::default()),
    )
    .await
    .expect("second prompt timed out")
    .expect("second provider request");

    let requests = recorder.requests();
    recorder.finish();
    session.dispose();
    assert_eq!(requests.len(), 2);
    assert_eq!(session.thinking_level(), ThinkingLevel::Low);
    assert_eq!(
        requests[1]["thinking"],
        serde_json::json!({"type":"adaptive","display":"summarized"})
    );
    assert_eq!(requests[1]["output_config"], serde_json::json!({"effort":"low"}));
}
