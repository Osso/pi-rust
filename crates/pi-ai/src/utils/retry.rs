use std::sync::OnceLock;

use pi_js_compat::js_json::JsString;
use regress::Regex;
use serde::{Deserialize, Serialize};

use crate::types::{AssistantMessage, StopReason};

const CODEX_CYBERSECURITY_RESTRICTION: &str = "This content was flagged for possible cybersecurity risk.";
const RETRYABLE_HTTP_STATUSES: [f64; 4] = [500.0, 502.0, 503.0, 504.0];

const QUOTA_EXHAUSTION_PATTERNS: &[&str] = &[
    "GoUsageLimitError",
    "FreeUsageLimitError",
    "usage limit",
    "available balance",
    "Insufficient (?:Balance|credits)",
    "requires more credits",
    "insufficient_quota",
    "credit_balance_exhausted",
    "out of budget",
    "quota exceeded",
    r"(?<!/)billing",
];

const NON_RETRYABLE_REASON_PATTERNS: &[&str] = &[
    "Incomplete response returned, reason: max_output_tokens",
    "Incomplete response returned, reason: content_filter",
];

const RATE_LIMIT_PATTERNS: &[&str] = &[
    "rate.?limit",
    "too many requests",
    "rate increased too quickly",
    r"\b429\b",
    "^Throttling error:",
];
const THROUGHPUT_LIMIT_PATTERNS: &[&str] = &["(?:tokens|requests) per min"];

const TRANSIENT_PROVIDER_ERROR_PATTERNS: &[&str] = &[
    "overloaded",
    "server_busy",
    "servers are currently busy",
    "currently experiencing high demand",
    "model is at capacity",
    "admission ceiling",
    r"\b500\b",
    r"\b502\b",
    r"\b503\b",
    r"\b504\b",
    r"\b520\b",
    r"\b524\b",
    r"\b525\b",
    "service.?(?:is.?)?(?:temporarily.?)?unavailable",
    "provider.?(?:is.?)?temporarily.?unavailable",
    "server.?error",
    "server had an error",
    "internal.?error",
    "provider.?returned.?(?:an.?)?error",
    r#""type"\s*:\s*"api_error""#,
    "unable to forward upstream",
    "upstream.?request.?failed",
    "upstream_stream_read_error",
    "stream was interrupted",
    "http/?2 stream failed",
    r"\bupstream SSE stream failed\b",
    "network.?error",
    "connection.?error",
    "connection.?refused",
    "connection.?lost",
    "connection.?closed",
    "other side closed",
    "fetch failed",
    r"request to \S+ failed, reason:",
    "getaddrinfo",
    "ENOTFOUND",
    "EAI_AGAIN",
    r"(?<![a-z0-9_])(?:ECONNRESET|ECONNABORTED|ECONNREFUSED|ETIMEDOUT|EPIPE)(?![a-z0-9_])",
    "connection reset by peer",
    "upstream.?connect",
    "reset before headers",
    "socket hang up",
    "socket connection was closed",
    "closed unexpectedly",
    "timed? out",
    "timeout",
    "terminated",
    "websocket.?closed",
    "websocket.?error",
    "websocket.?connection.?limit.?reached",
    r"^(?:Error:\s*)?WebSocket connection to 'wss://[^'\s]+' failed: (?:Expected 101 status\s+code|Failed to connect)$",
    "Incomplete response returned",
    "ended without",
    "stream ended before message_stop",
    "stream ended before a terminal response event",
    "http2 request did not get a response",
    "stream disconnected before completion",
    "provider finish_reason: error",
    "returned an empty response",
    "stopped before completing the response",
    "cut short after the reply had begun",
    "ended the response before it was complete",
    "connection to the provider was reset",
    "reported a failure while generating the response",
    "pending stream has been canceled",
    "retry delay",
    r"^(?:Codex error: )?Unable to verify Daybreak Blue access\. Please try again\.(?:\nOpenAI request ID: [^\r\n]+)?$",
    "you can retry your request",
    "try your request again",
    "please retry your request",
    "repeat the request later",
    "ResourceExhausted",
    "subscription_sharing_usage_unavailable",
    "subscription_sharing_user_unavailable",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderErrorKind {
    None,
    QuotaExhausted,
    NonRetryable,
    RateLimited,
    ThroughputLimited,
    Transient,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderErrorClassification {
    pub kind: ProviderErrorKind,
    pub retryable: bool,
    pub rate_limited: bool,
    pub quota_exhausted: bool,
}

const fn classification(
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

const NONE: ProviderErrorClassification = classification(ProviderErrorKind::None, false, false, false);
const QUOTA_EXHAUSTED: ProviderErrorClassification =
    classification(ProviderErrorKind::QuotaExhausted, false, false, true);
const NON_RETRYABLE: ProviderErrorClassification = classification(ProviderErrorKind::NonRetryable, false, false, false);
const RATE_LIMITED: ProviderErrorClassification = classification(ProviderErrorKind::RateLimited, true, true, false);
const THROUGHPUT_LIMITED: ProviderErrorClassification =
    classification(ProviderErrorKind::ThroughputLimited, false, true, false);
const TRANSIENT: ProviderErrorClassification = classification(ProviderErrorKind::Transient, true, false, false);
const UNKNOWN: ProviderErrorClassification = classification(ProviderErrorKind::Unknown, false, false, false);

/// `/i` over ASCII-folded text: lowercase literal letters only, so escapes like `\S` keep their class.
fn build_provider_error_pattern(patterns: &[&str]) -> Regex {
    let mut source = String::new();
    let mut escaped = false;
    for character in patterns.join("|").chars() {
        source.push(if escaped {
            character
        } else {
            character.to_ascii_lowercase()
        });
        escaped = !escaped && character == '\\';
    }
    Regex::with_flags(&source, "").expect("frozen provider error patterns are valid")
}

fn quota_exhaustion_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| build_provider_error_pattern(QUOTA_EXHAUSTION_PATTERNS))
}

fn non_retryable_reason_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| build_provider_error_pattern(NON_RETRYABLE_REASON_PATTERNS))
}

