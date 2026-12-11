#![cfg(unix)]

//! Real isolated server workers and the frozen peer, in both transport directions.

#[path = "server_remote/grant_admin.rs"]
mod grant_admin;
#[path = "server_remote/tool_session_grants.rs"]
mod tool_session_grants;

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const TIMEOUT: Duration = Duration::from_secs(40);

#[path = "server_remote/turn_activity.rs"]
mod turn_activity;

#[path = "server_remote/move_eligibility.rs"]
mod move_eligibility;

#[path = "server_remote/remote_set_model.rs"]
mod remote_set_model;

#[path = "server_remote/spoke_relink.rs"]
mod spoke_relink;

#[path = "server_remote/control_commands.rs"]
mod control_commands;

#[path = "server_remote/hub_restart.rs"]
mod hub_restart;

struct ModelRequest {
    stream: TcpStream,
    body: Value,
}

async fn read_model_request(stream: TcpStream) -> Option<ModelRequest> {
    let mut reader = BufReader::new(stream);
    if reader.fill_buf().await.expect("read model socket").is_empty() {
        return None;
    }
    let mut content_length = None;
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).await.unwrap(),
            0,
            "EOF in model request headers"
        );
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; content_length.expect("request length")];
    reader
        .read_exact(&mut bytes)
        .await
        .expect("read complete model request body");
    Some(ModelRequest {
        stream: reader.into_inner(),
        body: serde_json::from_slice(&bytes).unwrap(),
    })
}

impl ModelRequest {
    async fn respond(mut self, text: Option<&str>, tool: &str, arguments: Value) {
        let delta = |delta: Value, reason: Value| json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":0,"model":"remote-model","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
        let mut chunks = vec![delta(json!({"role":"assistant"}), Value::Null)];
        if let Some(text) = text {
            chunks.push(delta(json!({"content":text}), Value::Null));
        }
        chunks.push(delta(json!({"tool_calls":[{"index":0,"id":"call-fixture","type":"function","function":{"name":tool,"arguments":arguments.to_string()}}]}), Value::Null));
        chunks.push(delta(json!({}), json!("tool_calls")));
        let mut body = chunks
            .into_iter()
            .map(|chunk| format!("data: {chunk}\n\n"))
            .collect::<String>();
        body.push_str("data: [DONE]\n\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        self.stream.write_all(response.as_bytes()).await.unwrap();
        self.stream.shutdown().await.unwrap();
    }
}

struct Model {
    endpoint: std::net::SocketAddr,
    requests: mpsc::UnboundedReceiver<ModelRequest>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Model {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let (send, requests) = mpsc::unbounded_channel();
        let (shutdown, mut stop) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = tokio::select! {
                    // Drain queued connections before shutdown so teardown cannot hide a truncated request.
                    biased;
                    accepted = listener.accept() => accepted.expect("accept model connection"),
                    _ = &mut stop => return,
                };
                if let Some(request) = read_model_request(stream).await
                    && send.send(request).is_err()
                {
                    return;
                }
            }
        });
        Self {
            endpoint,
            requests,
            shutdown,
            task,
        }
    }

    async fn next(&mut self) -> ModelRequest {
        tokio::time::timeout(TIMEOUT, self.requests.recv())
            .await
            .expect("model request timed out")
            .expect("model request")
    }

    async fn finish(self) -> Result<(), tokio::task::JoinError> {
        drop(self.shutdown);
        tokio::time::timeout(TIMEOUT, self.task)
            .await
            .expect("model listener did not stop")
    }
}

#[tokio::test]
async fn model_listener_serves_a_request_after_an_empty_connection() {
    let mut model = Model::new().await;
    drop(TcpStream::connect(model.endpoint).await.unwrap());
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client
        .write_all(b"POST / HTTP/1.1\r\nContent-Length: 13\r\n\r\n{\"turn\":\"ok\"}")
        .await
        .unwrap();
    assert_eq!(model.next().await.body, json!({"turn":"ok"}));
    model.finish().await.unwrap();
}

async fn assert_partial_model_request_fails(bytes: &[u8], expected: &str) {
    let model = Model::new().await;
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client.write_all(bytes).await.unwrap();
    client.shutdown().await.unwrap();
    let error = model.finish().await.expect_err("truncated request must fail teardown");
    assert!(error.is_panic() && error.to_string().contains(expected), "{error}");
}

#[tokio::test]
async fn model_listener_reports_partial_header_at_teardown() {
    assert_partial_model_request_fails(b"POST / HTTP/1.1\r\nContent-Len", "EOF in model request headers").await;
}

#[tokio::test]
async fn model_listener_reports_partial_body_at_teardown() {
    assert_partial_model_request_fails(
        b"POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}",
        "read complete model request body",
    )
    .await;
}
