use pi_ai::request::BoxFuture;
use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use pi_orchestrator::ipc::{
    client::send_ipc_request,
    server::{IpcRequestHandler, OnMessage, RpcStream, start_ipc_server},
};
use std::sync::Arc;
use tokio::io::{AsyncWrite, AsyncWriteExt};
struct Handler;
impl IpcRequestHandler for Handler {
    fn handle(&self, request: Value) -> BoxFuture<'_, Result<Value, JsString>> {
        Box::pin(async move {
            Ok(if request["type"] == json!("rpc_stream") {
                json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
            } else {
                json!({"type":"list_result","ok":true,"instances":[]})
            })
        })
    }
    fn open_rpc_stream(&self, _id: &JsString, on_message: OnMessage) -> Option<Arc<dyn RpcStream>> {
        Some(Arc::new(Stream(on_message)))
    }
}
struct Stream(OnMessage);
impl RpcStream for Stream {
    fn handle_request(&self, request: Value) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async move {
            (self.0)(json!({"type":"response","command":request["type"],"success":true,"id":request["id"]}));
            Ok(())
        })
    }
    fn close(&self) {}
}
struct EchoHandler;
impl IpcRequestHandler for EchoHandler {
    fn handle(&self, request: Value) -> BoxFuture<'_, Result<Value, JsString>> {
        Box::pin(async move {
            Ok(if request["type"] == json!("rpc_stream") {
                json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
            } else {
                request
            })
        })
    }
    fn open_rpc_stream(&self, _id: &JsString, on_message: OnMessage) -> Option<Arc<dyn RpcStream>> {
        Some(Arc::new(Stream(on_message)))
    }
}
struct DialogHandler {
    answer: Arc<tokio::sync::Notify>,
}
struct DialogStream {
    answer: Arc<tokio::sync::Notify>,
    on_message: OnMessage,
}
impl RpcStream for DialogStream {
    fn handle_request(&self, request: Value) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async move {
            if request["type"] == json!("new_session") {
                (self.on_message)(json!({"type":"dialog_waiting"}));
                self.answer.notified().await;
            } else if request["type"] == json!("extension_ui_response") {
                self.answer.notify_one();
                return Ok(());
            }
            (self.on_message)(json!({
                "type":"response",
                "command":request["type"],
                "success":true,
                "id":request["id"]
            }));
            Ok(())
        })
    }
    fn close(&self) {}
}
impl IpcRequestHandler for DialogHandler {
    fn handle(&self, request: Value) -> BoxFuture<'_, Result<Value, JsString>> {
        Box::pin(async move {
            Ok(if request["type"] == json!("rpc_stream") {
                json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
            } else {
                json!({"type":"list_result","ok":true,"instances":[]})
            })
        })
    }
    fn open_rpc_stream(&self, _id: &JsString, on_message: OnMessage) -> Option<Arc<dyn RpcStream>> {
        Some(Arc::new(DialogStream {
            answer: self.answer.clone(),
            on_message,
        }))
    }
}
#[tokio::test]
async fn fragmented_jsonl_and_live_socket_rejection() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ipc.sock");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler),
    )
    .await
    .unwrap();
    assert!(
        start_ipc_server(
            &JsString::from(path.to_str().expect("utf-8 test path")),
            Arc::new(Handler)
        )
        .await
        .err()
        .unwrap()
        .contains("already running")
    );
    let actual = send_ipc_request(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        &json!({"type":"list"}),
    )
    .await
    .unwrap();
    assert_eq!(actual, json!({"type":"list_result","ok":true,"instances":[]}));
    let mut socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    socket.write_all(b"{\"type\":").await.unwrap();
    tokio::task::yield_now().await;
    socket.write_all(b"\"list\"}\n").await.unwrap();
    let mut text = String::new();
    socket.read_to_string(&mut text).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), actual);
    let socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    let (read, mut write) = socket.into_split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    write
        .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
        .await
        .unwrap();
    reader.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["type"],
        json!("rpc_ready")
    );
    write
        .write_all(b"{\"type\":\"get_state\",\"id\":\"1\"}\n{\"type\":\"abort\",\"id\":\"2\"}\n")
        .await
        .unwrap();
    for id in ["1", "2"] {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], json!(id));
    }
    drop(write);
    drop(reader);
    server.close().await;
}

