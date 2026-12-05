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

const GOOGLE_APIS: [&str; 2] = ["google-generative-ai", "google-vertex"];

fn scripted_adapter(api: &str, fetch: Arc<RecordingFetch>, payload: Option<Value>) -> AssistantMessageEventStream {
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some("test-key".into()),
            fetch: Some(fetch),
            max_retries: Some(0.0),
            on_payload: payload.map(|payload| {
                let callback: pi_ai::request::OnPayload = Arc::new(move |_, _| {
                    let replacement = payload.clone().into();
                    Box::pin(async move { Ok(Some(replacement)) })
                });
                callback
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    if api == "google-vertex" {
        vertex_stream(vertex_model("gemini-2.5-flash"), context(), options)
    } else {
        gemini_stream(gemini_model("gemini-2.5-flash"), context(), options)
    }
}

fn replacement(contents: Value, config: Value) -> Value {
    json!({"model":"gemini-2.5-flash", "contents":contents, "config":config})
}

fn replacement_config(config: Value) -> Value {
    replacement(json!([{"role":"user", "parts":[{"text":"patched"}]}]), config)
}

async fn sent_payload(api: &str, payload: Value) -> String {
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let result = collect(scripted_adapter(api, fetch.clone(), Some(payload))).await;
    assert_eq!(
        result.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{api}: {:?}",
        result.error_message
    );
    let requests = fetch.requests();
    assert_eq!(requests.len(), 1);
    String::from_utf8(requests[0].body.clone().expect("body")).expect("UTF-8 body")
}

async fn assert_payload_rejected(api: &str, payload: Value, expected: &str) {
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let result = collect(scripted_adapter(api, fetch.clone(), Some(payload))).await;
    assert_eq!(result.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(result.error_message.as_ref(), Some(&expected.into()), "{api}");
    assert!(fetch.requests().is_empty(), "{api}: rejected before HTTP");
}

#[tokio::test]
async fn gap_declaration_behavior_is_backend_specific_and_precedes_tool_config() {
    for behavior in [Value::Null, json!("NON_BLOCKING")] {
        let tools = json!([{"functionDeclarations":[{"name":"lookup", "behavior":behavior}]}]);
        let config = json!({"tools":tools,"toolConfig":{"includeServerSideToolInvocations":true}});
        let payload = replacement_config(config);
        assert_payload_rejected(
            "google-vertex",
            payload.clone(),
            "behavior parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).",
        )
        .await;
        let body: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload).await).unwrap();
        assert_eq!(body["tools"], tools);
    }
}

#[tokio::test]
async fn gap_stream_parts_split_within_chunk_and_merge_across_chunks() {
    let events = [
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"A\"},{\"text\":\"B\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"C\"},{\"thought\":true,\"text\":\"D\"},{\"thought\":true,\"text\":\"E\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"F\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    ];
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&events)]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(
            serde_json::to_value(result.content).unwrap(),
            json!([
                {"type":"text","text":"A"}, {"type":"text","text":"BC"},
                {"type":"thinking","thinking":"D"}, {"type":"thinking","thinking":"EF"}
            ])
        );
    }
}

#[tokio::test]
async fn gap_signature_only_parts_and_function_calls_have_distinct_blocks() {
    let events = [
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"thoughtSignature\":\"SIG_ONLY\"},{\"thoughtSignature\":\"TEXT_SIG\"},{\"thoughtSignature\":\"TOOL_SIG\",\"functionCall\":{\"id\":\"call_sig\",\"name\":\"lookup\",\"args\":{}}}]},\"finishReason\":\"STOP\"}]}\n\n",
    ];
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&events)]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::ToolUse);
        assert_eq!(
            serde_json::to_value(result.content).unwrap(),
            json!([
                {"type":"thinking","thinking":"","thinkingSignature":"SIG_ONLY"},
                {"type":"text","text":"","textSignature":"TEXT_SIG"},
                {"type":"toolCall","id":"call_sig","name":"lookup","arguments":{},"thoughtSignature":"TOOL_SIG"}
            ])
        );
    }
}

