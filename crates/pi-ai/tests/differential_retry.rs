use crate::shared_json_compare as json_compare;
use crate::shared_oracle as oracle;

use pi_ai::types::AssistantMessage;
use pi_ai::utils::retry::{
    classify_provider_error, classify_provider_error_text, is_codex_cybersecurity_restriction,
    is_quota_exhaustion_error, is_quota_exhaustion_error_text, is_rate_limit_error, is_rate_limit_error_text,
    is_retryable_assistant_error, is_retryable_http_error,
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn response(stop_reason: &str, error_message: Option<&str>, _text: &str) -> Value {
    let mut value = serde_json::to_value(AssistantMessage::empty("openai-completions", "test", "model", 1.0)).unwrap();
    value["stopReason"] = json!(stop_reason);
    if let Some(error) = error_message {
        value["errorMessage"] = json!(error);
    }
    value
}

fn append_error_text_variations(messages: &mut Vec<Value>) {
    for text in [
        "429",
        "500",
        "502",
        "503",
        "504",
        "server error",
        "internal error",
        "provider returned error",
        "network error",
        "connection error",
        "connection lost",
        "time out",
        "Incomplete response returned",
        "stream ended before a terminal response event",
    ] {
        messages.push(response("error", Some(text), ""));
        messages.push(response(
            "error",
            Some(&format!("prefix {} suffix", text.to_uppercase())),
            "",
        ));
    }
    for text in [
        "GoUsageLimitError",
        "FreeUsageLimitError",
        "Monthly usage limit reached",
        "available balance",
        "insufficient_quota",
        "out of budget",
        "quota exceeded",
        "billing",
        "Incomplete response returned, reason: max_output_tokens",
        "Incomplete response returned, reason: content_filter",
    ] {
        messages.push(response(
            "error",
            Some(&format!("503 {} timeout", text.to_uppercase())),
            "",
        ));
    }
    for stem in [
        "rate|limit",
        "service|unavailable",
        "server|error",
        "internal|error",
        "provider|returned|error",
        "network|error",
        "connection|error",
        "connection|refused",
        "connection|lost",
        "upstream|connect",
        "websocket|closed",
        "websocket|error",
    ] {
        for separator in [
            "", " ", "-", "_", "X", "é", "😀", "\n", "\r", "\u{2028}", "\u{2029}", "  ",
        ] {
            messages.push(response("error", Some(&stem.replace('|', separator)), ""));
        }
    }
}

fn append_websocket_and_daybreak_variations(messages: &mut Vec<Value>, websocket: &str, daybreak: &str) {
    for text in [websocket, daybreak] {
        for suffix in ["", "x", "\n", "\r", "\r\n", "\u{2028}", "\u{2029}", "\n\n"] {
            messages.push(response("error", Some(&format!("{text}{suffix}")), ""));
        }
        messages.push(response("error", Some(&format!("prefix {text}")), ""));
        messages.push(response("error", Some(&text.to_uppercase()), ""));
    }
    for text in [
        "Error: WebSocket connection to 'wss://x' failed: Expected 101 status code",
        "Error:WebSocket connection to 'wss://x' failed: Expected 101 status code",
        "Error:  WebSocket connection to 'wss://x' failed: Expected 101 status  code",
        "WebSocket connection to 'wss://x' failed: Expected 101 statuscode",
        "WebSocket connection to 'wss://a'b' failed: Expected 101 status code",
        "providerreturned error",
        "provider returnederror",
        "Codex error: Unable to verify Daybreak Blue access. Please try again.\r\nOpenAI request ID: req_1",
        "Error:\tWebSocket connection to 'wss://x' failed: Expected 101 status\ncode",
        "WebSocket connection to 'ws://x' failed: Expected 101 status code",
        "WebSocket connection to 'wss://' failed: Expected 101 status code",
        "WebSocket connection to 'wss://a b' failed: Expected 101 status code",
        "WebSocket connection to 'wss://a\u{feff}b' failed: Expected 101 status code",
        "WebSocket connection to 'wss://a\u{85}b' failed: Expected 101 status code",
        "WebSocket connection to 'wss://x' failed: Expected 101 status\u{feff}code",
        "WebSocket connection to 'wss://x' failed: Expected 101 status\u{85}code",
        "Codex error: Unable to verify Daybreak Blue accessX Please try again.",
        "Codex error: Unable to verify Daybreak Blue access. Please try againX",
        "Codex error: Unable to verify Daybreak Blue access. Please try again.\nOpenAI request ID: req_1",
        "Codex error: Unable to verify Daybreak Blue access. Please try again.\nOpenAI request ID: ",
        "Codex error: Unable to verify Daybreak Blue access. Please try again.\nOpenAI request ID: req_1\nextra",
        "ſerver error",
        "socKet hang up",
        "503 bılling",
        "unrecognized",
        "",
    ] {
        messages.push(response("error", Some(text), ""));
    }
}

fn append_stop_reason_matrix(messages: &mut Vec<Value>) {
    for stop in ["stop", "length", "toolUse", "aborted", "error"] {
        for text in [None, Some(""), Some("503")] {
            messages.push(response(stop, text, ""));
        }
        for api in ["openai-codex-responses", "openai-responses", "OPENAI-CODEX-RESPONSES"] {
            for text in [None, Some("")] {
                let mut value = response(stop, text, "");
                value["api"] = json!(api);
                messages.push(value);
            }
            for text in [
                "This content was flagged for possible cybersecurity risk.",
                "This content was flagged for possible cybersecurity risk. 503 request-id",
                "Codex error: This content was flagged for possible cybersecurity risk. timeout",
                "this content was flagged for possible cybersecurity risk. 503",
                "prefix This content was flagged for possible cybersecurity risk. 503",
                " This content was flagged for possible cybersecurity risk. 503",
                "Codex error:  This content was flagged for possible cybersecurity risk. 503",
                "This content was flagged for possible cybersecurity riskX 503",
            ] {
                let mut value = response(stop, Some(text), "");
                value["api"] = json!(api);
                messages.push(value);
            }
        }
    }
}

fn append_whitespace_and_request_id_variations(messages: &mut Vec<Value>, websocket: &str, daybreak: &str) {
    for whitespace in [
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{200a}', '\u{2028}', '\u{2029}',
        '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}', '\u{85}', '\u{180e}', '\u{200b}',
    ] {
        for text in [
            format!("Error:{whitespace}WebSocket connection to 'wss://x' failed: Expected 101 status code"),
            format!("WebSocket connection to 'wss://x' failed: Expected 101 status{whitespace}code"),
            format!("WebSocket connection to 'wss://a{whitespace}b' failed: Expected 101 status code"),
        ] {
            messages.push(response("error", Some(&text), ""));
        }
    }
    for api in ["openai-codex-responses", "openai-responses", "OPENAI-CODEX-RESPONSES"] {
        for text in [websocket, daybreak] {
            let mut value = response("error", Some(text), "");
            value["api"] = json!(api);
            messages.push(value);
        }
    }
    for request_id in ["req_1", "req_1\n", "req_1\r", "req_1\r\n", "😀", "req\u{2028}id", " "] {
        let text = format!("{daybreak}\nOpenAI request ID: {request_id}");
        messages.push(response("error", Some(&text), ""));
    }
}

fn classification_messages() -> Vec<Value> {
    let mut messages: Vec<Value> = [
        "Incomplete response returned, reason: max_output_tokens",
        "Incomplete response returned, reason: unknown",
        "Incomplete response returned, reason: content_filter",
        "OpenAI Responses stream ended before a terminal response event",
        "The server had an error while processing your request. Sorry about that!",
        "An error occurred while processing your request. You can retry your request, or contact us through our help center at help.openai.com if the error persists. Please include the request ID req_******** in your message.",
        "{\"message\":\"The system encountered an unexpected error during processing. Try your request again.\"}",
        "ResourceExhausted: Worker local total request limit reached (288/48)",
        "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()",
        "Error: exceeded request buffer limit while retrying upstream",
        "The pending stream has been canceled (caused by: getaddrinfo ENOTFOUND bedrock-runtime.us-east-1.amazonaws.com)",
        "connect ENOTFOUND api.example.com",
        "EAI_AGAIN api.example.com",
        "getaddrinfo failed for api.example.com",
        "429 quota exceeded",
        "Your request rate increased too quickly",
        "Request rate increased too quickly. To ensure system stability, please adjust your client logic to scale requests more smoothly over time.",
        "waited 73.4s in queue, reaching this model's admission ceiling of 60s; retry after the hinted delay",
        "Cloudflare error 525",
        "The provider is temporarily unavailable. Retry shortly.",
        r#"{"type":"error","error":{"type":"api_error","message":"Unable to complete this request right now. Please try again."}}"#,
        "Provider finish_reason: error",
        "Provider returned an empty response",
        "upstream_error: upstream SSE stream failed",
        "upstream_error: invalid model",
        "Upstream error from Relace: The model stopped before completing the response.",
        "The provider ended the response before it was complete.",
        "The connection to the provider was reset. Retry shortly.",
        "The provider reported a failure while generating the response.",
        "Unable to verify Daybreak Blue access. Please try again.",
        "Unable to process request. Repeat the request later.",
        "overloaded_error",
        "524 status code (no body)",
        "insufficient_quota",
        "Monthly usage limit reached",
        "GoUsageLimitError",
        "FreeUsageLimitError",
        "available balance",
        "out of budget",
        "quota exceeded",
        "billing",
        "rate limit",
        "too many requests",
        "service unavailable",
        "connection refused",
        "other side closed",
        "fetch failed",
        "upstream connect error",
        "reset before headers",
        "socket hang up",
        "closed unexpectedly",
        "timed out",
        "timeout",
        "terminated",
        "websocket closed",
        "websocket error",
        "ended without",
        "stream ended before message_stop",
        "http2 request did not get a response",
        "retry delay",
        "please retry your request",
    ]
    .into_iter()
    .map(|message| response("error", Some(message), ""))
    .collect();
    append_error_text_variations(&mut messages);
    let websocket = "WebSocket connection to 'wss://example.com/path' failed: Expected 101 status code";
    let daybreak = "Codex error: Unable to verify Daybreak Blue access. Please try again.";
    append_websocket_and_daybreak_variations(&mut messages, websocket, daybreak);
    append_stop_reason_matrix(&mut messages);
    append_whitespace_and_request_id_variations(&mut messages, websocket, daybreak);
    eprintln!("{} source classifier requests (both exports)", messages.len());
    messages
}

#[test]
fn frozen_retry_classifiers_match_source() {
    let mut oracle = oracle::TsOracle::spawn("retry-oracle.ts", "packages/ai/src/utils/retry.ts");
    for (id, message) in classification_messages().into_iter().enumerate() {
        let native: AssistantMessage = serde_json::from_value(message.clone()).unwrap();
        let expected = oracle.request(&json!({"id": id, "message": message}));
        let classification = classify_provider_error(&native);
        let observed = json!({"id": id, "ok": true, "output": {"retryable": is_retryable_assistant_error(&native), "cybersecurity": is_codex_cybersecurity_restriction(&native), "classification": classification, "quotaExhaustion": is_quota_exhaustion_error(&native), "rateLimit": is_rate_limit_error(&native)}});
        json_compare::assert_json_eq_ordered(&observed, &expected, &format!("request {id}: {message}"));
    }
}

#[test]
fn frozen_provider_error_text_and_http_classifiers_match_source() {
    let cases = [
        ("GoUsageLimitError: {\"type\":\"GoUsageLimitError\"}", None),
        ("OpenAI API error (429): {\"code\":\"credit_balance_exhausted\"}", None),
        ("{\"error\":{\"message\":\"Insufficient Balance\"}}", None),
        ("OpenRouter 402: Insufficient credits", None),
        ("402 This request requires more credits", None),
        ("You have hit your ChatGPT usage limit", None),
        (
            "OpenAI API error (429): Rate limit on tokens per min; https://platform.openai.com/account/billing",
            None,
        ),
        ("Request too large on tokens per min", None),
        ("Claude rate limit (five_hour): You're out of extra usage", None),
        ("503 Service Unavailable", None),
        ("401 Unauthorized: invalid_api_key", None),
        ("upstream temporarily unavailable", Some(503.0)),
        ("Please slow down", Some(429.0)),
        ("https://platform.openai.com/account/billing", Some(429.0)),
        ("insufficient_quota", Some(429.0)),
        ("You have hit your ChatGPT usage limit", Some(429.0)),
        ("requires more credits", Some(402.0)),
        ("Unauthorized", Some(401.0)),
        ("Incomplete response returned, reason: content_filter", Some(503.0)),
    ];
    let mut oracle = oracle::TsOracle::spawn("retry-oracle.ts", "packages/ai/src/utils/retry.ts");
    for (id, (text_source, status)) in cases.into_iter().enumerate() {
        let text = JsString::from(text_source);
        let classification = classify_provider_error_text(&text, status);
        let mut request = json!({"id": id, "text": text_source});
        if let Some(status) = status {
            request["status"] = json!(status);
        }
        let expected = oracle.request(&request);
        let observed = json!({
            "id": id,
            "ok": true,
            "output": {
                "classification": classification,
                "quotaExhaustionText": is_quota_exhaustion_error_text(&text),
                "rateLimitText": is_rate_limit_error_text(&text),
                "retryableHttp": status.map(|status| is_retryable_http_error(status, &text)),
            }
        });
        json_compare::assert_json_eq_ordered(&observed, &expected, &format!("request {id}: {text_source}"));
    }
}
