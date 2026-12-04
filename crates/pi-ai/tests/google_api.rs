//! Behavioral tests for the Google adapters that the differential oracle cannot cover.

#[path = "support/google_fetch.rs"]
mod google_fetch;
#[path = "support/sdk_error_http.rs"]
pub(super) mod sdk_error_http;

use std::sync::Arc;
use std::time::Duration;

use google_fetch::{RecordingFetch, ScriptedResponse};
use pi_ai::api::google_client::{GoogleClient, GoogleStream};
use pi_ai::api::google_generative_ai::{
    google_generative_ai_api, stream as gemini_stream, stream_simple as gemini_stream_simple,
};
use pi_ai::api::google_shared::GoogleRequestError;
use pi_ai::api::google_vertex::{google_vertex_api, stream as vertex_stream, stream_simple as vertex_stream_simple};
use pi_ai::request::{
    BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, ProviderRequestOptions, ProviderStreams,
    SimpleStreamOptions, StreamOptions,
};
use pi_ai::types::{Context, Model};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_js_compat::abort::{AbortController, AbortSignal};
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::Verifier;
use serde_json::{Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn gemini_model(id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id, "name": id, "api": "google-generative-ai", "provider": "google",
        "baseUrl": "https://generativelanguage.googleapis.com/v1beta",
        "reasoning": true,
        "input": ["text", "image"],
        "cost": {"input": 0.3, "output": 2.5, "cacheRead": 0.03, "cacheWrite": 0.0},
        "contextWindow": 1048576, "maxTokens": 65536
    }))
    .expect("gemini model")
}

fn vertex_model(id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id, "name": id, "api": "google-vertex", "provider": "google-vertex",
        "baseUrl": "https://{location}-aiplatform.googleapis.com",
        "reasoning": true,
        "input": ["text", "image"],
        "cost": {"input": 0.3, "output": 2.5, "cacheRead": 0.03, "cacheWrite": 0.0},
        "contextWindow": 1048576, "maxTokens": 65536
    }))
    .expect("vertex model")
}

fn context() -> Context {
    Context {
        system_prompt: None,
        messages: vec![pi_ai::types::Message::User(pi_ai::types::UserMessage {
            role: Default::default(),
            content: pi_ai::types::UserContent::Text(("hello".to_owned()).into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        })],
        tools: None,
    }
}

async fn collect(mut stream: AssistantMessageEventStream) -> pi_ai::types::AssistantMessage {
    while stream.next().await.is_some() {}
    stream.result().await.expect("stream result")
}

struct DelayedFetch {
    inner: Arc<RecordingFetch>,
    header_delay: Duration,
    body_delay: Duration,
}

impl Fetch for DelayedFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let inner = Arc::clone(&self.inner);
        let header_delay = self.header_delay;
        let body_delay = self.body_delay;
        Box::pin(async move {
            let headers = tokio::time::sleep(header_delay);
            tokio::pin!(headers);
            if let Some(signal) = signal.as_ref() {
                tokio::select! {
                    _ = &mut headers => {}
                    _ = signal.wait() => return Err(CallbackError::new("This operation was aborted")),
                }
            } else {
                headers.await;
            }
            let mut response = inner.fetch(request, signal.clone()).await?;
            response.body = Box::new(DelayedBody {
                inner: response.body,
                delay: body_delay,
                signal,
            });
            Ok(response)
        })
    }
}

struct DelayedBody {
    inner: Box<dyn HttpBody>,
    delay: Duration,
    signal: Option<AbortSignal>,
}

impl HttpBody for DelayedBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        let inner = &mut self.inner;
        let delay = self.delay;
        let signal = self.signal.clone();
        Box::pin(async move {
            let body_delay = tokio::time::sleep(delay);
            tokio::pin!(body_delay);
            if let Some(signal) = signal.as_ref() {
                tokio::select! {
                    _ = &mut body_delay => {}
                    _ = signal.wait() => return Some(Err(CallbackError::new("This operation was aborted"))),
                }
            } else {
                body_delay.await;
            }
            inner.next_chunk().await
        })
    }
}

