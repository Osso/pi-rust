use pi_js_compat::js_json::parse_lossless;

#[test]
fn system_prompt_round_trip_keeps_extension_injected_utf16() {
    let source = r#"{"systemPrompt":"policy\ud800","messages":[]}"#;
    let context: pi_ai::types::Context = serde_json::from_str(source).unwrap();
    let output = serde_json::to_string(&context).unwrap();
    assert_eq!(parse_lossless(&output).unwrap(), parse_lossless(source).unwrap());
}

#[test]
fn provider_native_context_round_trip_keeps_utf16() {
    let source = r#"{"provider":"openai","api":"openai-responses","format":"openai.responses.input","value":[{"text":"\ud800","\udfff":null}]}"#;
    let native: pi_ai::types::ProviderNativeContext = serde_json::from_str(source).unwrap();
    assert_eq!(
        parse_lossless(serde_json::to_string(&native).unwrap()).unwrap(),
        parse_lossless(source).unwrap()
    );
}

#[test]
fn tool_arguments_round_trip_arbitrary_utf16_keys_and_values() {
    let source =
        r#"{"type":"toolCall","id":"call","name":"probe","arguments":{"\ud800":["\udfff",{"name":"\ud800"}]}}"#;
    let call: pi_ai::types::ToolCall = serde_json::from_str(source).unwrap();
    let output = serde_json::to_string(&call).unwrap();
    assert_eq!(parse_lossless(&output).unwrap(), parse_lossless(source).unwrap());
}

#[derive(Default)]
struct CaptureRequest(std::sync::Mutex<Vec<pi_ai::request::HttpRequest>>);
impl pi_ai::request::Fetch for CaptureRequest {
    fn fetch(
        &self,
        request: pi_ai::request::HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> pi_ai::request::BoxFuture<'_, Result<pi_ai::request::HttpResponse, pi_ai::request::CallbackError>> {
        self.0.lock().unwrap().push(request);
        Box::pin(async { Err(pi_ai::request::CallbackError::new("captured request")) })
    }
}

#[test]
fn user_and_thinking_content_round_trip_lone_surrogate_units() {
    for source in [
        r#"{"role":"user","content":"\ud800","timestamp":1}"#,
        r#"{"role":"assistant","content":[{"type":"thinking","thinking":"\udfff"}],"api":"probe","provider":"probe","model":"probe","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1}"#,
    ] {
        let message: pi_ai::types::Message = serde_json::from_str(source).unwrap();
        assert_eq!(
            parse_lossless(serde_json::to_string(&message).unwrap()).unwrap(),
            parse_lossless(source).unwrap()
        );
    }
}

struct SseBody(Option<Vec<u8>>);
impl pi_ai::request::HttpBody for SseBody {
    fn next_chunk(&mut self) -> pi_ai::request::BoxFuture<'_, Option<Result<Vec<u8>, pi_ai::request::CallbackError>>> {
        let chunk = self.0.take();
        Box::pin(async move { chunk.map(Ok) })
    }
}
#[tokio::test]
async fn anthropic_sse_retains_text_thinking_and_native_utf16_argument_fragments() {
    use pi_ai::types::{AssistantContent, Context, Model, StopReason};
    let model: Model = serde_json::from_value(serde_json::json!({
        "id":"probe", "name":"probe", "api":"anthropic-messages", "provider":"anthropic", "baseUrl":"https://provider.invalid/v1", "reasoning":true, "input":["text"],
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}, "contextWindow":10000, "maxTokens":1000
    })).unwrap();
    let events = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"model\":\"probe\",\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
        r#"event: content_block_start
 data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

 event: content_block_delta
 data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"\ud800"}}

 event: content_block_stop
 data: {"type":"content_block_stop","index":0}

 event: content_block_start
 data: {"type":"content_block_start","index":1,"content_block":{"type":"thinking","thinking":""}}

 event: content_block_delta
 data: {"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"\udfff"}}

 event: content_block_delta
 data: {"type":"content_block_delta","index":1,"delta":{"type":"signature_delta","signature":"sig"}}

 event: content_block_stop
 data: {"type":"content_block_stop","index":1}

 event: content_block_start
 data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"call","name":"probe","input":{}}}

 event: content_block_delta
 data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"name\":\"\ud800\"}"}}

 event: content_block_stop
 data: {"type":"content_block_stop","index":2}

 event: message_delta
 data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":1}}

 event: message_stop
 data: {"type":"message_stop"}

