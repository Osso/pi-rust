use super::{SdkClient, SdkClientConfig, SseJsonStream, format_callback_error, format_sdk_error};
use crate::request::{BoxFuture, Fetch, HttpBody, HttpRequest, HttpResponse};
use crate::utils::provider_retry::{ProviderError, ProviderRequestError};
use indexmap::IndexMap;
use pi_js_compat::abort::{AbortReason, AbortSignal};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

struct ScriptedBody(VecDeque<Result<Vec<u8>, CallbackError>>);

impl HttpBody for ScriptedBody {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        let chunk = self.0.pop_front();
        Box::pin(async move { chunk })
    }
}

#[tokio::test]
async fn sse_decodes_multiline_data_and_preserves_event_field_whitespace() {
    let cases = [
        ("no event field", ""),
        ("extra space", "event:  thread.created\n"),
        ("tab", "event:\tthread.created\n"),
    ];
    let thread = pi_js_compat::js_json!({"event":"thread.created","data":{"id":"thread_123"}});
    let completed = pi_js_compat::js_json!({"type":"response.completed","response":{"status":"completed"}});
    let completion_data = concat!(
        r#"data: {"type":"response.completed","response":{"status":"completed"}}"#,
        "\n\n"
    );

    for (case, event_field) in cases {
        let body = ScriptedBody(VecDeque::from([
            Ok(b"event: thread.created\ndata: {\n: keepalive\n".to_vec()),
            Ok(b"unknown: ignored\ndata:\ndata: \"id\":\"thread_123\"}\n\n".to_vec()),
            Ok(format!("{event_field}{completion_data}").into_bytes()),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

        assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&thread), "{case}");
        assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&completed), "{case}");
        assert_eq!(stream.next_event().await.unwrap(), None, "{case}");
    }
}

#[tokio::test]
async fn sse_decodes_utf8_per_line_across_chunks() {
    let body = ScriptedBody(VecDeque::from([
        Ok(b": keepalive\r\xef".to_vec()),
        Ok(b"\xbb".to_vec()),
        Ok(b"\xbfdata: {\"text\":\"A\xffB\xef\xbb\xbfC\"}\r\n\n".to_vec()),
    ]));
    let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

    assert_eq!(
        stream.next_event().await.unwrap(),
        Some(pi_js_compat::js_json!({"text":"A\u{fffd}B\u{feff}C"}))
    );
    assert_eq!(stream.next_event().await.unwrap(), None);
}

#[tokio::test]
async fn sse_yields_coalesced_and_split_frames_before_body_rejection() {
    let first_chunk = b"data: {\"id\":\"one\"}\n\n\
                        : ping\n\n\
                        data: {\"id\":\"two\"}\n\n\
                        data: {\"id\":\"three\"}\r\n\r";
    let read_failure = "body read failed after three frames";
    let body = ScriptedBody(VecDeque::from([
        Ok(first_chunk.to_vec()),
        Ok(b"\n".to_vec()),
        Err(CallbackError::new(read_failure)),
    ]));
    let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

    for id in ["one", "two", "three"] {
        assert_eq!(
            stream.next_event().await.unwrap(),
            Some(pi_js_compat::js_json!({"id":id}))
        );
    }
    let error = stream.next_event().await.expect_err("expected the late body rejection");
    assert_eq!(format_sdk_error(&error, None), read_failure);
    assert_eq!(stream.next_event().await.unwrap(), None);
}