async fn collect_timed_google_stream(
    api: &str,
    header_delay: Duration,
    body_delay: Duration,
    signal: Option<AbortSignal>,
) -> pi_ai::types::AssistantMessage {
    let inner = RecordingFetch::new(vec![ScriptedResponse::sse(&[
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"late\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    ])]);
    let fetch: Arc<dyn Fetch> = Arc::new(DelayedFetch {
        inner,
        header_delay,
        body_delay,
    });
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("test-key".to_owned()).into()),
            fetch: Some(fetch),
            timeout_ms: Some(40.0),
            signal,
            ..Default::default()
        },
        ..Default::default()
    };
    let stream = if api == "google-vertex" {
        vertex_stream(vertex_model("gemini-2.5-flash"), context(), options)
    } else {
        gemini_stream(gemini_model("gemini-2.5-flash"), context(), options)
    };
    collect(stream).await
}

fn base64url_decode(text: &str) -> Vec<u8> {
    let mut bits = Vec::new();
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => continue,
        };
        bits.push(value);
    }
    let mut bytes = Vec::new();
    for chunk in bits.chunks(4) {
        let mut buffer = 0_u32;
        for (index, value) in chunk.iter().enumerate() {
            buffer |= u32::from(*value) << (18 - index * 6);
        }
        bytes.push((buffer >> 16) as u8);
        if chunk.len() > 2 {
            bytes.push((buffer >> 8) as u8);
        }
        if chunk.len() > 3 {
            bytes.push(buffer as u8);
        }
    }
    bytes
}

fn token_response() -> ScriptedResponse {
    ScriptedResponse::json(
        200,
        r#"{"access_token":"test-token","expires_in":3600,"token_type":"Bearer"}"#,
    )
}

fn text_stream() -> ScriptedResponse {
    ScriptedResponse::sse(&[
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    ])
}

fn vertex_options(env: Value, max_retries: Option<f64>, fetch: Arc<dyn pi_ai::request::Fetch>) -> StreamOptions {
    StreamOptions {
        request: ProviderRequestOptions {
            fetch: Some(fetch),
            max_retries,
            env: Some(
                env.as_object()
                    .expect("env object")
                    .iter()
                    .map(|(key, value)| {
                        (
                            key.clone(),
                            pi_js_compat::js_json::JsString::from(value.as_str().unwrap_or_default()),
                        )
                    })
                    .collect(),
            ),
            ..Default::default()
        },
        extra: [
            ("project".to_owned(), json!("test-project")),
            ("location".to_owned(), json!("us-central1")),
        ]
        .into_iter()
        .collect(),
        ..Default::default()
    }
}

#[tokio::test]
async fn gemini_caller_null_header_suppresses_model_default_case_insensitively() {
    let mut model = gemini_model("gemini-3-flash-preview");
    model.headers = Some(indexmap::IndexMap::from([("X-Trace-Id".to_owned(), "model".into())]));
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let headers = indexmap::IndexMap::from([("x-trace-id".to_owned(), None)]);
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some("fake-key".into()),
                fetch: Some(fetch.clone()),
                headers: Some(headers),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };

    collect(gemini_stream_simple(model, context(), options).expect("stream acquisition")).await;

    let request = &fetch.requests()[0];
    assert!(
        !request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-trace-id"))
    );
}

#[tokio::test]
async fn gemini_stream_simple_without_an_api_key_rejects_acquisition() {
    let Err(error) = gemini_stream_simple(
        gemini_model("gemini-2.5-flash"),
        context(),
        SimpleStreamOptions::default(),
    ) else {
        panic!("direct streamSimple must reject before returning a stream");
    };
    assert_eq!(error.message, "No API key for provider: google");
}

#[tokio::test]
async fn vertex_stream_simple_without_project_or_env_reports_the_typescript_message() {
    let message = collect(vertex_stream_simple(
        vertex_model("gemini-3-flash-preview"),
        context(),
        SimpleStreamOptions::default(),
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from(
            "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options."
        ))
    );
}

