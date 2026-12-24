use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use pi_ai::types::{AssistantContent, Context, Message, Tool};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

const MODEL: &str = "muse-spark-1.3";
const PROMPT: &str = "PI_TEST_SYSTEM. Call probe_echo once. Respond with only its exact output.";
const OUTPUT: &str = "KIWI-784631";
fn response(call: bool, name: &str) -> String {
    let item = if call {
        json!({"type":"function_call","id":"fc_echo","call_id":"echo7","name":format!("mcp__pi__{name}"),"arguments":"{}","status":"completed"})
    } else {
        json!({"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":OUTPUT,"annotations":[]}]})
    };
    let mut start = item.clone();
    start["status"] = json!("in_progress");
    let delta = if call {
        start["arguments"] = json!("");
        json!({"type":"response.function_call_arguments.delta","delta":"{}"})
    } else {
        start["content"] = json!([]);
        json!({"type":"response.output_text.delta","content_index":0,"delta":OUTPUT})
    };
    let frame = |status: &str, output: Value| json!({"id":"resp_test","model":MODEL,"object":"response","status":status,"output":output,"usage":{"input_tokens":100,"output_tokens":7,"total_tokens":107}});
    let events = [
        json!({"type":"response.created","response":frame("in_progress",json!([]))}),
        json!({"type":"response.output_item.added","item":start}),
        delta,
        json!({"type":"response.output_item.done","item":item}),
        json!({"type":"response.completed","response":frame("completed",json!([item]))}),
    ];
    events
        .into_iter()
        .enumerate()
        .map(|(i, mut event)| {
            event["sequence_number"] = json!(i + 1);
            event["output_index"] = json!(0);
            event["item_id"] = item["id"].clone();
            format!("data: {event}\n\n")
        })
        .collect()
}

async fn fake_meta() -> (String, mpsc::UnboundedReceiver<Value>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(socket),service_fn(move |req:Request<Incoming>|{
                let tx=tx.clone();
                async move{
                    let (mime,body)=if req.method()==hyper::Method::GET {
                        ("application/json",json!({"object":"list","data":[{"id":MODEL,"object":"model","metadata":{"muse-code":{"release_date":"2026-01-01","is_hidden":false,"limit":{"context":1000000,"output":4096}}}}]}).to_string())
                    }else{
                        let request:Value=serde_json::from_slice(&req.into_body().collect().await.unwrap().to_bytes()).unwrap();
                        let name=request["tools"][0]["tools"][0]["name"].as_str().unwrap_or_default().to_owned();
                        let input=request["input"].to_string();
                        let call=!name.is_empty()&&!input.contains(OUTPUT)&&!input.contains("Next user message");
                        tx.send(request).unwrap();
                        ("text/event-stream",response(call,&name))
                    };
                    Response::builder().header("content-type",mime).body(Full::<Bytes>::from(body))
                }
            })));
        }
    });
    (url, rx)
}

fn config(home: PathBuf) -> Config {
    Config {
        bin: "/opt/pi-tools/bin/muse".into(),
        home,
        ..Default::default()
    }
}