#[tokio::test]
async fn gap_finish_reason_promotes_only_stop_with_tool_calls() {
    use pi_ai::types::StopReason;
    for api in GOOGLE_APIS {
        for (reason, expected) in [
            ("STOP", StopReason::ToolUse),
            ("MAX_TOKENS", StopReason::Length),
            ("SAFETY", StopReason::Error),
        ] {
            let event = format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"functionCall\":{{\"id\":\"call_1\",\"name\":\"lookup\",\"args\":{{}}}}}}]}},\"finishReason\":\"{reason}\"}}]}}\n\n"
            );
            let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&event])]);
            let result = collect(scripted_adapter(api, fetch, None)).await;
            assert_eq!(result.stop_reason, expected, "{api}: {reason}");
            assert_eq!(
                serde_json::to_value(result.content).unwrap(),
                json!([
                    {"type":"toolCall","id":"call_1","name":"lookup","arguments":{}}
                ])
            );
        }
    }
}

#[tokio::test]
async fn gap_stream_eof_without_truthy_finish_closes_text_before_error() {
    use pi_ai::types::{AssistantMessageEvent, StopReason};
    for api in GOOGLE_APIS {
        for reason in ["", ",\"finishReason\":null", ",\"finishReason\":\"\""] {
            let event = format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"text\":\"partial\"}}]}}{reason}}}]}}\n\n"
            );
            let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&event])]);
            let mut stream = scripted_adapter(api, fetch, None);
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::Start { .. }))
            ));
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::TextStart { content_index: 0, .. }))
            ));
            assert!(
                matches!(stream.next().await, Some(Ok(AssistantMessageEvent::TextDelta { content_index:0, delta, .. })) if delta == "partial")
            );
            assert!(
                matches!(stream.next().await, Some(Ok(AssistantMessageEvent::TextEnd { content_index:0, content, .. })) if content == "partial")
            );
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::Error { .. }))
            ));
            assert!(stream.next().await.is_none());
            let result = stream.result().await.unwrap();
            assert_eq!(result.stop_reason, StopReason::Error);
            assert_eq!(
                result.error_message,
                Some("Google stream ended without finishReason".into())
            );
        }
    }
}

#[tokio::test]
async fn gap_replacement_contents_omit_null_fields_preserve_empty_and_false() {
    let input = json!([{"role":null,"parts":[
        {"functionCall":null,"functionResponse":null,"inlineData":null,"text":null,"thought":null,"thoughtSignature":null},
        {"text":"","thoughtSignature":"","thought":false}, {"text":"last"}
    ]}]);
    let expected = json!({"contents":[{"parts":[{}, {"text":"","thoughtSignature":"","thought":false}, {"text":"last"}]}],"generationConfig":{}});
    for api in GOOGLE_APIS {
        let payload = replacement(input.clone(), json!({}));
        let body: Value = serde_json::from_str(&sent_payload(api, payload).await).unwrap();
        assert_eq!(body, expected, "{api}");
    }
}

#[tokio::test]
async fn gap_nested_nulls_in_function_call_and_inline_data_are_filtered_only_in_studio() {
    let input = json!([{"role":"user","parts":[
        {"functionCall":{"id":null,"args":null,"name":null}},
        {"inlineData":{"data":null,"mimeType":null}},
        {"functionCall":{"id":null,"name":"lookup","args":{"key":null}}}
    ]}]);
    let studio_expected = json!([{"role":"user","parts":[
        {"functionCall":{}}, {"inlineData":{}}, {"functionCall":{"name":"lookup","args":{"key":null}}}
    ]}]);
    for (api, expected) in [
        ("google-generative-ai", studio_expected),
        ("google-vertex", input.clone()),
    ] {
        let body: Value =
            serde_json::from_str(&sent_payload(api, replacement(input.clone(), json!({}))).await).unwrap();
        assert_eq!(body["contents"], expected, "{api}");
    }
}

