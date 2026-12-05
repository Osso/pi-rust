//! Cross the actual source and native wire codecs without starting a worker or running a tool.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
use pi_coding_agent::core::extensions::{ExtensionContext, ExtensionRunner, create_extension_runtime};
use pi_coding_agent::core::remote_host::{run_remote_tool, server_host_id, stop_remote_tool_sessions};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent_base::server_wire::{DecodedFrame, FrameDecoder, encode_frame, socket_path};
use pi_js_compat::js_json::{JsObject, JsValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use super::{TIMEOUT, oracle::TsOracle};

const TARGET: &str = "inert-target";
const OTHER: &str = "inert-other";
const CWD: &str = "/inert/work";
const TOOL: &str = "inert_fixture";
const HELD: &str = "synthetic-held";
const REPLACEMENT: &str = "synthetic-replacement";
const REFUSE: &str = "inert-refusal";
const STARTS: [(&str, Option<&str>, usize); 5] = [
    (TARGET, Some(HELD), 3),
    (TARGET, Some(REPLACEMENT), 1),
    (OTHER, None, 1),
    (TARGET, None, 1),
    (TARGET, Some(""), 1),
];

fn private_state_paths() -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").expect("private runner agent directory"));
    let state = dir.parent().unwrap();
    assert_eq!(dir, state.join("agent"));
    assert_eq!(std::env::var_os("HOME").map(PathBuf::from), Some(state.join("home")));
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        Some(state.join("run"))
    );
    let socket = socket_path().unwrap();
    assert_eq!(socket, state.join("run/pi/server.sock"));
    (dir, socket)
}

struct Caller {
    ctx: ExtensionContext,
    id: String,
}

impl Caller {
    fn new() -> Self {
        let manager = SessionManager::in_memory(Some(&CWD.into()), None).unwrap();
        let id = manager.get_session_id().to_utf8().unwrap();
        let settings = pi_js_compat::js_json!({"server":{"hub":server_host_id(), "hubCommand":[]}});
        let settings = SettingsManager::in_memory(settings.as_object().unwrap().clone(), Default::default());
        let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(JsObject::new());
        let models = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap();
        let runner = ExtensionRunner::new(
            vec![],
            create_extension_runtime(),
            CWD,
            Arc::new(Mutex::new(manager)),
            Arc::new(models),
            Some(Arc::new(Mutex::new(settings))),
        );
        Self {
            ctx: runner.create_context(),
            id,
        }
    }
}

enum Sender<'a> {
    Native,
    Source(&'a mut TsOracle),
}

impl Sender<'_> {
    async fn call(&mut self, caller: &Caller, host: &str, text: &str) -> Value {
        let params = json!({"text":text});
        match self {
            Self::Native => {
                let host = JsValue::String(host.into());
                let call = run_remote_tool(&caller.ctx, Some(&host), CWD.into(), TOOL, params.into(), None);
                match tokio::time::timeout(TIMEOUT, call).await.expect("inert tool call") {
                    Ok(result) => json!({"result":result}),
                    Err(error) => json!({"error":error.message.to_utf8().unwrap()}),
                }
            }
            Self::Source(oracle) => request_source(
                oracle,
                json!({
                    "op":"call", "sessionId":caller.id, "host":host, "cwd":CWD, "tool":TOOL, "params":params,
                }),
            ),
        }
    }

    async fn stop(&mut self) {
        match self {
            Self::Native => tokio::time::timeout(TIMEOUT, stop_remote_tool_sessions())
                .await
                .unwrap(),
            Self::Source(oracle) => assert_eq!(request_source(oracle, json!({"op":"stop"})), json!(true)),
        }
    }
}

fn request_source(source: &mut TsOracle, request: Value) -> Value {
    // The source client and the spawned native peer must make progress together.
    tokio::task::block_in_place(|| source.request(&request))
}

async fn expect_tool_reply(sender: &mut Sender<'_>, caller: &Caller, host: &str, text: &str) {
    assert_eq!(
        sender.call(caller, host, text).await,
        json!({"result":tool_result(&json!(text))})
    );
}

async fn exercise_sender(mut sender: Sender<'_>, dir: &Path) {
    let caller = Caller::new();
    let store = RemoteGrantStore::new(dir);
    let host = TARGET.into();
    store.store_held_remote_grant(&caller.id, &host, &HELD.into()).unwrap();
    expect_tool_reply(&mut sender, &caller, &format!(" {TARGET} "), "fresh").await;

    // A held-map read now fails. The warm path must use the existing attachment without reading it.
    let held_path = dir.join("remote-grants").join(format!("{}.json", caller.id));
    std::fs::write(&held_path, "not JSON").unwrap();
    expect_tool_reply(&mut sender, &caller, TARGET, "cached").await;
    let failure = sender.call(&caller, TARGET, REFUSE).await;
    assert_eq!(
        failure,
        json!({"error":format!("Remote {TOOL} failed on {TARGET}: fixture refusal")})
    );
    std::fs::remove_file(held_path).unwrap();

    store
        .store_held_remote_grant(&caller.id, &host, &REPLACEMENT.into())
        .unwrap();
    expect_tool_reply(&mut sender, &caller, TARGET, "reopened after refusal").await;
    sender.stop().await;
    expect_tool_reply(&mut sender, &caller, OTHER, "wrong host").await;
    sender.stop().await;
    expect_tool_reply(&mut sender, &Caller::new(), TARGET, "wrong session").await;
    sender.stop().await;
    store.store_held_remote_grant(&caller.id, &host, &"".into()).unwrap();
    expect_tool_reply(&mut sender, &caller, TARGET, "stored empty value").await;
    sender.stop().await;
}