async fn vertex_simple_thinking_config(model_id: &str, reasoning: Option<pi_ai::types::ThinkingLevel>) -> Value {
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some("fake-key".into()),
                fetch: Some(fetch.clone()),
                ..Default::default()
            },
            ..Default::default()
        },
        reasoning,
        ..Default::default()
    };
    let message = collect(vertex_stream_simple(vertex_model(model_id), context(), options)).await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Stop, "{message:?}");
    let body: Value = serde_json::from_slice(fetch.requests()[0].body.as_deref().expect("body")).expect("json body");
    body["generationConfig"]["thinkingConfig"].clone()
}

#[tokio::test]
async fn vertex_gemini4_sends_supported_thinking_levels_never_a_budget() {
    use pi_ai::types::ThinkingLevel;
    // Vertex rejects thinkingBudget and MINIMAL for Gemini 4 (verified live 2026-12-04).
    assert_eq!(
        vertex_simple_thinking_config("gemini-4-neon", None).await,
        json!({"thinkingLevel": "LOW"})
    );
    for (reasoning, level) in [
        (ThinkingLevel::Minimal, "LOW"),
        (ThinkingLevel::Low, "LOW"),
        (ThinkingLevel::Medium, "MEDIUM"),
        (ThinkingLevel::High, "HIGH"),
    ] {
        assert_eq!(
            vertex_simple_thinking_config("gemini-4-neon", Some(reasoning)).await,
            json!({"includeThoughts": true, "thinkingLevel": level}),
            "{reasoning:?}"
        );
    }
    // Gemini 2.5 keeps budget-based thinking.
    assert_eq!(
        vertex_simple_thinking_config("gemini-2.5-flash", None).await,
        json!({"thinkingBudget": 0})
    );
}

#[tokio::test]
async fn lazy_api_wrappers_expose_the_provider_streams_contract() {
    let gemini = google_generative_ai_api();
    let message = collect(
        gemini
            .stream(gemini_model("gemini-2.5-flash"), context(), StreamOptions::default())
            .expect("acquisition"),
    )
    .await;
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from(
            "No API key for provider: google"
        ))
    );

    let vertex = google_vertex_api();
    let message = collect(
        vertex
            .stream(
                vertex_model("gemini-3-flash-preview"),
                context(),
                StreamOptions::default(),
            )
            .expect("acquisition"),
    )
    .await;
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from(
            "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options."
        ))
    );
}

#[tokio::test]
async fn service_account_tokens_are_signed_rs256_with_the_google_claims() {
    let credentials = format!("{FIXTURES}/service-account.json");
    let fetch = RecordingFetch::new(vec![token_response(), text_stream()]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        None,
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Stop, "{message:?}");

    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    let body = String::from_utf8(requests[0].body.clone().expect("token body")).expect("utf8");
    assert!(body.starts_with("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="));
    let assertion = body
        .split('&')
        .find_map(|pair| pair.strip_prefix("assertion="))
        .expect("assertion");
    let mut parts = assertion.split('.');
    let header: Value = serde_json::from_slice(&base64url_decode(parts.next().unwrap())).expect("header");
    let claims: Value = serde_json::from_slice(&base64url_decode(parts.next().unwrap())).expect("claims");
    let signature = base64url_decode(parts.next().unwrap());
    assert_eq!(header, json!({"alg": "RS256"}));
    assert_eq!(claims["iss"], "test@test-project.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], "https://www.googleapis.com/auth/cloud-platform");
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    assert_eq!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(), 3600);

    let private_key = std::fs::read_to_string(format!("{FIXTURES}/service-account-key.pem")).expect("key");
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(&private_key).expect("private key");
    let verifying_key = VerifyingKey::<rsa::sha2::Sha256>::new(key.to_public_key());
    let signing_input = assertion.rsplit_once('.').expect("signature").0;
    verifying_key
        .verify(
            signing_input.as_bytes(),
            &Signature::try_from(signature.as_slice()).expect("signature"),
        )
        .expect("RS256 signature verifies");

    assert_eq!(requests[0].url, "https://oauth2.googleapis.com/token");
    assert_eq!(
        requests[1].headers.iter().find(|(name, _)| name == "authorization"),
        Some(&("authorization".to_owned(), "Bearer test-token".to_owned()))
    );
}

