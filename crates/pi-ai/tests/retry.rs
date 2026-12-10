use pi_ai::types::{AssistantMessage, StopReason};
use pi_ai::utils::retry::{
    ProviderErrorClassification, ProviderErrorKind, classify_provider_error, classify_provider_error_text,
    is_quota_exhaustion_error, is_quota_exhaustion_error_text, is_rate_limit_error, is_rate_limit_error_text,
    is_retryable_assistant_error, is_retryable_http_error,
};
use pi_js_compat::js_json::JsString;

fn message(stop_reason: StopReason, error_message: Option<&str>) -> AssistantMessage {
    AssistantMessage {
        stop_reason,
        error_message: error_message.map(Into::into),
        ..AssistantMessage::empty("openai-completions", "test", "model", 1.0)
    }
}

fn error(error_message: &str) -> AssistantMessage {
    message(StopReason::Error, Some(error_message))
}

#[test]
fn classifies_new_pinned_transient_provider_messages() {
    for text in [
        "Your request rate increased too quickly",
        "Request rate increased too quickly. Adjust the client logic.",
    ] {
        let result = classify_provider_error_text(&JsString::from(text), None);
        assert_eq!(result.kind, ProviderErrorKind::RateLimited, "{text}");
        assert!(result.retryable, "{text}");
    }

    for text in [
        "waited 73.4s in queue, reaching this model's admission ceiling of 60s",
        "Cloudflare API error 525",
        "The provider is temporarily unavailable. Retry shortly.",
        r#"{"type":"error","error":{"type":"api_error","message":"Unable to complete this request right now."}}"#,
        "Provider finish_reason: error",
        "Provider returned an empty response",
        "The model stopped before completing the response.",
        "The provider ended the response before it was complete.",
        "The connection to the provider was reset.",
        "The provider reported a failure while generating the response.",
        "Unable to verify Daybreak Blue access. Please try again.",
        "Unable to process request. Repeat the request later.",
    ] {
        assert!(is_retryable_assistant_error(&error(text)), "{text}");
        assert!(
            classify_provider_error_text(&JsString::from(text), None).retryable,
            "{text}"
        );
    }
}

/// 2026-12-10: a deterministic 400 was retried 30 times because CLIProxyAPI appends the state
/// of its other accounts ("[credential errors: ...: rate_limit_error ...]") to every error.
#[test]
fn proxy_credential_error_list_does_not_classify_the_response() {
    let others = " [credential errors: claude-a: rate_limit_error: This request would exceed your account's rate limit. Please try again later.; claude-b: rate_limit_error: (cooling down, 19m1s left)]";
    let prefill = format!(
        r#"400 {{"type":"error","error":{{"type":"invalid_request_error","message":"This model does not support assistant message prefill. The conversation must end with a user message.{others}"}}}}"#
    );
    assert_eq!(
        classify_provider_error(&error(&prefill)),
        expected(ProviderErrorKind::Unknown, false, false, false)
    );
    let cooldown = format!(
        "429 All credentials for model claude-opus-5-5 are cooling down via provider claude (last error: rate_limit_error: Please try again later.){others}"
    );
    assert_eq!(
        classify_provider_error(&error(&cooldown)),
        expected(ProviderErrorKind::RateLimited, true, true, false)
    );
}

#[test]
fn classifies_upstream_sse_stream_failure() {
    let transient = expected(ProviderErrorKind::Transient, true, false, false);
    for text in [
        "upstream_error: upstream SSE stream failed",
        "(UPSTREAM sse STREAM FAILED).",
    ] {
        assert_eq!(classify_provider_error(&error(text)), transient, "{text}");
    }

    let unknown = expected(ProviderErrorKind::Unknown, false, false, false);
    for text in [
        "upstream_error: invalid model",
        "not_upstream SSE stream failed",
        "upstream SSE stream failed_again",
    ] {
        assert_eq!(classify_provider_error(&error(text)), unknown, "{text}");
    }
}

