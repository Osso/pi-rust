//! Codex HTTP error-body parsing and request-id formatting.

use super::*;

pub(super) struct ParsedErrorResponse {
    pub(super) message: JsValue,
    pub(super) friendly_message: Option<JsString>,
    pub(super) request_id: Option<JsString>,
}

fn trimmed_request_id(value: Option<&JsValue>) -> Option<JsString> {
    value
        .and_then(JsValue::as_string)
        .map(JsString::trim)
        .filter(|id| !id.is_empty())
}

pub(super) fn extract_codex_request_id(event: &JsValue) -> Option<JsString> {
    if let Some(headers) = event.get("headers").and_then(JsValue::as_object) {
        let header = pi_js_compat::js_json::object_entries_lossless(headers)
            .into_iter()
            .find(|(name, _)| name.to_lowercase() == "x-request-id");
        if let Some(id) = trimmed_request_id(header.map(|(_, value)| value)) {
            return Some(id);
        }
    }
    let response = event.get("response");
    for value in [
        Some(event),
        event.get("error"),
        response,
        response.and_then(|response| response.get("error")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(id) = trimmed_request_id(value.get("request_id")) {
            return Some(id);
        }
    }
    None
}

pub(super) fn format_codex_request_id(message: JsString, request_id: Option<&JsString>) -> JsString {
    match request_id.map(JsString::trim).filter(|id| !id.is_empty()) {
        Some(id) => pi_js_compat::js_format!("{}\nOpenAI request ID: {}", message, id),
        None => message,
    }
}

pub(super) fn codex_conversion_error(message: &'static str) -> CallbackError {
    pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .into()
}

/// "You have hit your ChatGPT usage limit" text with the optional plan and reset time.
fn usage_limit_message(error: &JsValue) -> Result<JsString, CallbackError> {
    use pi_js_compat::js_json::{is_truthy, to_js_number};
    let plan = match error.get("plan_type").filter(|value| is_truthy(value)) {
        Some(JsValue::String(plan)) => pi_js_compat::js_format!(" ({} plan)", plan.to_lowercase()),
        Some(_) => return Err(codex_conversion_error("err.plan_type.toLowerCase is not a function")),
        None => JsString::default(),
    };
    let when = match error.get("resets_at").filter(|value| is_truthy(value)) {
        Some(reset) => {
            let reset = to_js_number(reset).map_err(codex_conversion_error)?;
            let minutes = pi_js_compat::number::math_round((reset * 1000.0 - now_millis() as f64) / 60_000.0);
            let minutes = pi_js_compat::number::js_math_max(0.0, minutes);
            JsString::from(format!(
                " Try again in ~{} min.",
                pi_js_compat::number::js_number_to_string(minutes)
            ))
        }
        None => JsString::default(),
    };
    Ok(pi_js_compat::js_format!("You have hit your ChatGPT usage limit{}.{}", plan, when).trim())
}

fn apply_http_error_fields(parsed: &JsValue, status: u16, info: &mut ParsedErrorResponse) -> Result<(), CallbackError> {
    use pi_js_compat::js_json::{is_truthy, to_js_string};
    info.request_id = extract_codex_request_id(parsed);
    let Some(error) = parsed.get("error").filter(|value| is_truthy(value)) else {
        return Ok(());
    };
    let empty_code = JsValue::String(JsString::default());
    let code = error
        .get("code")
        .filter(|value| is_truthy(value))
        .or_else(|| error.get("type").filter(|value| is_truthy(value)))
        .unwrap_or(&empty_code);
    let code = to_js_string(code).map_err(codex_conversion_error)?;
    let folded = crate::utils::error_body::fold_ascii_error_text(&code);
    let usage_limit = ["usage_limit_reached", "usage_not_included", "rate_limit_exceeded"]
        .iter()
        .any(|pattern| folded.contains(*pattern));
    if usage_limit || status == 429 {
        info.friendly_message = Some(usage_limit_message(error)?);
    }
    if let Some(message) = error.get("message").filter(|value| is_truthy(value)) {
        info.message = message.clone();
    } else if let Some(friendly) = &info.friendly_message {
        info.message = JsValue::String(friendly.clone());
    }
    Ok(())
}

pub(super) fn parse_error_response(status: u16, status_text: &str, raw: &str) -> ParsedErrorResponse {
    let message = if !raw.is_empty() {
        raw
    } else if !status_text.is_empty() {
        status_text
    } else {
        "Request failed"
    };
    let mut info = ParsedErrorResponse {
        message: JsValue::String(message.into()),
        friendly_message: None,
        request_id: None,
    };
    if let Ok(parsed) = pi_js_compat::js_json::parse_lossless(raw) {
        // Retain fields already assigned (notably request_id) on JSON or coercion failure,
        // rather than validating a schema first.
        if apply_http_error_fields(&parsed, status, &mut info).is_err() {
            return info;
        }
    }
    info
}