#[tokio::test]
async fn gap_studio_rejects_unsupported_part_members_in_conversion_order() {
    let partial = json!({"functionCall":{"partialArgs":null,"willContinue":null},"inlineData":{"displayName":null}});
    let will = json!({"functionCall":{"willContinue":null},"inlineData":{"displayName":null}});
    let display = json!({"inlineData":{"displayName":null}});
    let cases = [
        (json!([partial.clone()]), json!([display.clone()]), "partialArgs"),
        (json!([will.clone()]), json!([partial.clone()]), "willContinue"),
        (
            json!([display.clone(), partial.clone()]),
            json!([partial.clone()]),
            "displayName",
        ),
        (
            json!([{"text":"patched"}]),
            json!([will.clone(), partial.clone()]),
            "willContinue",
        ),
        (json!([{"text":"patched"}]), json!([partial.clone()]), "partialArgs"),
        (json!([{"text":"patched"}]), json!([display.clone()]), "displayName"),
    ];
    for (parts, system_parts, field) in cases {
        let contents = json!([{"role":"user","parts":parts}]);
        let instruction = json!({"role":"user","parts":system_parts});
        let payload = replacement(contents.clone(), json!({"systemInstruction":instruction}));
        let error = format!("{field} parameter is not supported in Gemini API.");
        assert_payload_rejected("google-generative-ai", payload.clone(), &error).await;
        let body: Value = serde_json::from_str(&sent_payload("google-vertex", payload).await).unwrap();
        assert_eq!(
            body,
            json!({"contents":contents,"systemInstruction":instruction,"generationConfig":{}})
        );
    }
}

#[tokio::test]
async fn gap_replacement_null_config_fields_are_omitted_and_zero_temperature_survives() {
    let payload = replacement_config(json!({"systemInstruction":null,"toolConfig":null,"tools":null,"temperature":0}));
    for api in GOOGLE_APIS {
        let body: Value = serde_json::from_str(&sent_payload(api, payload.clone()).await).unwrap();
        assert_eq!(
            body,
            json!({"contents":[{"role":"user","parts":[{"text":"patched"}]}],"generationConfig":{"temperature":0}})
        );
    }
}

#[tokio::test]
async fn gap_declarations_filter_and_order_vertex_fields_but_pass_studio_fields_through() {
    let declaration = json!({
        "responseJsonSchema":{"default":null}, "response":{"type":"OBJECT"},
        "parametersJsonSchema":{"default":null}, "parameters":{"type":"OBJECT"},
        "name":"lookup", "description":"Find key", "unknown":null
    });
    let tools = json!([{"functionDeclarations":[declaration, {"name":"second","description":null,"parameters":null,"parametersJsonSchema":null,"response":null,"responseJsonSchema":null}]}]);
    let payload = replacement_config(json!({"tools":tools}));
    let studio: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload.clone()).await).unwrap();
    assert_eq!(studio["tools"], tools);
    let vertex = sent_payload("google-vertex", payload).await;
    assert_eq!(
        vertex,
        concat!(
            r#"{"contents":[{"parts":[{"text":"patched"}],"role":"user"}],"tools":[{"functionDeclarations":["#,
            r#"{"description":"Find key","name":"lookup","parameters":{"type":"OBJECT"},"parametersJsonSchema":{"default":null},"response":{"type":"OBJECT"},"responseJsonSchema":{"default":null}},"#,
            r#"{"name":"second"}]}],"generationConfig":{}}"#
        )
    );
}

#[tokio::test]
async fn gap_enhanced_civic_answers_checks_follow_model_and_contents_validation() {
    for value in [json!(false), Value::Null] {
        let payload = replacement_config(json!({"enableEnhancedCivicAnswers":value}));
        assert_payload_rejected("google-vertex", payload.clone(), "enableEnhancedCivicAnswers parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).").await;
        let studio: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload.clone()).await).unwrap();
        let expected = if value.is_null() {
            json!({})
        } else {
            json!({"enableEnhancedCivicAnswers":false})
        };
        assert_eq!(studio["generationConfig"], expected);
        let mut empty_contents = payload;
        empty_contents["contents"] = json!([]);
        assert_payload_rejected("google-vertex", empty_contents.clone(), "contents are required").await;
        empty_contents["model"] = json!("");
        assert_payload_rejected(
            "google-vertex",
            empty_contents,
            "model is required and must be a string",
        )
        .await;
    }
}