async fn observe_dialog_queue(path: &std::path::Path) -> Vec<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let socket = tokio::net::UnixStream::connect(path).await.unwrap();
    let (read, mut write) = socket.into_split();
    let mut reader = BufReader::new(read);
    let mut frames = Vec::new();
    let mut line = String::new();
    write
        .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    frames.push(serde_json::from_str::<Value>(&line).unwrap());
    assert_eq!(frames[0]["type"], json!("rpc_ready"));

    write
        .write_all(b"{\"type\":\"new_session\",\"id\":\"first\"}\n")
        .await
        .unwrap();
    line.clear();
    tokio::time::timeout(std::time::Duration::from_secs(2), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    frames.push(serde_json::from_str::<Value>(&line).unwrap());
    assert_eq!(frames[1]["type"], json!("dialog_waiting"));

    write
        .write_all(b"{\n[]\n{\"type\":\"get_state\",\"id\":\"queued\"}\n")
        .await
        .unwrap();
    for _ in 0..2 {
        line.clear();
        tokio::time::timeout(std::time::Duration::from_secs(2), reader.read_line(&mut line))
            .await
            .expect("parser error must not wait for the pending command")
            .unwrap();
        let error: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(error["type"], json!("error"));
        frames.push(error);
    }

    write
        .write_all(b"{\"type\":\"extension_ui_response\",\"id\":\"dialog\"}\n")
        .await
        .unwrap();
    for expected_id in ["first", "queued"] {
        line.clear();
        tokio::time::timeout(std::time::Duration::from_secs(2), reader.read_line(&mut line))
            .await
            .expect("UI response must release the queued command")
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], json!(expected_id));
        frames.push(response);
    }
    frames
}

fn peer(dir: &std::path::Path, mode: &str) -> tokio::process::Command {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = std::path::Path::new(lock["worktree"].as_str().unwrap());
    let mut command = tokio::process::Command::new(source.join("node_modules/.bin/tsx"));
    command
        .arg("--tsconfig")
        .arg(source.join("tsconfig.json"))
        .arg(root.join("oracle/orchestrator-ipc-peer.mjs"))
        .arg(source)
        .arg(mode)
        .env("PI_ORCHESTRATOR_DIR", dir)
        .env_remove("PI_APPROVED_DELTA")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true);
    command
}
async fn write_split_utf8_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &str) {
    let split = frame.find('é').expect("frame contains é") + 1;
    writer.write_all(&frame.as_bytes()[..split]).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    writer.write_all(&frame.as_bytes()[split..]).await.unwrap();
}

async fn send_split_initial_frame(path: &std::path::Path, frame: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::UnixStream::connect(path).await.unwrap();
    write_split_utf8_frame(&mut socket, frame).await;
    socket.shutdown().await.unwrap();
    let mut output = Vec::new();
    socket.read_to_end(&mut output).await.unwrap();
    String::from_utf8(output).unwrap()
}

async fn send_split_stream_frame(path: &std::path::Path, frame: &str) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let socket = tokio::net::UnixStream::connect(path).await.unwrap();
    let (read, mut write) = socket.into_split();
    let mut reader = BufReader::new(read);
    let mut output = String::new();
    let mut line = String::new();
    write
        .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
        .await
        .unwrap();
    reader.read_line(&mut line).await.unwrap();
    output.push_str(&line);
    write_split_utf8_frame(&mut write, frame).await;
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    output.push_str(&line);
    output
}

fn spawn_split_response_peer(path: &std::path::Path) -> tokio::task::JoinHandle<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let mut request = String::new();
        reader.read_line(&mut request).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&request).unwrap(),
            json!({"type":"status","instanceId":"a"})
        );
        write_split_utf8_frame(
            &mut write,
            "{\"type\":\"status_result\",\"ok\":true,\"instance\":{\"id\":\"a\",\"cwd\":\"/tmp\",\"status\":\"online\",\"label\":\"café\"}}\n",
        )
        .await;
    })
}

