use std::sync::OnceLock;

use crate::types::{AssistantMessage, StopReason};

/// Patterns matching context-overflow error messages from different providers.
const OVERFLOW_PATTERNS: [&str; 29] = [
    r"prompt (?:is )?too long",
    r"prompt exceeds max length",
    r"request_too_large",
    r"\bdecoded body exceeds \d+ bytes\b",
    r"exceeded request buffer limit while retrying upstream",
    r"input is too long for requested model",
    r"exceeds the context window",
    r"exceeds (?:the )?(?:model'?s )?maximum context length(?: of [\d,]+ tokens?|\s*\([\d,]+\))",
    r"context window exceeded",
    r"input token count.*exceeds the maximum",
    r"maximum prompt length is \d+",
    r"reduce the length of the messages",
    r"maximum context length is \d+ tokens",
    r"exceeds (?:the )?maximum allowed input length of [\d,]+ tokens?",
    r"input \(\d+ tokens\) is longer than the model'?s context length \(\d+ tokens\)",
    r"exceeds the limit of \d+",
    r"exceeds the available context size",
    r"greater than the context length",
    r"context window exceeds limit",
    r"exceeded model token limit",
    r"too large for model with \d+ maximum context length",
    r"prompt has [\d,]+ tokens?, but the configured context size is [\d,]+ tokens?",
    r"model_context_window_exceeded",
    r"prompt too long; exceeded (?:max )?context length",
    r"range of input length should be",
    r"context[_ ]length[_ ]exceeded",
    r"too many tokens",
    r"token limit exceeded",
    r"^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))",
];

const CEREBRAS_BODYLESS_OVERFLOW_PATTERN: &str = r"^4(?:00|13)\s*(?:status code)?\s*\(no body\)";

/// Non-overflow errors that also match an overflow pattern. The service-unavailable phrase can
/// sit inside a JSON body after a status prefix, so it is not anchored; HTTP 503 uses the status
/// formats of the 413 rule.
const NON_OVERFLOW_PATTERNS: [&str; 5] = [
    r"^Throttling error:",
    r"service unavailable:",
    r"^(?:[\w -]+ API error \(503\):|503(?:\s|:|$))",
    r"rate limit",
    r"too many requests",
];

fn overflow_regexes() -> &'static Vec<regress::Regex> {
    static PATTERNS: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| OVERFLOW_PATTERNS.iter().map(|pattern| compile(pattern)).collect())
}

fn cerebras_bodyless_overflow_regex() -> &'static regress::Regex {
    static PATTERN: OnceLock<regress::Regex> = OnceLock::new();
    PATTERN.get_or_init(|| compile(CEREBRAS_BODYLESS_OVERFLOW_PATTERN))
}

fn non_overflow_regexes() -> &'static Vec<regress::Regex> {
    static PATTERNS: OnceLock<Vec<regress::Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| NON_OVERFLOW_PATTERNS.iter().map(|pattern| compile(pattern)).collect())
}

fn compile(pattern: &str) -> regress::Regex {
    regress::Regex::with_flags(&pattern.to_ascii_lowercase(), "").expect("overflow patterns are valid regexes")
}

/// Check if an assistant message represents a context overflow error.
pub fn is_context_overflow(message: &AssistantMessage, context_window: Option<f64>) -> bool {
    if message.stop_reason == StopReason::Error {
        let Some(text) = message.error_message.as_ref().filter(|text| !text.is_empty()) else {
            return false;
        };
        let own_error = super::retry::without_proxy_credential_errors(text);
        let folded = super::error_body::fold_ascii_error_text(&own_error);
        let matches = |pattern: &regress::Regex| pattern.find_from_ucs2(folded.units(), 0).next().is_some();
        if non_overflow_regexes().iter().any(matches) {
            return false;
        }
        return overflow_regexes().iter().any(matches)
            || (message.provider == "cerebras" && matches(cerebras_bodyless_overflow_regex()));
    }

    let Some(context_window) = context_window.filter(|window| *window != 0.0 && !window.is_nan()) else {
        return false;
    };
    let input_tokens = message.usage.input + message.usage.cache_read + message.usage.cache_write;

    if message.stop_reason == StopReason::Stop && input_tokens > context_window {
        return true;
    }

    message.stop_reason == StopReason::Length && message.usage.output == 0.0 && input_tokens >= context_window * 0.99
}

/// The overflow patterns, exposed for testing.
pub fn get_overflow_patterns() -> Vec<regress::Regex> {
    OVERFLOW_PATTERNS
        .iter()
        .map(|pattern| regress::Regex::with_flags(pattern, "i").expect("overflow patterns are valid regexes"))
        .collect()
}