#[tokio::test]
async fn gap_tool_config_retains_empty_objects_and_orders_non_null_fields() {
    let cases = [
        (json!({}), r#"{}"#),
        (json!({"retrievalConfig":null,"functionCallingConfig":null}), r#"{}"#),
        (
            json!({"functionCallingConfig":{"mode":"ANY"},"retrievalConfig":null}),
            r#"{"functionCallingConfig":{"mode":"ANY"}}"#,
        ),
        (
            json!({"retrievalConfig":{"disableAttribution":true},"functionCallingConfig":null}),
            r#"{"retrievalConfig":{"disableAttribution":true}}"#,
        ),
        (
            json!({"functionCallingConfig":{"mode":"ANY"},"retrievalConfig":{"disableAttribution":true}}),
            r#"{"retrievalConfig":{"disableAttribution":true},"functionCallingConfig":{"mode":"ANY"}}"#,
        ),
    ];
    for api in GOOGLE_APIS {
        for (input, expected) in &cases {
            let body = sent_payload(api, replacement_config(json!({"toolConfig":input}))).await;
            assert_eq!(
                body,
                format!(
                    r#"{{"contents":[{{"parts":[{{"text":"patched"}}],"role":"user"}}],"toolConfig":{expected},"generationConfig":{{}}}}"#
                )
            );
        }
    }
}

#[tokio::test]
async fn gap_function_calling_config_filters_and_orders_studio_fields_only() {
    let cases = [
        (
            json!({"mode":"ANY","allowedFunctionNames":["lookup"],"unknown":null}),
            r#"{"allowedFunctionNames":["lookup"],"mode":"ANY"}"#,
        ),
        (json!({"mode":null,"allowedFunctionNames":null,"unknown":true}), "{}"),
    ];
    for (input, studio) in cases {
        let payload = replacement_config(json!({"toolConfig":{"functionCallingConfig":input}}));
        let vertex = serde_json::to_string(&input).unwrap();
        for (api, expected) in [("google-generative-ai", studio), ("google-vertex", vertex.as_str())] {
            let body = sent_payload(api, payload.clone()).await;
            assert_eq!(
                body,
                format!(
                    r#"{{"contents":[{{"parts":[{{"text":"patched"}}],"role":"user"}}],"toolConfig":{{"functionCallingConfig":{expected}}},"generationConfig":{{}}}}"#
                )
            );
        }
    }
}

#[tokio::test]
async fn gap_stream_function_call_arguments_is_vertex_only_even_when_null() {
    for value in [json!(true), json!(false), Value::Null] {
        let config = json!({"functionCallingConfig":{"mode":"ANY","streamFunctionCallArguments":value}});
        let payload = replacement_config(json!({"toolConfig":config}));
        assert_payload_rejected(
            "google-generative-ai",
            payload.clone(),
            "streamFunctionCallArguments parameter is not supported in Gemini API.",
        )
        .await;
        let body: Value = serde_json::from_str(&sent_payload("google-vertex", payload).await).unwrap();
        assert_eq!(body["toolConfig"], config);
    }
}

#[tokio::test]
async fn gap_include_server_side_tool_invocations_is_studio_only_even_when_null() {
    for value in [json!(true), json!(false), Value::Null] {
        let config = json!({"includeServerSideToolInvocations":value});
        let payload = replacement_config(json!({"toolConfig":config}));
        assert_payload_rejected("google-vertex", payload.clone(), "includeServerSideToolInvocations parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).").await;
        let expected = if value.is_null() { json!({}) } else { config };
        let body: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload).await).unwrap();
        assert_eq!(body["toolConfig"], expected);
    }
}