#[tokio::test]
async fn split_utf8_server_frames_match_frozen_peer() {
    use tokio::io::AsyncBufReadExt;
    let initial = "{\"type\":\"list\",\"label\":\"café\"}\n";
    let stream_request = "{\"type\":\"get_state\",\"id\":\"café\"}\n";
    let source_dir = tempfile::tempdir().unwrap();
    let source_path = source_dir.path().join("orchestrator.sock");
    let mut source = peer(source_dir.path(), "server-echo").spawn().unwrap();
    let mut ready = String::new();
    tokio::io::BufReader::new(source.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    assert_eq!(ready, "ready\n");
    let frozen_initial = send_split_initial_frame(&source_path, initial).await;
    let frozen_stream = send_split_stream_frame(&source_path, stream_request).await;
    source.kill().await.unwrap();
    source.wait().await.unwrap();

    let native_dir = tempfile::tempdir().unwrap();
    let native_path = native_dir.path().join("orchestrator.sock");
    let server = start_ipc_server(
        &JsString::from(native_path.to_str().expect("utf-8 test path")),
        Arc::new(EchoHandler),
    )
    .await
    .unwrap();
    assert_eq!(send_split_initial_frame(&native_path, initial).await, frozen_initial);
    assert_eq!(
        send_split_stream_frame(&native_path, stream_request).await,
        frozen_stream
    );
    server.close().await;
}

#[tokio::test]
async fn malformed_rpc_errors_and_dialog_answers_bypass_pending_commands() {
    use tokio::io::AsyncBufReadExt;
    let source_dir = tempfile::tempdir().unwrap();
    let source_path = source_dir.path().join("orchestrator.sock");
    let mut source = peer(source_dir.path(), "server-dialog").spawn().unwrap();
    let mut ready = String::new();
    tokio::io::BufReader::new(source.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    assert_eq!(ready, "ready\n");
    let frozen = observe_dialog_queue(&source_path).await;
    source.kill().await.unwrap();
    source.wait().await.unwrap();

    let native_dir = tempfile::tempdir().unwrap();
    let native_path = native_dir.path().join("orchestrator.sock");
    let handler = Arc::new(DialogHandler {
        answer: Arc::new(tokio::sync::Notify::new()),
    });
    let server = start_ipc_server(&JsString::from(native_path.to_str().expect("utf-8 test path")), handler)
        .await
        .unwrap();
    let native = observe_dialog_queue(&native_path).await;
    assert_eq!(native, frozen);
    server.close().await;
}

#[tokio::test]
async fn split_utf8_client_response_matches_frozen_peer() {
    let source_dir = tempfile::tempdir().unwrap();
    let source_path = source_dir.path().join("orchestrator.sock");
    let source_writer = spawn_split_response_peer(&source_path);
    let request = json!({"type":"status","instanceId":"a"});
    let frozen = peer(source_dir.path(), "client")
        .arg(pi_js_compat::js_json::stringify_lossless(&request))
        .output()
        .await
        .unwrap();
    source_writer.await.unwrap();
    assert!(frozen.status.success(), "{}", String::from_utf8_lossy(&frozen.stderr));
    let frozen: Value = serde_json::from_slice(&frozen.stdout).unwrap();

    let native_dir = tempfile::tempdir().unwrap();
    let native_path = native_dir.path().join("orchestrator.sock");
    let native_writer = spawn_split_response_peer(&native_path);
    let native = send_ipc_request(
        &JsString::from(native_path.to_str().expect("utf-8 test path")),
        &request,
    )
    .await
    .unwrap();
    native_writer.await.unwrap();
    assert_eq!(native, frozen);
    assert_eq!(native["instance"]["label"], json!("café"));
}

#[tokio::test]
async fn client_requires_a_nonblank_terminated_first_response() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ipc.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let address = JsString::from(path.to_str().unwrap());
    for response in [
        "{\"type\":\"list_result\",\"ok\":true}",
        " \r\n{\"type\":\"list_result\",\"ok\":true}\n",
    ] {
        let serve = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut request = String::new();
            socket.read_line(&mut request).await.unwrap();
            socket.get_mut().write_all(response.as_bytes()).await.unwrap();
            socket.get_mut().shutdown().await.unwrap();
        };
        let request = json!({"type":"list"});
        let (result, ()) = tokio::join!(send_ipc_request(&address, &request), serve);
        assert_eq!(
            result.unwrap_err(),
            format!(
                "Orchestrator socket closed before a response was received: {}",
                path.display()
            )
        );
    }
}