fn rate_limit_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| build_provider_error_pattern(RATE_LIMIT_PATTERNS))
}

fn throughput_limit_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| build_provider_error_pattern(THROUGHPUT_LIMIT_PATTERNS))
}

fn transient_provider_error_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| build_provider_error_pattern(TRANSIENT_PROVIDER_ERROR_PATTERNS))
}

fn contains(pattern: &Regex, text: &JsString) -> bool {
    pattern.find_from_ucs2(text.units(), 0).next().is_some()
}

/// Identifies the canonical Codex cybersecurity restriction, including suffixes.
pub fn is_codex_cybersecurity_restriction(message: &AssistantMessage) -> bool {
    if message.stop_reason != StopReason::Error || message.api != "openai-codex-responses" {
        return false;
    }
    let Some(error_message) = &message.error_message else {
        return false;
    };
    error_message.starts_with(CODEX_CYBERSECURITY_RESTRICTION)
        || error_message.starts_with(format!("Codex error: {CODEX_CYBERSECURITY_RESTRICTION}"))
}

/// CLIProxyAPI appends " [credential errors: <account>: <error>; ...]" describing its other
/// accounts. That list says nothing about this response, so it never decides the category.
pub(super) fn without_proxy_credential_errors(error_text: &JsString) -> JsString {
    let marker: Vec<u16> = " [credential errors:".encode_utf16().collect();
    let units = error_text.units();
    let Some(start) = units.windows(marker.len()).position(|window| window == marker) else {
        return error_text.clone();
    };
    let end = units[start..]
        .iter()
        .rposition(|&unit| unit == u16::from(b']'))
        .map_or(units.len(), |offset| start + offset + 1);
    JsString::from_utf16([&units[..start], &units[end..]].concat())
}

/// Classifies a provider error string and optional HTTP status into one category.
pub fn classify_provider_error_text(error_text: &JsString, status: Option<f64>) -> ProviderErrorClassification {
    if error_text.is_empty() && status.is_none() {
        return NONE;
    }

    let own_error = without_proxy_credential_errors(error_text);
    let folded = super::error_body::fold_ascii_error_text(&own_error);
    if contains(quota_exhaustion_pattern(), &folded) {
        return QUOTA_EXHAUSTED;
    }
    if contains(non_retryable_reason_pattern(), &folded) {
        return NON_RETRYABLE;
    }
    if status == Some(429.0) || contains(rate_limit_pattern(), &folded) {
        return RATE_LIMITED;
    }
    if contains(throughput_limit_pattern(), &folded) {
        return THROUGHPUT_LIMITED;
    }
    if status.is_some_and(|status| RETRYABLE_HTTP_STATUSES.contains(&status))
        || contains(transient_provider_error_pattern(), &folded)
    {
        return TRANSIENT;
    }
    UNKNOWN
}

/// Classifies a failed assistant message into one canonical provider error category.
pub fn classify_provider_error(message: &AssistantMessage) -> ProviderErrorClassification {
    if message.stop_reason != StopReason::Error {
        return NONE;
    }
    let Some(error_message) = &message.error_message else {
        return NONE;
    };
    if error_message.is_empty() {
        return NONE;
    }
    if is_codex_cybersecurity_restriction(message) {
        return NON_RETRYABLE;
    }
    classify_provider_error_text(error_message, None)
}

pub fn is_quota_exhaustion_error_text(error_text: &JsString) -> bool {
    classify_provider_error_text(error_text, None).quota_exhausted
}

pub fn is_quota_exhaustion_error(message: &AssistantMessage) -> bool {
    classify_provider_error(message).quota_exhausted
}

pub fn is_rate_limit_error_text(error_text: &JsString) -> bool {
    classify_provider_error_text(error_text, None).rate_limited
}

pub fn is_rate_limit_error(message: &AssistantMessage) -> bool {
    classify_provider_error(message).rate_limited
}

pub fn is_retryable_http_error(status: f64, error_text: &JsString) -> bool {
    classify_provider_error_text(error_text, Some(status)).retryable
}

/// Classifies whether a failed assistant message looks like a transient provider
/// or transport error.
pub fn is_retryable_assistant_error(message: &AssistantMessage) -> bool {
    classify_provider_error(message).retryable
}