#[tokio::test]
async fn gap_payload_headers_fail_with_exact_validation_errors_before_http() {
    let cases = [
        (
            json!({"Bad Name":"value"}),
            "Headers.append: \"Bad Name\" is an invalid header name.",
        ),
        (
            json!({"x-invalid":" \tfirst\nsecond\t "}),
            "Headers.append: \"first\nsecond\" is an invalid header value.",
        ),
        (
            json!({"x-invalid":" \tfirst\rsecond\t "}),
            "Headers.append: \"first\rsecond\" is an invalid header value.",
        ),
        (
            json!({"x-invalid":" \tfirst\u{0}second\t "}),
            "Headers.append: \"first\u{0}second\" is an invalid header value.",
        ),
    ];
    for api in GOOGLE_APIS {
        for (headers, error) in &cases {
            let payload = replacement_config(json!({"httpOptions":{"headers":headers}}));
            assert_payload_rejected(api, payload, error).await;
        }
    }
}

#[tokio::test]
async fn gap_prompt_block_reason_retains_unpaired_utf16_units() {
    let chunk =
        "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"promptFeedback\":{\"blockReason\":\"\\ud800\"}}\n\n";
    let mut stream = open_scripted_google_stream(&[chunk]).await;
    let feedback = stream.next_chunk().await.unwrap().unwrap().prompt_feedback.unwrap();
    let block_reason: pi_js_compat::js_json::JsString = feedback.block_reason.unwrap();
    assert_eq!(block_reason.units(), [0xd800]);
    let mut expected: Vec<u16> = "Prompt blocked: ".encode_utf16().collect();
    expected.push(0xd800);
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[chunk])]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Error);
        assert_eq!(result.error_message.unwrap().units(), expected);
    }
}

async fn mapped_thinking_level(mut model: Model, map: Value) -> Value {
    model.thinking_level_map = Some(serde_json::from_value(map).unwrap());
    let fetch = RecordingFetch::new(vec![text_stream()]);
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                api_key: Some("test-key".into()),
                fetch: Some(fetch.clone()),
                ..Default::default()
            },
            ..Default::default()
        },
        reasoning: Some(pi_ai::types::ThinkingLevel::Low),
        ..Default::default()
    };
    let stream = if model.api == "google-vertex" {
        vertex_stream_simple(model, context(), options)
    } else {
        gemini_stream_simple(model, context(), options).unwrap()
    };
    let result = collect(stream).await;
    assert_eq!(
        result.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{:?}",
        result.error_message
    );
    let body: Value = serde_json::from_slice(fetch.requests()[0].body.as_ref().unwrap()).unwrap();
    body["generationConfig"]["thinkingConfig"]["thinkingLevel"].clone()
}

#[tokio::test]
async fn gap_google_thinking_level_maps_match_case_insensitively_or_use_normal_level() {
    for (model, fallback, fallback_when_low_disabled) in [
        (gemini_model("gemini-3-flash-preview"), "LOW", "MEDIUM"),
        (vertex_model("gemini-3-flash-preview"), "LOW", "MEDIUM"),
        (gemini_model("gemma-4-26b-it"), "MINIMAL", "HIGH"),
    ] {
        for (map, expected) in [
            (json!({}), fallback),
            (json!({"low":null}), fallback_when_low_disabled),
            (json!({"low":"hıgh"}), "HIGH"),
            (json!({"low":"medium"}), "MEDIUM"),
        ] {
            assert_eq!(
                mapped_thinking_level(model.clone(), map).await,
                expected,
                "{}",
                model.id
            );
        }
    }
}