#[tokio::test]
async fn sse_drains_after_done_and_surfaces_body_rejection() {
    let body = ScriptedBody(VecDeque::from([
        Ok(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n".to_vec()),
        Ok(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n".to_vec()),
        Ok(b"data: [DONE]\n\n".to_vec()),
        Ok(b"data: not-json\n\n".to_vec()),
        Ok(b"data: {\"error\":{\"message\":\"ignored error\"}}\n\n".to_vec()),
        Err(CallbackError::new("body failed after marker")),
    ]));
    let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

    assert_eq!(
        stream.next_event().await.unwrap(),
        Some(pi_js_compat::js_json!({"type":"response.output_text.delta","delta":"hello"}))
    );
    assert_eq!(
        stream.next_event().await.unwrap(),
        Some(pi_js_compat::js_json!({"type":"response.completed","response":{"status":"completed"}}))
    );
    let error = stream
        .next_event()
        .await
        .expect_err("reader must surface the late body rejection instead of ending successfully");
    assert_eq!(format_sdk_error(&error, None), "body failed after marker");
}

#[tokio::test]
async fn sse_defers_cr_tail_until_next_segment_or_clean_eof() {
    let cr_tail = b"data: {\"id\":\"tail\"}\r\r";
    let lf_tail = b"data: {\"id\":\"tail\"}\n\n";
    let read_failure = "body read failed";
    let cases = [
        ("CR tail at clean EOF", cr_tail, None, None, true),
        ("LF tail before rejection", lf_tail, None, Some(read_failure), true),
        ("CR tail before rejection", cr_tail, None, Some(read_failure), false),
        (
            "incomplete next segment",
            cr_tail,
            Some("\n"),
            Some(read_failure),
            false,
        ),
        (
            "complete next segment",
            cr_tail,
            Some("\n: ping\n\n"),
            Some(read_failure),
            true,
        ),
    ];
    let first = pi_js_compat::js_json!({"id":"first"});
    let tail = pi_js_compat::js_json!({"id":"tail"});

    for (case, tail_chunk, following_chunk, rejection, yields_tail) in cases {
        let mut chunks = VecDeque::from([Ok(b"data: {\"id\":\"first\"}\n\n".to_vec()), Ok(tail_chunk.to_vec())]);
        if let Some(chunk) = following_chunk {
            chunks.push_back(Ok(chunk.as_bytes().to_vec()));
        }
        if let Some(message) = rejection {
            chunks.push_back(Err(CallbackError::new(message)));
        }
        let mut stream = SseJsonStream::new(Some(Box::new(ScriptedBody(chunks))), None, vec![]);
        assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&first), "{case}");
        if yields_tail {
            assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&tail), "{case}");
        }
        let terminal = stream
            .next_event()
            .await
            .map_err(|error| format_sdk_error(&error, None));
        let expected = rejection.map_or(Ok(None), |message| Err(message.into()));
        assert_eq!(terminal, expected, "{case}");
    }
}

#[tokio::test]
async fn sse_fuses_after_buffered_provider_error() {
    let chunk = b"data: {\"error\":{\"message\":\"provider failed\"}}\n\n\
                  data: {\"id\":\"buffered\"}\n\n";
    let body = ScriptedBody(VecDeque::from([Ok(chunk.to_vec())]));
    let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);

    let error = stream.next_event().await.expect_err("expected the provider error");
    let super::SdkError::Provider(error) = error else {
        panic!("expected a provider error, got {error:?}");
    };
    assert_eq!(error.message, "provider failed");

    let next = stream.next_event().await;
    assert!(
        matches!(next, Ok(None)),
        "reader resumed after provider error: {next:?}"
    );
}

#[tokio::test]
async fn sse_fuses_after_body_read_error() {
    let tail = b"data: {\"id\":\"tail\"}\r\n\r";
    let body = ScriptedBody(VecDeque::from([Ok(tail.to_vec())]));
    let mut clean = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
    assert_eq!(
        clean.next_event().await.unwrap(),
        Some(pi_js_compat::js_json!({"id":"tail"}))
    );
    assert_eq!(clean.next_event().await.unwrap(), None);

    let read_failure = "body read failed before EOF";
    let body = ScriptedBody(VecDeque::from([
        Ok(tail.to_vec()),
        Err(CallbackError::new(read_failure)),
    ]));
    let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
    let error = stream.next_event().await.expect_err("expected the body read error");
    assert_eq!(format_sdk_error(&error, None), read_failure);

    let next = stream.next_event().await;
    assert!(
        matches!(next, Ok(None)),
        "reader resumed after body read error: {next:?}"
    );
}

#[tokio::test]
async fn sse_fuses_after_missing_body_error() {
    let mut stream = SseJsonStream::new(None, None, vec![]);
    let error = stream.next_event().await.expect_err("expected the missing body error");
    assert_eq!(
        format_sdk_error(&error, None),
        "Attempted to iterate over a response with no body"
    );

    let next = stream.next_event().await;
    assert!(matches!(next, Ok(None)), "reader repeated missing body error: {next:?}");
}

