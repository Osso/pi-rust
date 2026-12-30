use std::sync::{Arc, OnceLock};

use pi_js_compat::date::date_parse;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::number::parse_number;
use pi_js_compat::string::js_trim;

use crate::request::now_millis;
use crate::utils::provider_retry::{ProviderErrorHeaders, ProviderRequestError};

pub use crate::utils::provider_retry::DEFAULT_MAX_RETRY_DELAY_MS;

const RETRY_AFTER_TEXT_PATTERN: &str = r"\b(?:(?:try again|retry) in|reset after)\s+~?(?=\d+\s*[hm]|\d+(?:\.\d+)?\s*s)(?:(\d+)\s*h)?\s*(?:(\d+)\s*m(?:in(?:ute)?s?)?)?\s*(?:(\d+(?:\.\d+)?)\s*s)?\b";
const RETRY_INFO_DELAY_PATTERN: &str = r#""retryDelay"\s*:\s*"(\d+(?:\.\d+)?)s""#;

fn retry_after_text_pattern() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| JsRegex::with_flags(RETRY_AFTER_TEXT_PATTERN, "i").expect("retry-after pattern is valid"))
}

fn retry_info_delay_pattern() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| JsRegex::with_flags(RETRY_INFO_DELAY_PATTERN, "i").expect("retry info pattern is valid"))
}

/// Parse provider retry headers, preferring milliseconds, then seconds, then an HTTP date.
pub fn get_retry_after_ms(headers: Option<&ProviderErrorHeaders>) -> Option<f64> {
    let headers = headers?;
    let milliseconds = headers
        .get("retry-after-ms")
        .map(js_trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = milliseconds {
        let milliseconds = parse_number(value);
        if milliseconds.is_finite() {
            return Some(milliseconds.max(0.0));
        }
    }

    let retry_after = headers
        .get("retry-after")
        .map(js_trim)
        .filter(|value| !value.is_empty())?;
    let seconds = parse_number(retry_after);
    if seconds.is_finite() {
        return Some((seconds * 1000.0).max(0.0));
    }

    let date = date_parse(retry_after);
    if date.is_nan() {
        return None;
    }
    Some((date - now_millis() as f64).max(0.0))
}

/// Parse a provider-stated delay such as `Please try again in 2m4s.`
pub fn get_retry_after_ms_from_text(text: Option<&JsString>) -> Option<f64> {
    let text = Arc::new(text.filter(|text| !text.is_empty())?.clone());
    if let Some(captures) = retry_after_text_pattern().captures_from_shared(&text, 0) {
        let has_delay = (1..=3).any(|index| captures.get(index).is_some());
        if has_delay {
            let hours = capture_number(&captures, 1).unwrap_or(0.0);
            let minutes = capture_number(&captures, 2).unwrap_or(0.0);
            let seconds = capture_number(&captures, 3).unwrap_or(0.0);
            let delay = hours * 3_600_000.0 + minutes * 60_000.0 + seconds * 1000.0;
            return delay.is_finite().then_some(delay.max(0.0).round());
        }
    }

    let captures = retry_info_delay_pattern().captures_from_shared(&text, 0)?;
    let seconds = capture_number(&captures, 1)?;
    let delay = seconds * 1000.0;
    delay.is_finite().then_some(delay.max(0.0).round())
}

/// Split the aggregate cooldown scope into the model and any reported provider clause.
pub(crate) fn split_model_cooldown_scope(scope: &str) -> Option<(&str, &str)> {
    let scope = scope.strip_prefix("All credentials for model ")?;
    let (model, provider_clause) = scope.split_once(" are cooling down")?;
    if provider_clause.is_empty() || provider_clause.starts_with(" via provider ") {
        Some((model, provider_clause))
    } else {
        None
    }
}

/// Longest time that one failed reply holds automatic messages. Credentials can return before the
/// stated reset, and the mailbox deletes messages after 24 hours.
const MAX_COOLDOWN_HOLD_MS: f64 = 3_600_000.0;

/// End of the message hold after a reply failed because every credential of the model is cooling down or the quota
/// is used up, with a stated reset. The saved reply gives the start and the delay, so a session wake or a restart
/// does not extend the hold.
pub fn model_credential_cooldown_until(message: &crate::types::AssistantMessage) -> Option<f64> {
    if message.stop_reason != crate::types::StopReason::Error {
        return None;
    }
    let delay = message.retry_after_ms.filter(|delay| *delay > 0.0)?;
    let text = message.error_message.as_ref()?.to_utf8_lossy();
    let cooling_down = text
        .split_once("All credentials for model ")
        .is_some_and(|(_, scope)| scope.contains(" are cooling down"));
    (cooling_down || crate::utils::retry::classify_provider_error(message).quota_exhausted)
        .then_some(message.timestamp + delay.min(MAX_COOLDOWN_HOLD_MS))
}

fn capture_number(captures: &pi_js_compat::js_regex::JsCaptures, index: usize) -> Option<f64> {
    let text = captures.get(index)?.text().to_utf8().ok()?;
    Some(parse_number(&text))
}

/// Read a retry delay from SDK headers, then fall back to a provider error message.
pub fn get_error_retry_after_ms(headers: Option<&ProviderErrorHeaders>, message: Option<&JsString>) -> Option<f64> {
    get_retry_after_ms(headers).or_else(|| get_retry_after_ms_from_text(message))
}

pub(crate) fn provider_request_retry_after_ms<E>(error: &ProviderRequestError<E>) -> Option<f64> {
    match error {
        ProviderRequestError::Provider(error) => get_error_retry_after_ms(Some(&error.headers), Some(&error.message)),
        ProviderRequestError::RetryDelayLimit(error) => get_retry_after_ms_from_text(Some(&error.message())),
        ProviderRequestError::Other(_) | ProviderRequestError::Abort(_) => None,
    }
}