async fn round_trip(config: Config, mut rx: mpsc::UnboundedReceiver<Value>) {
    let cwd = tempfile::tempdir().unwrap();
    let bridge = Bridge::new(config);
    let mut opts = pi_ai::request::SimpleStreamOptions::default();
    opts.stream.cwd = Some(cwd.path().to_str().unwrap().into());
    opts.stream.session_id = Some("test-session".into());
    opts.reasoning = Some(pi_ai::types::ThinkingLevel::Low);
    let mut context = Context {
        system_prompt: Some(PROMPT.into()),
        // A hyphenated Pi tool name, like browser-cli.
        tools: Some(vec![Tool::new(
            "browser-cli",
            "Return a code",
            json!({"type":"object","properties":{}}),
        )]),
        messages: vec![serde_json::from_value(json!({"role":"user","content":"Get the code.","timestamp":1})).unwrap()],
    };
    let step = |cx: Context| bridge.stream(MODEL.to_owned(), cx, opts.clone());
    let first = step(context.clone()).result().await.unwrap();
    let Some(AssistantContent::ToolCall(call)) = first.content.last() else {
        panic!("expected Pi call: {}", serde_json::to_string(&first).unwrap())
    };
    assert_eq!(call.name, "browser-cli");
    {
        let body = rx.recv().await.unwrap();
        assert_eq!(body["instructions"], PROMPT);
        assert_eq!(body["reasoning"]["effort"], "low");
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        let namespace = &tools[0];
        assert_eq!(namespace["type"], "namespace");
        let functions = namespace["tools"].as_array().unwrap();
        assert_eq!(functions.len(), 1);
        let name = format!(
            "{}__{}",
            namespace["name"].as_str().unwrap(),
            functions[0]["name"].as_str().unwrap()
        );
        // Muse names the hyphenated tool with an underscore on the wire.
        assert_eq!(name, "mcp__pi__browser_cli");
        let developer = body["input"][0]["content"].as_str().unwrap();
        let sources = developer
            .split("<system-reminder")
            .skip(1)
            .map(|s| s.split_once('>').unwrap().0)
            .collect::<Vec<_>>();
        assert_eq!(sources, [" source=\"workspace-identity\""]);
        assert_eq!(body.to_string().matches("<system-reminder").count(), 1);
        assert_eq!(call.id, "echo7");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(rx.try_recv().is_err());
    }
    let result = serde_json::from_value(json!({
        "role":"toolResult", "toolCallId":call.id, "toolName":call.name,
        "content":[{"type":"text","text":OUTPUT}], "isError":false, "timestamp":2
    }))
    .unwrap();
    context.messages.extend([Message::Assistant(Box::new(first)), result]);
    let final_message = step(context.clone()).result().await.unwrap();
    assert!(
        matches!(final_message.content.last(),Some(AssistantContent::Text(t)) if t.text.to_utf8_lossy().trim()==OUTPUT),
        "{}",
        serde_json::to_string(&final_message).unwrap()
    );
    println!("{MODEL} probe_echo returned {OUTPUT}");
    {
        let next = rx.recv().await.unwrap();
        assert!(
            next["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["type"] == "function_call_output"
                    && i["call_id"] == "echo7"
                    && i.to_string().contains(OUTPUT)),
            "{next}"
        );
        context.messages.truncate(1);
        context.tools = None;
        let summary = step(context).result().await.unwrap();
        assert_eq!(summary.stop_reason, pi_ai::types::StopReason::Stop, "{summary:?}");
        let last = rx.recv().await.unwrap();
        assert!(last["tools"].is_null() || last["tools"] == json!([]), "{last}");
    }
}

async fn terminal_tool(config: Config, mut rx: mpsc::UnboundedReceiver<Value>) {
    let cwd = tempfile::tempdir().unwrap();
    let bridge = Bridge::new(config);
    let mut opts = SimpleStreamOptions::default();
    opts.stream.cwd = Some(cwd.path().to_str().unwrap().into());
    opts.stream.session_id = Some("terminal-session".into());
    let mut context = Context {
        system_prompt: Some("Finish this turn.".into()),
        tools: Some(vec![Tool::new(
            "end_turn",
            "Finish",
            json!({"type":"object","properties":{}}),
        )]),
        messages: vec![serde_json::from_value(json!({"role":"user","content":"Stop now.","timestamp":1})).unwrap()],
    };
    let first = bridge
        .stream(MODEL.into(), context.clone(), opts.clone())
        .result()
        .await
        .unwrap();
    assert!(matches!(first.content.last(),Some(AssistantContent::ToolCall(t)) if t.name=="end_turn"));
    rx.recv().await.unwrap();
    context.messages.push(Message::Assistant(Box::new(first)));
    context.messages.push(serde_json::from_value(json!({"role":"toolResult","toolCallId":"echo7","toolName":"end_turn","content":[{"type":"text","text":"Done"}],"isError":false,"timestamp":2})).unwrap());
    bridge.agent_end(&"terminal-session".into());
    assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.is_err());
    context
        .messages
        .push(serde_json::from_value(json!({"role":"user","content":"Next user message","timestamp":3})).unwrap());
    let answer = bridge.stream(MODEL.into(), context, opts).result().await.unwrap();
    let input = rx.recv().await.unwrap()["input"].to_string();
    assert!(input.contains("Next user message"), "{input}");
    assert!(input.contains("<conversation_history>") && input.contains("Stop now.") && input.contains("Done"));
    assert_eq!(answer.stop_reason, pi_ai::types::StopReason::Stop);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
#[ignore = "requires /opt/pi-tools/bin/muse 1.5.0"]
async fn muse_offline_real_serve() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".config/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("auth.json"),
        r#"{"schema_version":1,"providers":{"meta":{"api_key":"unused"}}}"#,
    )
    .unwrap();
    let (url, rx) = fake_meta().await;
    let mut cfg = config(home.path().into());
    cfg.endpoint = Some(url);
    let models = registration::catalog(&cfg, &cfg.home).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, MODEL);
    assert_eq!(models[0].max_tokens, 4096.0);
    tokio::time::timeout(Duration::from_secs(60), round_trip(cfg, rx))
        .await
        .unwrap();
    let (url, rx) = fake_meta().await;
    let mut cfg = config(home.path().into());
    cfg.endpoint = Some(url);
    tokio::time::timeout(Duration::from_secs(60), terminal_tool(cfg, rx))
        .await
        .unwrap();
}
