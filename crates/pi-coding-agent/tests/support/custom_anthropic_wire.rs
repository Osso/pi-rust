use super::*;
use pi_ai::request::SimpleStreamOptions;
use pi_js_compat::js_json::JsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

struct WireServer {
    url: String,
    thread: JoinHandle<Vec<Value>>,
}
impl WireServer {
    fn start(status: u16, body: String, truncated: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let mut requests = vec![];
            {
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(std::time::Instant::now() < deadline, "HTTP fixture request timed out");
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("HTTP fixture accept: {error}"),
                    }
                };
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                requests.push(read_request(&socket));
                let length = body.len() + if truncated { 50 } else { 0 };
                write!(socket, "HTTP/1.1 {status} Fixture\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n", if status == 200 { "text/event-stream" } else { "application/json" }).unwrap();
                socket.write_all(body.as_bytes()).unwrap();
                socket.flush().unwrap();
            }
            requests
        });
        Self { url, thread }
    }
}
fn read_request(socket: &TcpStream) -> Value {
    let mut reader = BufReader::new(socket);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut headers = serde_json::Map::new();
    let mut raw = first.clone();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        raw.push_str(&line);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("header");
        headers.insert(name.to_lowercase(), json!(value.trim()));
    }
    let length: usize = headers["content-length"].as_str().unwrap().parse().unwrap();
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).unwrap();
    raw.push_str(std::str::from_utf8(&bytes).unwrap());
    json!({"raw":raw,"request":first.trim(),"headers":headers,"body":serde_json::from_slice::<Value>(&bytes).unwrap()})
}
fn wire_events() -> Vec<Value> {
    vec![
        json!({"type":"message_start","message":{"id":"msg_fixture","type":"message","role":"assistant","model":"claude-opus-4-5","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello 😀"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"reason"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"signature_delta","signature":"sig"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"call_fixture","name":"Read","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ]
}
fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e))
        .collect()
}

#[tokio::test]
async fn native_wire_headers_body_and_sse_events() {
    for (key, oauth) in [("FAKE-api-key", false), ("sk-ant-oat-FAKE-token", true)] {
        let server = WireServer::start(200, sse(&wire_events()), false);
        let (provider, _) = provider(&json!({}), Arc::new(Mutex::new(vec![]))).await;
        let mut model = provider.models.as_ref().unwrap()[0].clone();
        model.base_url = Some(JsString::from(&server.url));
        let mut options = SimpleStreamOptions::default();
        options.stream.request.api_key = Some(key.into());
        options.stream.request.fetch = Some(pi_ai::http::default_fetch());
        options.reasoning = Some(pi_ai::types::ThinkingLevel::High);
        let context=serde_json::from_value(json!({"messages":[{"role":"user","content":"hello","timestamp":0}],"systemPrompt":"fixture system","tools":[{"name":"read","description":"read","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}]})).unwrap();
        let mut stream = stream_fixture(&provider, model, context, options);
        let mut events = vec![];
        while let Some(event) = tokio::time::timeout(Duration::from_secs(15), stream.next())
            .await
            .unwrap()
        {
            events.push(serde_json::to_value(event.unwrap()).unwrap());
        }
        let requests = server.thread.join().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["request"], "POST /v1/messages HTTP/1.1");
        let headers = request["headers"].as_object().unwrap();
        for absent in ["connection", "accept-encoding", "accept-language", "sec-fetch-mode"] {
            assert!(!headers.contains_key(absent), "{absent}: {headers:?}");
        }
        for (name, value) in [
            ("accept", "application/json"),
            ("content-type", "application/json"),
            ("anthropic-version", "2023-06-01"),
            ("anthropic-dangerous-direct-browser-access", "true"),
            ("x-stainless-runtime", "rust"),
            ("x-stainless-runtime-version", "unknown"),
            ("x-stainless-package-version", "0.91.1"),
            ("x-stainless-lang", "js"),
            ("x-stainless-helper-method", "stream"),
            ("x-stainless-retry-count", "0"),
            ("x-stainless-timeout", "600"),
        ] {
            assert_eq!(headers[name], value, "{name}");
        }
        let beta = "fine-grained-tool-streaming-2025-05-14,interleaved-thinking-2025-05-14";
        let mut system = Vec::new();
        if oauth {
            assert_eq!(headers["authorization"], format!("Bearer {key}"));
            assert!(!headers.contains_key("x-api-key"));
            assert_eq!(headers["user-agent"], "claude-cli/2.1.2 (external, cli)");
            assert_eq!(headers["x-app"], "cli");
            assert_eq!(
                headers["anthropic-beta"],
                format!("claude-code-20250219,oauth-2025-04-20,{beta}")
            );
            system.push(json!({"type":"text","text":"You are Claude Code, Anthropic's official CLI for Claude.","cache_control":{"type":"ephemeral"}}));
        } else {
            assert_eq!(headers["x-api-key"], key);
            assert!(!headers.contains_key("authorization"));
            assert_eq!(headers["user-agent"], "Anthropic/JS 0.91.1");
            assert_eq!(headers["anthropic-beta"], beta);
        }
        system.push(json!({"type":"text","text":"fixture system","cache_control":{"type":"ephemeral"}}));
        assert_eq!(
            request["body"],
            json!({"model":"claude-opus-4-5","messages":[{"role":"user","content":"hello"}],"max_tokens":21333,"stream":true,"system":system,"tools":[{"name":if oauth {"Read"} else {"read"},"description":"read","input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":[]}}],"thinking":{"type":"enabled","budget_tokens":20480}})
        );
        assert_eq!(
            events.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(),
            [
                "start",
                "text_start",
                "text_delta",
                "text_end",
                "thinking_start",
                "thinking_delta",
                "thinking_end",
                "toolcall_start",
                "toolcall_delta",
                "toolcall_delta",
                "toolcall_end",
                "done"
            ]
        );
        let done = events.last().unwrap();
        assert_eq!(done["reason"], "toolUse");
        assert_eq!(
            done["message"]["content"],
            json!([{"type":"text","text":"hello 😀"},{"type":"thinking","thinking":"reason","thinkingSignature":"sig"},{"type":"toolCall","id":"call_fixture","name":if oauth {"read"} else {"Read"},"arguments":{"path":"a"}}])
        );
        assert_eq!(done["message"]["usage"]["output"], 7);
        assert_eq!(
            serde_json::to_value(stream.result().await.unwrap()).unwrap(),
            done["message"]
        );
    }
}