"#
    );
    let events = events.replace("\n ", "\n");
    let mut options = pi_ai::request::StreamOptions::default();
    options.request.api_key = Some("test".into());
    options.request.fetch = Some(std::sync::Arc::new(OwnedSse(events)));
    options.request.max_retries = Some(0.0);
    let mut stream = pi_ai::api::anthropic_messages::stream(
        model,
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        options,
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while stream.next().await.is_some() {}
    })
    .await
    .unwrap();
    let result = stream.result().await.unwrap();
    assert_eq!(result.stop_reason, StopReason::ToolUse, "{:?}", result.error_message);
    assert!(matches!(&result.content[0], AssistantContent::Text(text) if text.text.units() == [0xd800]));
    assert!(matches!(&result.content[1], AssistantContent::Thinking(text) if text.thinking.units() == [0xdfff]));
    let AssistantContent::ToolCall(call) = &result.content[2] else {
        panic!("tool call missing")
    };
    assert_eq!(
        call.arguments.get("name").unwrap().as_string().unwrap().units(),
        &[0xd800]
    );
}

struct OwnedSse(String);
impl pi_ai::request::Fetch for OwnedSse {
    fn fetch(
        &self,
        _: pi_ai::request::HttpRequest,
        _: Option<pi_js_compat::abort::AbortSignal>,
    ) -> pi_ai::request::BoxFuture<'_, Result<pi_ai::request::HttpResponse, pi_ai::request::CallbackError>> {
        let bytes = self.0.as_bytes().to_vec();
        Box::pin(async {
            Ok(pi_ai::request::HttpResponse {
                status: 200,
                status_text: "OK".into(),
                headers: vec![],
                body: Box::new(SseBody(Some(bytes))),
            })
        })
    }
}

fn prompt_cache_probe(api: &str, provider: &str) -> pi_ai::types::Model {
    serde_json::from_value(serde_json::json!({
        "id":"probe", "name":"probe", "api":api, "provider":provider, "baseUrl":"https://provider.invalid/v1", "reasoning":false, "input":["text"],
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}, "contextWindow":10000, "maxTokens":1000
    }))
    .unwrap()
}

fn unmatched_prompt_cache_key() -> pi_js_compat::js_json::JsString {
    use pi_js_compat::js_json::JsString;
    JsString::from_utf16(vec![0xd800])
        + JsString::from("a".repeat(62))
        + JsString::from_utf16(vec![0xd83d, 0xde00, 0xdc00])
}

fn prompt_cache_options(fetch: std::sync::Arc<CaptureRequest>) -> pi_ai::request::StreamOptions {
    let mut options = pi_ai::request::StreamOptions::default();
    options.request.fetch = Some(fetch);
    options.request.api_key = Some("test".into());
    options.request.max_retries = Some(0.0);
    options.session_id = Some(unmatched_prompt_cache_key());
    options
}

fn empty_context() -> pi_ai::types::Context {
    pi_ai::types::Context {
        system_prompt: None,
        messages: vec![],
        tools: None,
    }
}

// Frozen openai-responses.ts:200-204 also sends the session ID as a header, whose
// ByteString conversion rejects the unmatched unit before fetch.
#[tokio::test]
async fn openai_unmatched_session_id_is_rejected_at_header_boundary() {
    let fetch = std::sync::Arc::new(CaptureRequest::default());
    let mut stream = pi_ai::api::openai_responses::stream(
        prompt_cache_probe("openai-responses", "openai"),
        empty_context(),
        prompt_cache_options(fetch.clone()),
    );
    while stream.next().await.is_some() {}
    let output = stream.result().await.unwrap();
    assert_eq!(output.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(
        output.error_message.unwrap(),
        "Cannot convert argument to a ByteString because the character at index 0 has a value of 55296 which is greater than 255."
    );
    assert!(fetch.0.lock().unwrap().is_empty());
}