#[tokio::test]
async fn frozen_ts_client_to_rust_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orchestrator.sock");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler),
    )
    .await
    .unwrap();
    for request in [json!({"type":"list"}), json!({"type":"status","instanceId":"中"})] {
        let output = peer(dir.path(), "client")
            .arg(pi_js_compat::js_json::stringify_lossless(&request))
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!({"type":"list_result","ok":true,"instances":[]})
        );
    }
    server.close().await;
}
#[tokio::test]
async fn rust_client_to_frozen_ts_server_drains_coalesced_frames_at_pin() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orchestrator.sock");
    let mut child = peer(dir.path(), "server").spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert_eq!(line, "ready\n");
    assert_eq!(
        send_ipc_request(
            &JsString::from(path.to_str().expect("utf-8 test path")),
            &json!({"type":"list"})
        )
        .await
        .unwrap(),
        json!({"type":"list_result","ok":true,"instances":[]})
    );
    pin_coalesced_boundary(&path).await;
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    async fn pin_coalesced_boundary(path: &std::path::Path) {
        let socket = tokio::net::UnixStream::connect(path).await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        write
            .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n{\"type\":\"get_state\",\"id\":\"one\"}\n")
            .await
            .unwrap();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
        );
        line.clear();
        tokio::time::timeout(std::time::Duration::from_secs(1), reader.read_line(&mut line))
            .await
            .expect("pinned server drains buffered stream commands")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":"response","command":"get_state","success":true,"id":"one"})
        );
    }
}

#[tokio::test]
async fn session_events_are_written_while_rpc_command_is_pending() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    struct Slow(OnMessage);
    impl RpcStream for Slow {
        fn handle_request(&self, _request: Value) -> BoxFuture<'_, Result<(), JsString>> {
            Box::pin(async move {
                (self.0)(json!({"type":"message_update"}));
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                Ok(())
            })
        }
        fn close(&self) {}
    }
    struct SlowHandler;
    impl IpcRequestHandler for SlowHandler {
        fn handle(&self, _request: Value) -> BoxFuture<'_, Result<Value, JsString>> {
            Box::pin(async { Ok(json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})) })
        }
        fn open_rpc_stream(&self, _id: &JsString, on_message: OnMessage) -> Option<Arc<dyn RpcStream>> {
            Some(Arc::new(Slow(on_message)))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(SlowHandler),
    )
    .await
    .unwrap();
    let socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    let (read, mut write) = socket.into_split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    write
        .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
        .await
        .unwrap();
    reader.read_line(&mut line).await.unwrap();
    write
        .write_all(b"{\"type\":\"prompt\",\"message\":\"hi\"}\n")
        .await
        .unwrap();
    line.clear();
    tokio::time::timeout(std::time::Duration::from_millis(200), reader.read_line(&mut line))
        .await
        .expect("events must not wait for command completion")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["type"],
        json!("message_update")
    );
    drop(write);
    drop(reader);
    server.close().await;
}

#[tokio::test]
async fn ipc_handler_errors_unknown_stream_and_client_eof() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    struct Failure;
    impl IpcRequestHandler for Failure {
        fn handle(&self, request: Value) -> BoxFuture<'_, Result<Value, JsString>> {
            Box::pin(async move {
                if request["type"] == json!("rpc_stream") {
                    Ok(json!({"type":"rpc_ready","ok":true,"instance":{"id":"gone"}}))
                } else {
                    Err("handler failed".into())
                }
            })
        }
        fn open_rpc_stream(&self, _id: &JsString, _callback: OnMessage) -> Option<Arc<dyn RpcStream>> {
            None
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Failure),
    )
    .await
    .unwrap();
    assert_eq!(
        send_ipc_request(
            &JsString::from(path.to_str().expect("utf-8 test path")),
            &json!({"type":"list"})
        )
        .await
        .unwrap(),
        json!({"type":"error","ok":false,"error":"handler failed"})
    );
    assert_eq!(
        send_ipc_request(
            &JsString::from(path.to_str().expect("utf-8 test path")),
            &json!({"type":"rpc_stream","instanceId":"gone"})
        )
        .await
        .unwrap(),
        json!({"type":"error","ok":false,"error":"Unknown instance: gone"})
    );
    let mut socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    socket.write_all(b"{\n").await.unwrap();
    let mut text = String::new();
    socket.read_to_string(&mut text).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        Value::String(pi_orchestrator::ipc::protocol::parse_request_line(&JsString::from("{")).unwrap_err())
    );
    server.close().await;
    let eof = dir.path().join("eof");
    let listener = tokio::net::UnixListener::bind(&eof).unwrap();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        stream.read_line(&mut request).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&request).unwrap(), json!({"type":"list"}));
        stream.get_mut().shutdown().await.unwrap();
    });
    assert_eq!(
        send_ipc_request(
            &JsString::from(eof.to_str().expect("utf-8 test path")),
            &json!({"type":"list"})
        )
        .await
        .unwrap_err(),
        format!(
            "Orchestrator socket closed before a response was received: {}",
            eof.display()
        )
    );
    task.await.unwrap();
}