// Frozen node-fetch pattern `request to \\S+ failed, reason:` matches a URL under `/i`.
#[test]
fn classifies_node_fetch_request_failures_as_transient() {
    let text = "request to https://oauth2.googleapis.com/token failed, reason: ";
    let result = classify_provider_error_text(&JsString::from(text), None);
    assert_eq!(result.kind, ProviderErrorKind::Transient);
    assert!(is_retryable_assistant_error(&error(text)));
}

#[test]
fn classifies_provider_retry_errors() {
    assert!(!is_retryable_assistant_error(&error(
        "Incomplete response returned, reason: max_output_tokens"
    )));
    assert!(is_retryable_assistant_error(&error(
        "Incomplete response returned, reason: unknown"
    )));
    assert!(!is_retryable_assistant_error(&error(
        "Incomplete response returned, reason: content_filter"
    )));
    assert!(is_retryable_assistant_error(&error(
        "OpenAI Responses stream ended before a terminal response event"
    )));
    assert!(is_retryable_assistant_error(&error(
        "The server had an error while processing your request. Sorry about that!"
    )));
    assert!(is_retryable_assistant_error(&error(
        "An error occurred while processing your request. You can retry your request, or contact us through our help center at help.openai.com if the error persists. Please include the request ID req_******** in your message."
    )));
    assert!(is_retryable_assistant_error(&error(
        "{\"message\":\"The system encountered an unexpected error during processing. Try your request again.\"}"
    )));
    assert!(is_retryable_assistant_error(&error(
        "ResourceExhausted: Worker local total request limit reached (288/48)"
    )));
    assert!(is_retryable_assistant_error(&error(
        "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()"
    )));
    assert!(!is_retryable_assistant_error(&error(
        "Error: exceeded request buffer limit while retrying upstream"
    )));
    assert!(is_retryable_assistant_error(&error(
        "The pending stream has been canceled (caused by: getaddrinfo ENOTFOUND bedrock-runtime.us-east-1.amazonaws.com)"
    )));
    assert!(is_retryable_assistant_error(&error(
        "connect ENOTFOUND api.example.com"
    )));
    assert!(is_retryable_assistant_error(&error("EAI_AGAIN api.example.com")));
    assert!(is_retryable_assistant_error(&error(
        "getaddrinfo failed for api.example.com"
    )));
    assert!(is_retryable_assistant_error(&error(
        "OpenAI Responses stream ended before a terminal response event"
    )));
    assert!(!is_retryable_assistant_error(&error("429 quota exceeded")));
    assert!(is_retryable_assistant_error(&error("overloaded_error")));
    assert!(is_retryable_assistant_error(&error("524 status code (no body)")));
    assert!(!is_retryable_assistant_error(&message(StopReason::Stop, None)));
    assert!(!is_retryable_assistant_error(&message(StopReason::Error, None)));
    assert!(!is_retryable_assistant_error(&error("insufficient_quota")));
    assert!(!is_retryable_assistant_error(&error("Monthly usage limit reached")));
    assert!(!is_retryable_assistant_error(&error("GoUsageLimitError")));
}

#[test]
fn frozen_exact_transport_and_access_errors() {
    for text in [
        "WebSocket connection to 'wss://example.com' failed: Expected 101 status code",
        "Codex error: Unable to verify Daybreak Blue access. Please try again.",
    ] {
        assert!(is_retryable_assistant_error(&error(text)), "{text}");
    }
    let mut blocked = error("This content was flagged for possible cybersecurity risk. 503");
    blocked.api = "openai-codex-responses".into();
    assert!(!is_retryable_assistant_error(&blocked));
}

#[test]
fn frozen_codex_cybersecurity_wins_over_transient_suffix() {
    for text in [
        "This content was flagged for possible cybersecurity risk. 503",
        "Codex error: This content was flagged for possible cybersecurity risk. timeout",
    ] {
        let mut blocked = error(text);
        blocked.api = "openai-codex-responses".into();
        assert!(!is_retryable_assistant_error(&blocked), "{text}");
    }
}