#[tokio::test]
async fn authorized_user_tokens_use_the_refresh_token_grant() {
    let credentials = format!("{FIXTURES}/authorized-user-form-encoding.json");
    let fetch = RecordingFetch::new(vec![token_response(), text_stream()]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        None,
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Stop, "{message:?}");

    let body = String::from_utf8(fetch.requests()[0].body.clone().expect("token body")).expect("utf8");
    assert_eq!(
        body,
        "refresh_token=Az09+*_-.%7E%21%2B%27%28%29%2F%25%26%3D%C3%A9%F0%9F%98%80&client_id=id&client_secret=since+%2B%7E%3A*%27%C3%B1%F0%9F%9A%80&grant_type=refresh_token"
    );
    assert_eq!(
        fetch.requests()[0].headers,
        vec![
            ("accept".to_owned(), "*/*".to_owned()),
            (
                "content-type".to_owned(),
                "application/x-www-form-urlencoded;charset=UTF-8".to_owned()
            )
        ]
    );
}

struct TokenLoopbackFetch(String);

impl Fetch for TokenLoopbackFetch {
    fn fetch(
        &self,
        mut request: HttpRequest,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        assert_eq!(request.url, "https://oauth2.googleapis.com/token");
        request.url = format!("{}/token", self.0);
        Box::pin(async move { pi_ai::http::default_fetch().fetch(request, signal).await })
    }
}

#[tokio::test]
async fn sdk_error_text_vertex_refresh_uses_the_oauth_error_unless_reauth_is_required() {
    let cases = [
        (
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
            "invalid_grant",
        ),
        (
            r#"{ "error":"invalid_grant", "error_description":"reauth required", "error_subtype":"invalid_rapt" }"#,
            r#"{"error":"invalid_grant","error_description":"reauth required","error_subtype":"invalid_rapt"}"#,
        ),
        (
            r#"{"error":"invalid_request","error_description":"reauth required"}"#,
            "invalid_request",
        ),
    ];
    let credentials = format!("{FIXTURES}/authorized-user.json");
    for (body, expected) in cases {
        let (base_url, server) =
            sdk_error_http::serve_error_once("400 Bad Request", &[("content-type", "application/json")], body).await;
        let options = vertex_options(
            json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
            None,
            Arc::new(TokenLoopbackFetch(base_url)),
        );
        let message = collect(vertex_stream(
            vertex_model("gemini-3-flash-preview"),
            context(),
            options,
        ))
        .await;
        server.await.expect("OAuth error server");
        assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
        assert_eq!(message.error_message, Some(expected.into()));
    }
}

#[tokio::test]
async fn vertex_does_not_add_provider_retries_after_token_authentication() {
    let credentials = format!("{FIXTURES}/service-account.json");
    let fetch = RecordingFetch::new(vec![
        token_response(),
        ScriptedResponse::json(500, r#"{"error":{"message":"boom"}}"#).with_header("retry-after", "0.001"),
        text_stream(),
    ]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        Some(1.0),
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error, "{message:?}");
    assert_eq!(
        message.error_message.as_ref().unwrap(),
        r#"{"error":{"message":"boom"}}"#
    );
    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, "https://oauth2.googleapis.com/token");
    assert!(requests[1].url.contains(":streamGenerateContent"));
}

#[tokio::test]
async fn vertex_transport_failures_are_not_retried() {
    let fetch = RecordingFetch::new(vec![ScriptedResponse::throw("TypeError", "fetch failed")]);
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("AIzaSyRealKey".to_owned()).into()),
            fetch: Some(fetch.clone()),
            max_retries: Some(2.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("fetch failed"))
    );
    assert_eq!(fetch.requests().len(), 1);
}