#[tokio::test]
async fn sse_classifies_body_rejections_without_caller_signal() {
    let expo_message = "native fetch: FetchRequestCanceledException: request canceled";
    let error = |name, message| AbortReason::Error(NativeNodeError::new(name, message));
    let cases = [
        ("named AbortError", error("AbortError", "body canceled"), true),
        ("Error with Expo message", error("Error", expo_message), true),
        (
            "raw object named AbortError",
            AbortReason::Value(pi_js_compat::js_json!({"name":"AbortError"})),
            true,
        ),
        (
            "raw object with Expo message",
            AbortReason::Value(pi_js_compat::js_json!({"message":expo_message})),
            true,
        ),
        ("ordinary Error", error("Error", "body failed"), false),
        (
            "raw Expo string",
            AbortReason::Value(JsValue::String(expo_message.into())),
            false,
        ),
    ];
    let prefix = pi_js_compat::js_json!({"id":"prefix"});
    for (case, rejection, ends_normally) in cases {
        let body = ScriptedBody(VecDeque::from([
            Ok(b"data: {\"id\":\"prefix\"}\n\n".to_vec()),
            // No complete separator, but the mixed newline dispatches the tail on an EOF flush.
            Ok(b"data: {\"id\":\"tail\"}\r\n\r".to_vec()),
            Err(CallbackError::from_rejection(rejection)),
        ]));
        let mut stream = SseJsonStream::new(Some(Box::new(body)), None, vec![]);
        assert_eq!(stream.next_event().await.unwrap().as_ref(), Some(&prefix), "{case}");

        let result = stream.next_event().await;
        if ends_normally {
            assert_eq!(result.unwrap(), None, "{case}");
        } else {
            assert!(result.is_err(), "{case}: expected rejection, got {result:?}");
        }
    }
}

struct BadRequestFetch(CallbackError);