#[tokio::test]
async fn gap_google_errors_preserve_retry_delay_metadata_when_available() {
    let cases = [
        (
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"120.500s"}]}}"#,
            Some(120_500.0),
        ),
        (r#"{"error":{"message":"Please try again in 2m4s."}}"#, Some(124_000.0)),
        (
            r#"{"error":{"message":"Please retry in 41.297487613s."}}"#,
            Some(41_297.0),
        ),
        (r#"{"error":{"message":"Quota exceeded."}}"#, None),
    ];
    for api in GOOGLE_APIS {
        for (body, expected) in cases {
            let fetch = RecordingFetch::new(vec![ScriptedResponse::json(429, body)]);
            let result = collect(scripted_adapter(api, fetch, None)).await;
            assert_eq!(result.stop_reason, pi_ai::types::StopReason::Error);
            assert_eq!(result.retry_after_ms, expected, "{api}: {body}");
        }
    }
}

fn write_quota_credentials(fixture: &str, destination: &std::path::Path, quota: &str) {
    let mut value: Value = serde_json::from_slice(&std::fs::read(format!("{FIXTURES}/{fixture}")).unwrap()).unwrap();
    value["quota_project_id"] = json!(quota);
    std::fs::write(destination, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn quota_header(request: &HttpRequest) -> Option<&str> {
    request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-goog-user-project"))
        .map(|(_, value)| value.as_str())
}

async fn assert_adc_quota_header(filename: Option<&std::path::Path>, header: Option<&str>, expected: Option<&str>) {
    let fetch = RecordingFetch::new(vec![token_response(), text_stream()]);
    let mut env = json!({"GOOGLE_CLOUD_QUOTA_PROJECT":"scoped-billing"});
    if let Some(filename) = filename {
        env["GOOGLE_APPLICATION_CREDENTIALS"] = json!(filename);
    }
    let mut options = vertex_options(env, None, fetch.clone());
    options.request.headers =
        header.map(|value| indexmap::IndexMap::from([("X-Goog-User-Project".to_owned(), Some(value.into()))]));
    let result = collect(vertex_stream(vertex_model("gemini-2.5-flash"), context(), options)).await;
    assert_eq!(
        result.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{:?}",
        result.error_message
    );
    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(quota_header(&requests[0]), None);
    assert_eq!(quota_header(&requests[1]), expected);
}

#[tokio::test]
async fn gap_vertex_adc_quota_header_respects_discovery_and_request_precedence() {
    const CHILD_HOME: &str = "PI_GOOGLE_QUOTA_TEST_HOME";
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let home = std::path::PathBuf::from(home);
        let user = home.join(".config/gcloud/application_default_credentials.json");
        let service = home.join("service.json");
        let empty = home.join("empty.json");
        assert_adc_quota_header(Some(&user), None, Some("user-billing")).await;
        assert_adc_quota_header(Some(&service), None, Some("service-billing")).await;
        assert_adc_quota_header(Some(&empty), None, None).await;
        assert_adc_quota_header(Some(&user), Some("request-billing"), Some("request-billing")).await;
        assert_adc_quota_header(Some(&user), Some(""), Some("")).await;
        assert_adc_quota_header(None, None, Some("process-billing")).await;
        let fetch = RecordingFetch::new(vec![text_stream()]);
        let result = collect(scripted_adapter("google-vertex", fetch.clone(), None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(fetch.requests().len(), 1);
        assert_eq!(quota_header(&fetch.requests()[0]), None);
        return;
    }
    let home = std::env::temp_dir().join(format!("pi-google-quota-{}", std::process::id()));
    let gcloud = home.join(".config/gcloud");
    std::fs::create_dir_all(&gcloud).unwrap();
    write_quota_credentials(
        "authorized-user.json",
        &gcloud.join("application_default_credentials.json"),
        "user-billing",
    );
    write_quota_credentials("service-account.json", &home.join("service.json"), "service-billing");
    write_quota_credentials("authorized-user.json", &home.join("empty.json"), "");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "google_api::gap_vertex_adc_quota_header_respects_discovery_and_request_precedence",
            "--nocapture",
        ])
        .env(CHILD_HOME, &home)
        .env("HOME", &home)
        .env("GOOGLE_CLOUD_QUOTA_PROJECT", "process-billing")
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(
        output.status.success(),
        "quota test child: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