#[tokio::test]
async fn aborted_vertex_streams_report_an_aborted_message() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let fetch = RecordingFetch::with_abort_after_chunks(
        vec![ScriptedResponse::sse(&[
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" more\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        ])],
        1,
        signal_controller.clone(),
    );
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("AIzaSyRealKey".to_owned()).into()),
            fetch: Some(fetch),
            signal: Some(signal),
            ..Default::default()
        },
        ..Default::default()
    };
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Aborted);
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("This operation was aborted"))
    );
}

#[tokio::test(start_paused = true)]
async fn google_timeout_covers_response_headers_but_not_stream_body() {
    for api in ["google-generative-ai", "google-vertex"] {
        let timed_out = collect_timed_google_stream(api, Duration::from_millis(300), Duration::ZERO, None).await;
        assert_eq!(timed_out.stop_reason, pi_ai::types::StopReason::Error);
        assert!(
            timed_out
                .error_message
                .as_ref()
                .expect("timeout message")
                .to_utf8()
                .expect("valid timeout text")
                .contains("timed out after 40ms")
        );
        assert!(timed_out.content.is_empty());

        let completed = collect_timed_google_stream(api, Duration::ZERO, Duration::from_millis(120), None).await;
        assert_eq!(completed.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(
            serde_json::to_value(completed).unwrap()["content"],
            json!([{"type":"text","text":"late"}])
        );

        let controller = AbortController::new();
        let abort_controller = controller.clone();
        let abort_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            abort_controller.abort(None);
        });
        let aborted = collect_timed_google_stream(
            api,
            Duration::ZERO,
            Duration::from_millis(120),
            Some(controller.signal()),
        )
        .await;
        abort_task.await.expect("abort task");
        assert_eq!(aborted.stop_reason, pi_ai::types::StopReason::Aborted);
        assert!(aborted.content.is_empty());
    }
}

#[tokio::test]
async fn gemini_payload_hook_generation_and_tool_restrictions_reach_the_wire() {
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let on_payload: pi_ai::request::OnPayload = Arc::new(|mut payload: pi_js_compat::js_json::JsValue, _| {
        Box::pin(async move {
            let config = payload.get_mut("config").expect("config");
            let pi_js_compat::js_json::JsValue::Object(config) = config else {
                panic!("config object")
            };
            config.insert("topP".into(), json!(0.8).into());
            config.insert(
                "toolConfig".into(),
                json!({"functionCallingConfig": {"mode": "ANY", "allowedFunctionNames": ["read"]}}).into(),
            );
            Ok(Some(payload))
        })
    });
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("fake-key".into()),
            fetch: Some(fetch.clone()),
            on_payload: Some(on_payload),
            ..Default::default()
        },
        ..Default::default()
    };

    collect(gemini_stream(
        gemini_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;

    let body: Value = serde_json::from_slice(fetch.requests()[0].body.as_deref().expect("body")).expect("json body");
    assert_eq!(body["generationConfig"]["topP"], json!(0.8));
    assert_eq!(
        body["toolConfig"],
        json!({"functionCallingConfig": {"allowedFunctionNames": ["read"], "mode": "ANY"}})
    );
}

#[tokio::test]
async fn gemini_non_json_error_body_with_json_content_type_reports_the_parse_error() {
    let fetch = RecordingFetch::new(vec![ScriptedResponse::json(502, "Bad Gateway")]);
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("fake-key".into()),
            fetch: Some(fetch),
            max_retries: Some(0.0),
            ..Default::default()
        },
        ..Default::default()
    };

    let message = collect(gemini_stream(
        gemini_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;

    assert_eq!(
        message.error_message,
        Some(pi_js_compat::js_json::JsString::from(
            "Unexpected token 'B', \"Bad Gateway\" is not valid JSON"
        ))
    );
}

#[tokio::test]
async fn gemini_http_error_uses_json_body_with_duplicate_content_type_headers() {
    let body = r#"{"error":{"code":400,"message":"Invalid model input","status":"INVALID_ARGUMENT"}}"#;
    let (base_url, server) = sdk_error_http::serve_error_once(
        "400 Bad Request",
        &[("Content-Type", "text/plain"), ("Content-Type", "application/json")],
        body,
    )
    .await;
    let mut model = gemini_model("gemini-3-flash-preview");
    model.base_url = base_url.into();
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("test-key".into()),
            max_retries: Some(0.0),
            ..Default::default()
        },
        ..Default::default()
    };

    let message = collect(gemini_stream(model, context(), options)).await;
    server.await.expect("Google error server");
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
    let error_message = message.error_message.expect("provider error message");
    assert_eq!(error_message.to_utf8().expect("valid UTF-8 error message"), body);
}