#[test]
fn frozen_regex_uses_javascript_characters() {
    for text in ["rate😀limit", "rate\u{2028}limit", "ſerver error", "socKet hang up"] {
        assert!(!is_retryable_assistant_error(&error(text)), "{text}");
    }
}

fn expected(
    kind: ProviderErrorKind,
    retryable: bool,
    rate_limited: bool,
    quota_exhausted: bool,
) -> ProviderErrorClassification {
    ProviderErrorClassification {
        kind,
        retryable,
        rate_limited,
        quota_exhausted,
    }
}

fn provider_error_cases() -> [(&'static str, ProviderErrorKind, bool, bool, bool); 13] {
    [
        (
            "GoUsageLimitError: exhausted",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "FreeUsageLimitError: exhausted",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "credit_balance_exhausted",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "insufficient_quota",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "Insufficient Balance",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "Insufficient credits",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "requires more credits",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "You have hit your ChatGPT usage limit",
            ProviderErrorKind::QuotaExhausted,
            false,
            false,
            true,
        ),
        (
            "OpenAI API error (429): Rate limit reached on tokens per min. https://platform.openai.com/account/billing",
            ProviderErrorKind::RateLimited,
            true,
            true,
            false,
        ),
        (
            "Request too large on tokens per min",
            ProviderErrorKind::ThroughputLimited,
            false,
            true,
            false,
        ),
        (
            "Claude rate limit (five_hour): You're out of extra usage",
            ProviderErrorKind::RateLimited,
            true,
            true,
            false,
        ),
        (
            "503 Service Unavailable",
            ProviderErrorKind::Transient,
            true,
            false,
            false,
        ),
        (
            "401 Unauthorized: invalid_api_key",
            ProviderErrorKind::Unknown,
            false,
            false,
            false,
        ),
    ]
}

#[test]
fn classifies_provider_errors_by_quota_rate_throughput_and_transience() {
    let cases = provider_error_cases();
    for (text, kind, retryable, rate_limited, quota_exhausted) in cases {
        let value = JsString::from(text);
        let observed = classify_provider_error_text(&value, None);
        assert_eq!(
            observed,
            expected(kind, retryable, rate_limited, quota_exhausted),
            "{text}"
        );
    }
}

#[test]
fn classifier_entrypoints_share_precedence_and_http_status_rules() {
    let quota = error("You have hit your ChatGPT usage limit");
    assert_eq!(
        classify_provider_error(&quota),
        expected(ProviderErrorKind::QuotaExhausted, false, false, true)
    );
    assert!(is_quota_exhaustion_error(&quota));
    assert!(is_quota_exhaustion_error_text(&JsString::from("requires more credits")));

    let rate_limit = error("Rate limit reached");
    assert!(is_rate_limit_error(&rate_limit));
    assert!(is_rate_limit_error_text(&JsString::from("too many requests")));
    assert!(!classify_provider_error(&message(StopReason::Stop, Some("503"))).retryable);

    assert!(is_retryable_http_error(
        503.0,
        &JsString::from("upstream temporarily unavailable")
    ));
    assert!(is_retryable_http_error(429.0, &JsString::from("Please slow down")));
    assert!(is_retryable_http_error(
        429.0,
        &JsString::from("https://platform.openai.com/account/billing")
    ));
    assert!(!is_retryable_http_error(429.0, &JsString::from("insufficient_quota")));
    assert!(!is_retryable_http_error(
        429.0,
        &JsString::from("You have hit your ChatGPT usage limit")
    ));
    assert!(!is_retryable_http_error(
        402.0,
        &JsString::from("requires more credits")
    ));
    assert!(!is_retryable_http_error(401.0, &JsString::from("Unauthorized")));
    assert!(!is_retryable_http_error(
        503.0,
        &JsString::from("Incomplete response returned, reason: content_filter")
    ));
}
