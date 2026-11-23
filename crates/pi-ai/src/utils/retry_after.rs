use std::sync::OnceLock;

use pi_js_compat::date::date_parse;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::number::parse_number;

use crate::request::now_millis;
use crate::utils::provider_retry::ProviderErrorHeaders;

pub use crate::utils::provider_retry::DEFAULT_MAX_RETRY_DELAY_MS;

const RETRY_AFTER_TEXT_PATTERN: &str = r"\btry again in\s+(?:(\d+)\s*h)?\s*(?:(\d+)\s*m)?\s*(?:(\d+(?:\.\d+)?)\s*s)";

fn retry_after_text_pattern() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| JsRegex::with_flags(RETRY_AFTER_TEXT_PATTERN, "i").expect("retry-after pattern is valid"))
}

/// Parse provider retry headers, preferring milliseconds, then seconds, then an HTTP date.
pub fn get_retry_after_ms(headers: Option<&ProviderErrorHeaders>) -> Option<f64> {
    let headers = headers?;
    let milliseconds = headers
        .get("retry-after-ms")
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = milliseconds {
        let milliseconds = parse_number(value);
        if milliseconds.is_finite() {
            return Some(milliseconds.max(0.0));
        }
    }

    let retry_after = headers
        .get("retry-after")
        .map(str::trim)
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
    let text = text.filter(|text| !text.is_empty())?;
    let captures = retry_after_text_pattern().captures(text.clone())?;
    let hours = capture_number(&captures, 1).unwrap_or(0.0);
    let minutes = capture_number(&captures, 2).unwrap_or(0.0);
    let seconds = capture_number(&captures, 3)?;
    let delay = hours * 3_600_000.0 + minutes * 60_000.0 + seconds * 1000.0;
    delay.is_finite().then_some(delay.max(0.0))
}

fn capture_number(captures: &pi_js_compat::js_regex::JsCaptures, index: usize) -> Option<f64> {
    let text = captures.get(index)?.text().to_utf8().ok()?;
    Some(parse_number(&text))
}

/// Read a retry delay from SDK headers, then fall back to a provider error message.
pub fn get_error_retry_after_ms(headers: Option<&ProviderErrorHeaders>, message: Option<&JsString>) -> Option<f64> {
    get_retry_after_ms(headers).or_else(|| get_retry_after_ms_from_text(message))
}