async fn acquire_google_stream_text_error(status: u16, body: &str) -> GoogleRequestError {
    let model = gemini_model("gemini-2.5-flash");
    let client = GoogleClient::generative_ai(&model, &"test-key".into(), None);
    let fetch = RecordingFetch::new(vec![ScriptedResponse {
        status,
        headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
        chunks: vec![body.as_bytes().to_vec()],
        throw: None,
    }]);
    let params = pi_js_compat::js_json!({"model": model.id});
    let Err(error) = client.generate_content_stream(&params, fetch.as_ref(), None).await else {
        panic!("HTTP {status} must reject stream acquisition");
    };
    error
}

#[tokio::test]
async fn google_stream_acquisition_302_wraps_text_without_status_metadata() {
    let error = acquire_google_stream_text_error(302, "Moved temporarily").await;
    assert_eq!(
        error.message,
        r#"{"error":{"message":"Moved temporarily","code":302,"status":""}}"#
    );
    assert_eq!(error.status, None);
}

#[tokio::test]
async fn google_stream_acquisition_400_wraps_text_with_status_metadata() {
    let error = acquire_google_stream_text_error(400, "Bad request body").await;
    assert_eq!(
        error.message,
        r#"{"error":{"message":"Bad request body","code":400,"status":""}}"#
    );
    assert_eq!(error.status, Some(400.0));
}

async fn open_scripted_google_stream(chunks: &[&str]) -> GoogleStream {
    let model = gemini_model("gemini-2.5-flash");
    let client = GoogleClient::generative_ai(&model, &"test-key".into(), None);
    let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(chunks)]);
    let params = pi_js_compat::js_json!({"model": model.id});
    client
        .generate_content_stream(&params, fetch.as_ref(), None)
        .await
        .expect("open Google stream")
}

#[tokio::test]
async fn google_stream_terminates_after_bare_api_error() {
    let mut stream = open_scripted_google_stream(&[
        r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded"}}"#,
        "data: {\"responseId\":\"after-error\"}\n\n",
    ])
    .await;

    let error = stream
        .next_chunk()
        .await
        .expect("API error item")
        .expect_err("API error");
    assert_eq!(
        error.message,
        r#"got status: RESOURCE_EXHAUSTED. {"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded"}}"#
    );
    assert_eq!(error.status, Some(429.0));

    let next = stream.next_chunk().await;
    assert!(next.is_none(), "expected end of stream after API error, got {next:?}");
}

#[tokio::test]
async fn google_stream_terminates_after_incomplete_eof_suffix() {
    let mut stream = open_scripted_google_stream(&[
        "data: {\"responseId\":\"before-eof\"}\n\n",
        r#"data: {"responseId":"truncated"#,
    ])
    .await;

    let prefix = stream
        .next_chunk()
        .await
        .expect("complete prefix item")
        .expect("valid prefix");
    assert_eq!(prefix.response_id.as_deref(), Some("before-eof"));

    let error = stream
        .next_chunk()
        .await
        .expect("EOF error item")
        .expect_err("EOF error");
    assert_eq!(error.message, "Incomplete JSON segment at the end");
    assert_eq!(error.status, None);

    let next = stream.next_chunk().await;
    assert!(next.is_none(), "expected end of stream after EOF error, got {next:?}");
}