impl Fetch for BadRequestFetch {
    fn fetch(
        &self,
        _request: HttpRequest,
        _signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let body = ScriptedBody(VecDeque::from([
            Ok(br#"{"error":{"message":"discard this prefix","code":"partial"}}"#.to_vec()),
            Err(self.0.clone()),
        ]));
        Box::pin(async move {
            Ok(HttpResponse {
                status: 400,
                status_text: "Bad Request".into(),
                headers: vec![("x-request-id".into(), "req_body_read".into())],
                body: Box::new(body),
            })
        })
    }
}

async fn send_bad_request_with_body_rejection(message: impl Into<JsString>) -> ProviderError {
    let rejection = CallbackError::from_rejection(AbortReason::Error(NativeNodeError::new("Error", message)));
    let client = SdkClient::new(SdkClientConfig {
        api_key: "test".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        default_headers: IndexMap::new(),
        timeout_ms: Some(1_000.0),
        fetch: Some(Arc::new(BadRequestFetch(rejection))),
    });
    let request = client.create_response_stream(JsValue::Object(JsObject::new()), None);
    let result = tokio::time::timeout(Duration::from_secs(1), request)
        .await
        .expect("the scripted response body read must finish");
    let Err(ProviderRequestError::Provider(error)) = result else {
        panic!("expected an HTTP 400 provider error, got {:?}", result.err());
    };
    assert_eq!(error.status, Some(400.0));
    assert_eq!(error.headers.get("x-request-id"), Some("req_body_read"));
    error
}

#[tokio::test]
async fn http_error_body_read_rejection_discards_prefix_and_preserves_utf16() {
    let mut message = JsString::from("body read failed before ");
    message.push_unit(0xD800);
    message.push_str(" here");
    let expected = pi_js_compat::js_format!("400 {}", message);
    let error = send_bad_request_with_body_rejection(message).await;

    assert_eq!((error.message, error.body, error.inner_error), (expected, None, None));
}

#[tokio::test]
async fn http_error_body_read_rejection_parses_json_message() {
    let error =
        send_bad_request_with_body_rejection(r#"{"error":{"message":"rejection details","code":"read_failed"}}"#).await;

    assert_eq!(
        (error.message, error.body, error.inner_error.as_deref()),
        (
            "400 rejection details".into(),
            Some(r#"{"message":"rejection details","code":"read_failed"}"#.into()),
            Some(&pi_js_compat::js_json!({"message":"rejection details","code":"read_failed"})),
        ),
    );
}

async fn assert_anthropic_body_read_rejection(rejection: JsValue, expected_message: JsString) {
    use crate::api::anthropic_sdk::{SdkRequest, execute};

    let request = SdkRequest {
        url: "http://127.0.0.1:1/v1/messages".into(),
        headers: vec![],
        body: "{}".to_owned(),
        timeout_ms: 1_000.0,
    };
    let rejection = CallbackError::from_rejection(AbortReason::Value(rejection));
    let fetch = Arc::new(BadRequestFetch(rejection));
    let result = tokio::time::timeout(Duration::from_secs(1), execute(&request, fetch, None))
        .await
        .expect("the scripted response body read must finish");
    let Err(ProviderRequestError::Provider(error)) = result else {
        panic!("expected an Anthropic HTTP 400 provider error, got {:?}", result.err());
    };
    assert_eq!(error.status, Some(400.0));
    assert_eq!(error.headers.get("x-request-id"), Some("req_body_read"));
    assert_eq!(error.body, None, "the partial JSON body must be discarded");
    assert_eq!(error.inner_error, None, "the partial JSON error must be discarded");
    assert_eq!(error.message, expected_message);
}

#[tokio::test]
async fn anthropic_body_read_rejection_preserves_raw_string_utf16() {
    let mut message = JsString::from("raw error ");
    message.push_unit(0xD800);
    let expected = pi_js_compat::js_format!("400 {}", message);
    assert_anthropic_body_read_rejection(JsValue::String(message), expected).await;
}

#[tokio::test]
async fn anthropic_body_read_rejection_formats_raw_object_as_json() {
    let rejection = pi_js_compat::js_json!({"detail":"object rejection"});
    assert_anthropic_body_read_rejection(rejection, r#"400 {"detail":"object rejection"}"#.into()).await;
}

struct FailingFetch(CallbackError);

impl Fetch for FailingFetch {
    fn fetch(
        &self,
        _request: HttpRequest,
        _signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        let error = self.0.clone();
        Box::pin(async move { Err(error) })
    }
}

#[test]
fn callback_error_format_includes_the_deepest_cause_and_code() {
    let socket_error = NativeNodeError::new("Error", "other side closed")
        .with_property("code", JsValue::String("UND_ERR_SOCKET".into()));
    let fetch_error = NativeNodeError::new("TypeError", "fetch failed").with_cause(AbortReason::Error(socket_error));
    let error = NativeNodeError::new("Error", "Connection error.").with_cause(AbortReason::Error(fetch_error));
    let callback = CallbackError::from_rejection(AbortReason::Error(error));

    assert_eq!(
        format_callback_error(&callback, None),
        "Connection error.: other side closed (UND_ERR_SOCKET)"
    );
}

#[tokio::test]
async fn connection_failure_keeps_the_fetch_cause_detail() {
    let socket_error = NativeNodeError::new("Error", "connect ECONNREFUSED 127.0.0.1:8080")
        .with_property("code", JsValue::String("ECONNREFUSED".into()));
    let fetch_error = NativeNodeError::new("TypeError", "fetch failed").with_cause(AbortReason::Error(socket_error));
    let fetch = Arc::new(FailingFetch(CallbackError::from_rejection(AbortReason::Error(
        fetch_error,
    ))));
    let client = SdkClient::new(SdkClientConfig {
        api_key: "test".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        default_headers: IndexMap::new(),
        timeout_ms: Some(1_000.0),
        fetch: Some(fetch),
    });

    let result = client
        .create_chat_completion_stream(JsValue::Object(JsObject::new()), None)
        .await;
    let error = result.err().and_then(|error| match error {
        ProviderRequestError::Provider(error) => Some(error),
        _ => None,
    });
    assert!(error.is_some(), "expected a provider connection failure");
    let Some(error) = error else {
        return;
    };
    assert_eq!(error.message, "Connection error.: connect ECONNREFUSED 127.0.0.1:8080");
}
