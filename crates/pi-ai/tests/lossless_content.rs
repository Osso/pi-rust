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

fn tool_description_stream(
    model: pi_ai::types::Model,
    context: pi_ai::types::Context,
    options: pi_ai::request::StreamOptions,
) -> pi_ai::utils::event_stream::AssistantMessageEventStream {
    use pi_ai::api::*;
    match model.api.as_str() {
        "anthropic-messages" => anthropic_messages::stream(model, context, options),
        "openai-completions" => openai_completions::stream(model, context, options),
        "openai-responses" => openai_responses::stream(model, context, options),
        "openai-codex-responses" => openai_codex_responses::stream(
            model,
            context,
            openai_codex_responses::OpenAICodexResponsesOptions::from_stream_options(options).unwrap(),
        ),
        "google-generative-ai" => google_generative_ai::stream(model, context, options),
        "google-vertex" => google_vertex::stream(model, context, options),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn retained_chat_request_bodies_preserve_tool_description_but_omit_metadata() {
    use pi_js_compat::js_json::JsValue;
    let fixture = r#"{"messages":[{"role":"user","content":"hi","timestamp":0}],"tools":[{"name":"lookup","label":"Lookup","description":"human\ud800text\udfff","parameters":{"type":"object","properties":{}},"executionMode":"sequential"}]}"#;
    let expected = [104, 117, 109, 97, 110, 0xd800, 116, 101, 120, 116, 0xdfff];
    let context: pi_ai::types::Context = serde_json::from_str(fixture).unwrap();
    for (api, provider) in [
        ("anthropic-messages", "anthropic"),
        ("openai-completions", "openai"),
        ("openai-responses", "openai"),
        ("openai-codex-responses", "openai-codex"),
        ("google-generative-ai", "google"),
        ("google-vertex", "google-vertex"),
    ] {
        let fetch = std::sync::Arc::new(CaptureRequest::default());
        let mut options = pi_ai::request::StreamOptions::default();
        options.request.api_key = Some(if api == "openai-codex-responses" {
            let payload =
                pi_js_compat::base64::btoa(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acc_test"}}"#);
            format!(
                "header.{}.signature",
                payload.trim_end_matches('=').replace('+', "-").replace('/', "_")
            )
            .into()
        } else {
            "key".into()
        });
        options.request.fetch = Some(fetch.clone());
        options.request.max_retries = Some(0.0);
        options.transport = Some(pi_ai::types::Transport::Sse);
        let result = tool_description_stream(prompt_cache_probe(api, provider), context.clone(), options)
            .result()
            .await
            .unwrap();
        let requests = fetch.0.lock().unwrap();
        assert_eq!(requests.len(), 1, "{api}: {:?}", result.error_message);
        let request = &requests[0];
        let bytes = request.body.as_ref().unwrap();
        let decoded = if request
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("content-encoding") && value == "zstd")
        {
            zstd::stream::decode_all(bytes.as_slice()).unwrap()
        } else {
            bytes.clone()
        };
        let body = parse_lossless(std::str::from_utf8(&decoded).unwrap()).unwrap();
        let tool: &JsValue = match api {
            "openai-completions" => &body["tools"][0]["function"],
            "google-generative-ai" | "google-vertex" => &body["tools"][0]["functionDeclarations"][0],
            _ => &body["tools"][0],
        };
        assert_eq!(tool["description"].as_string().unwrap().units(), expected, "{api}");
        assert!(tool.get("label").is_none(), "{api}");
        assert!(tool.get("executionMode").is_none(), "{api}");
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

#[tokio::test]
async fn explicit_chat_image_payloads_omit_unknown_image_properties() {
    use pi_ai::types::{Context, Modality};
    let context: Context = serde_json::from_str(r#"{"messages":[{"role":"user","content":[{"type":"image","data":"AA==","mimeType":"image/png","privateImageProperty":{"nested":"\ud800"}}],"timestamp":0}]}"#).unwrap();
    for (api, provider) in [
        ("anthropic-messages", "anthropic"),
        ("openai-completions", "openai"),
        ("openai-responses", "openai"),
        ("openai-codex-responses", "openai-codex"),
        ("google-generative-ai", "google"),
        ("google-vertex", "google-vertex"),
    ] {
        let fetch = std::sync::Arc::new(CaptureRequest::default());
        let mut model = prompt_cache_probe(api, provider);
        model.input.push(Modality::Image);
        let mut options = prompt_cache_options(fetch.clone());
        options.session_id = Some("image-test".into());
        if api == "openai-codex-responses" {
            let payload =
                pi_js_compat::base64::btoa(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acc_test"}}"#);
            options.request.api_key = Some(
                format!(
                    "header.{}.signature",
                    payload.trim_end_matches('=').replace('+', "-").replace('/', "_")
                )
                .into(),
            );
            options.transport = Some(pi_ai::types::Transport::Sse);
        }
        let result = tool_description_stream(model, context.clone(), options)
            .result()
            .await
            .unwrap();
        let requests = fetch.0.lock().unwrap();
        assert_eq!(requests.len(), 1, "{api}: {:?}", result.error_message);
        let request = &requests[0];
        let bytes = request.body.as_ref().unwrap();
        let decoded = if request
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("content-encoding") && value == "zstd")
        {
            zstd::stream::decode_all(bytes.as_slice()).unwrap()
        } else {
            bytes.clone()
        };
        let body = std::str::from_utf8(&decoded).unwrap();
        assert!(body.contains("AA=="), "{api}: {body}");
        assert!(body.contains("image/png"), "{api}: {body}");
        assert!(!body.contains("privateImageProperty"), "{api}: {body}");
        assert!(!body.contains("nested"), "{api}: {body}");
    }
}
