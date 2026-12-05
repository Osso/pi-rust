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
use tokio::io::AsyncWriteExt;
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
async fn ipc_close_unlinks_listener_but_keeps_established_stream() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(&JsString::from(path.to_str().unwrap()), Arc::new(Handler))
        .await
        .unwrap();
    let socket = tokio::net::UnixStream::connect(&path).await.unwrap();
    let mut socket = BufReader::new(socket);
    socket
        .get_mut()
        .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
        .await
        .unwrap();
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
    );
    server.close().await;
    assert!(!path.exists());
    assert_eq!(
        tokio::net::UnixStream::connect(&path).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    socket
        .get_mut()
        .write_all(b"{\"type\":\"get_state\",\"id\":\"post-close\"}\n")
        .await
        .unwrap();
    line.clear();
    tokio::time::timeout(std::time::Duration::from_secs(3), socket.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"response","command":"get_state","success":true,"id":"post-close"})
    );
}

#[tokio::test]
async fn ipc_parser_errors_are_exact_at_request_and_rpc_stream_boundaries() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = start_ipc_server(&JsString::from(path.to_str().unwrap()), Arc::new(Handler))
        .await
        .unwrap();
    for (frame, error) in [
        ("{}\n", "Invalid orchestrator request: missing string type"),
        ("[]\n", "Invalid orchestrator request: expected a JSON object"),
        (
            "{\n",
            "Invalid orchestrator request JSON: Expected property name or '}' in JSON at position 1 (line 1 column 2)",
        ),
    ] {
        let mut socket = BufReader::new(tokio::net::UnixStream::connect(&path).await.unwrap());
        socket.get_mut().write_all(frame.as_bytes()).await.unwrap();
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":"error","ok":false,"error":error})
        );
        assert_eq!(socket.read_line(&mut line).await.unwrap(), 0);
    }
    let mut socket = BufReader::new(tokio::net::UnixStream::connect(&path).await.unwrap());
    socket
        .get_mut()
        .write_all(
            b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n{}\n[]\n{\n{\"type\":\"get_state\",\"id\":\"ok\"}\n",
        )
        .await
        .unwrap();
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["type"],
        json!("rpc_ready")
    );
    for error in [
        "Invalid RPC command: missing string type",
        "Invalid RPC command: expected a JSON object",
        "Invalid RPC command JSON: Expected property name or '}' in JSON at position 1 (line 1 column 2)",
    ] {
        line.clear();
        socket.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":"error","ok":false,"error":error})
        );
    }
    line.clear();
    socket.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"response","command":"get_state","success":true,"id":"ok"})
    );
    server.close().await;
}

#[tokio::test]
async fn ipc_client_reports_connect_and_reset_errors() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let addr = JsString::from(path.to_str().unwrap());
    let request = json!({"type":"list"});
    assert_eq!(
        send_ipc_request(&addr, &request).await.unwrap_err(),
        format!("connect ENOENT {}", path.display())
    );
    std::fs::write(&path, "regular file").unwrap();
    assert_eq!(
        send_ipc_request(&addr, &request).await.unwrap_err(),
        format!("connect ECONNREFUSED {}", path.display())
    );
    std::fs::remove_file(&path).unwrap();
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = send_ipc_request(&addr, &request).await;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(result.unwrap_err(), format!("connect EACCES {}", path.display()));
    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        socket.readable().await.unwrap();
        drop(socket);
    };
    let (result, ()) = tokio::join!(send_ipc_request(&addr, &request), serve);
    assert_eq!(result.unwrap_err(), "read ECONNRESET");
}