#[tokio::test]
async fn approved_delta_drains_coalesced_handshake_and_all_complete_stream_requests() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler),
    )
    .await
    .unwrap();
    for prefix in ["", "\n  \n"] {
        let socket = tokio::net::UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        let payload = format!(
            "{prefix}{{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}}\n{{\"type\":\"get_state\",\"id\":\"one\"}}\n\n{{\"type\":\"abort\",\"id\":\"two\"}}\n"
        );
        write.write_all(payload.as_bytes()).await.unwrap();
        for expected in ["rpc_ready", "one", "two"] {
            line.clear();
            tokio::time::timeout(std::time::Duration::from_millis(200), reader.read_line(&mut line))
                .await
                .expect("complete coalesced frames must drain without another data event")
                .unwrap();
            let response: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(
                if expected == "rpc_ready" {
                    &response["type"]
                } else {
                    &response["id"]
                },
                &json!(expected)
            );
        }
    }
    server.close().await;
}
#[tokio::test]
async fn approved_delta_skips_blank_initial_lines_without_stalling_plain_request() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler),
    )
    .await
    .unwrap();
    let mut socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    socket.write_all(b"\n  \n{\"type\":\"list\"}\n").await.unwrap();
    let mut output = String::new();
    tokio::time::timeout(
        std::time::Duration::from_millis(200),
        socket.read_to_string(&mut output),
    )
    .await
    .expect("blank prefixes must not stall complete request")
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap()["type"],
        json!("list_result")
    );
    server.close().await;
}

#[tokio::test]
async fn pinned_ts_server_matches_native_coalesced_and_partial_frames_byte_for_byte() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orchestrator.sock");
    let mut child = peer(dir.path(), "server")
        .env_remove("PI_APPROVED_DELTA")
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    assert_eq!(ready, "ready\n");
    let expected = observe(&path).await;
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler),
    )
    .await
    .unwrap();
    let actual = observe(&path).await;
    assert_eq!(actual, expected);
    server.close().await;
    async fn observe(path: &std::path::Path) -> Vec<String> {
        let mut socket = tokio::net::UnixStream::connect(path).await.unwrap();
        socket
            .write_all(b"\n \n{\"type\":\"list\"}\n{\"type\":\"list\"}\n")
            .await
            .unwrap();
        let mut ordinary = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(1), socket.read_to_string(&mut ordinary))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ordinary, "{\"type\":\"list_result\",\"ok\":true,\"instances\":[]}\n");
        let socket = tokio::net::UnixStream::connect(path).await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let mut frames = vec![ordinary];
        write.write_all(b"\n  \n{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n{\"type\":\"get_state\",\"id\":\"one\"}\n\n{\"type\":\"abort\",\"id\":\"two\"}\n{\"type\":\"get_").await.unwrap();
        for _ in 0..3 {
            let mut line = String::new();
            tokio::time::timeout(std::time::Duration::from_secs(1), reader.read_line(&mut line))
                .await
                .expect("locked delta must drain complete prebuffer")
                .unwrap();
            frames.push(line);
        }
        let mut pending = String::new();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(40), reader.read_line(&mut pending))
                .await
                .is_err(),
            "partial frame must remain buffered"
        );
        // Keep the incomplete command across several reads before sending the next complete one.
        write.write_all(b"state\",").await.unwrap();
        write.write_all(&vec![b' '; 32 * 1024]).await.unwrap();
        write
            .write_all(b"\"id\":\"three\"}\n{\"type\":\"abort\",\"id\":\"four\"}\n")
            .await
            .unwrap();
        for _ in 0..2 {
            let mut line = String::new();
            tokio::time::timeout(std::time::Duration::from_secs(1), reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            frames.push(line);
        }
        assert_eq!(frames.len(), 6);
        frames
    }
}