fn tool_result(text: &Value) -> Value {
    json!({"content":[{"type":"text", "text":text}]})
}

fn reply(frame: &Value) -> JsValue {
    let data = match frame["type"].as_str().unwrap() {
        "hello" | "stop_session" => json!({}),
        "start_session" => json!({"session":{"sessionId":"inert-worker", "runtimeInstanceId":"inert-start"}}),
        "attach_session" => json!({"runtimeInstanceId":"inert-attached"}),
        "session_rpc" => {
            let command = &frame["command"];
            assert_eq!(command["type"], "call_tool");
            assert_eq!(command["toolName"], TOOL);
            let text = &command["params"]["text"];
            let rpc = if text == REFUSE {
                json!({"success":false, "error":"fixture refusal"})
            } else {
                json!({"success":true, "data":{"result":tool_result(text)}})
            };
            json!({"response":rpc})
        }
        _ => panic!("unexpected command on inert peer"),
    };
    json!({"type":"response", "id":frame["id"], "command":frame["type"], "success":true, "data":data}).into()
}

fn decode_request(decoder: &mut FrameDecoder, line: &str) -> Value {
    let mut frame = None;
    let _ = decoder
        .push(line.as_bytes(), |decoded| {
            frame = Some(decoded);
            ControlFlow::Continue(())
        })
        .unwrap();
    let Some(DecodedFrame::Object(frame)) = frame else {
        panic!("invalid frame on inert peer")
    };
    frame.to_serde().unwrap()
}

async fn reply_on_native_socket(socket: UnixStream) -> String {
    let (read, mut write) = socket.into_split();
    let mut read = BufReader::new(read);
    let mut decoder = FrameDecoder::default();
    let mut transcript = String::new();
    let mut line = String::new();
    while read.read_line(&mut line).await.unwrap() != 0 {
        let frame = decode_request(&mut decoder, &line);
        let response = encode_frame(&reply(&frame)).unwrap();
        write.write_all(response.as_bytes()).await.unwrap();
        transcript.push_str(&line);
        line.clear();
    }
    transcript
}

async fn serve_native_peer(listener: UnixListener) -> Vec<String> {
    let mut transcripts = Vec::new();
    for _ in STARTS {
        let (socket, _) = listener.accept().await.unwrap();
        transcripts.push(reply_on_native_socket(socket).await);
    }
    transcripts
}

fn assert_transcripts(transcripts: &[String]) {
    assert_eq!(transcripts.len(), STARTS.len(), "one connection per fresh start");
    for (index, (transcript, (host, grant, calls))) in transcripts.iter().zip(STARTS).enumerate() {
        let frames: Vec<Value> = transcript
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let sequence: Vec<&str> = frames.iter().map(|frame| frame["type"].as_str().unwrap()).collect();
        let mut expected = vec!["hello", "start_session", "attach_session"];
        expected.extend(std::iter::repeat_n("session_rpc", calls));
        expected.push("stop_session");
        assert_eq!(sequence, expected, "connection {index}");
        assert_eq!(frames[1]["hostId"], host);
        assert_eq!(frames[1]["cwd"], CWD);
        assert_eq!(frames[1]["toolSession"], true);
        assert_eq!(
            frames[1].get("grant"),
            grant.map(|value| json!(value)).as_ref(),
            "start grant on connection {index}"
        );
        assert!(
            frames
                .iter()
                .enumerate()
                .all(|(offset, frame)| offset == 1 || frame.get("grant").is_none())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_tool_grant_frames_match_in_both_directions() {
    let (dir, socket) = private_state_paths();
    assert_ne!(server_host_id(), TARGET);
    assert_ne!(server_host_id(), OTHER);
    std::fs::create_dir(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let peer = tokio::spawn(serve_native_peer(listener));
    let mut source = TsOracle::spawn(
        "remote-tool-grant-oracle.mts",
        "packages/coding-agent/extensions/agents-core/src/remote-host.ts",
    );
    exercise_sender(Sender::Source(&mut source), &dir).await;
    let source_requests = tokio::time::timeout(TIMEOUT, peer).await.unwrap().unwrap();
    std::fs::remove_file(&socket).unwrap();
    assert_transcripts(&source_requests);

    assert_eq!(request_source(&mut source, json!({"op":"listen"})), true);
    exercise_sender(Sender::Native, &dir).await;
    let native_requests: Vec<String> =
        serde_json::from_value(request_source(&mut source, json!({"op":"close"}))).unwrap();
    assert_transcripts(&native_requests);
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let expected_owner = json!({"hostId":server_host_id(),"process":identity});
    let native_without_owner: Vec<String> = native_requests
        .iter()
        .map(|transcript| {
            transcript
                .lines()
                .map(|line| {
                    let mut frame: Value = serde_json::from_str(line).unwrap();
                    if frame["type"] != "start_session" {
                        assert!(frame.get("toolOwner").is_none());
                        return format!("{line}\n");
                    }
                    let owner = frame.as_object_mut().unwrap().shift_remove("toolOwner").unwrap();
                    assert_eq!(owner, expected_owner);
                    format!("{frame}\n")
                })
                .collect()
        })
        .collect();
    assert_eq!(
        native_without_owner, source_requests,
        "exact request JSONL except the approved toolOwner field"
    );
}
