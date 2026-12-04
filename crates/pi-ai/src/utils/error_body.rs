use std::borrow::Cow;

use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue as Value};

use pi_js_compat::{js_json, number::js_number_to_string};

pub const MAX_PROVIDER_ERROR_BODY_CHARS: usize = 4000;
const MAX_CAUSE_DEPTH: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedProviderError {
    pub status: Option<f64>,
    pub body: Option<JsString>,
    pub message: JsString,
    pub message_carries_body: bool,
}

/// Raw HTTP body shape carried by an SDK error.
///
/// Callers pass text or already-parsed JSON. JSON strings have the same
/// selection semantics as `Text`; JSON arrays and objects retain their shape.
#[derive(Debug, Clone, PartialEq)]
pub enum ErrorBody {
    Text(JsString),
    Json(Value),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderError {
    pub message: JsString,
    pub status_code: Option<f64>,
    pub status: Option<f64>,
    pub body: Option<ErrorBody>,
    pub error: Option<Value>,
    pub metadata_http_status_code: Option<f64>,
    pub response_status_code: Option<f64>,
    pub response_body: Option<ErrorBody>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderErrorCause {
    pub name: Option<JsString>,
    pub message: JsString,
    pub code: Option<Value>,
    pub cause: Option<Box<ProviderErrorCause>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProviderErrorInput {
    Error(Box<ProviderError>),
    ErrorWithCause(Box<ProviderError>, Box<ProviderErrorCause>),
    Value(Value),
}

pub fn normalize_provider_error(input: &ProviderErrorInput) -> NormalizedProviderError {
    match input {
        ProviderErrorInput::Value(value) => NormalizedProviderError {
            status: None,
            body: None,
            message: safe_json_stringify(value),
            message_carries_body: false,
        },
        ProviderErrorInput::Error(error) => normalize_error(error, None),
        ProviderErrorInput::ErrorWithCause(error, cause) => normalize_error(error, Some(cause)),
    }
}

fn normalize_error(error: &ProviderError, cause: Option<&ProviderErrorCause>) -> NormalizedProviderError {
    let status = extract_status(error);
    let body = extract_body(error);
    let message_carries_body = body.as_ref().is_none_or(|body| error.message.contains(body));
    let message = if status.is_none() && body.is_none() {
        with_cause_detail(&error.message, cause)
    } else {
        error.message.clone()
    };
    NormalizedProviderError {
        status,
        body,
        message,
        message_carries_body,
    }
}

fn extract_status(error: &ProviderError) -> Option<f64> {
    error
        .status_code
        .or(error.status)
        .or(error.metadata_http_status_code)
        .or(error.response_status_code)
}

fn extract_body(error: &ProviderError) -> Option<JsString> {
    let body_text = pick_body_text(error)?;
    let trimmed = body_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_error_text(&trimmed, MAX_PROVIDER_ERROR_BODY_CHARS))
}

fn pick_body_text(error: &ProviderError) -> Option<JsString> {
    if let Some(ErrorBody::Text(text) | ErrorBody::Json(Value::String(text))) = &error.body {
        return Some(text.clone());
    }
    if let Some(value) = &error.error
        && is_non_empty_object(value)
    {
        return Some(safe_json_stringify(value));
    }
    match &error.response_body {
        Some(ErrorBody::Text(text) | ErrorBody::Json(Value::String(text))) => Some(text.clone()),
        Some(ErrorBody::Json(value)) if is_non_empty_object(value) => Some(safe_json_stringify(value)),
        _ => None,
    }
}

fn is_non_empty_object(value: &Value) -> bool {
    matches!(value, Value::Object(object) if !object.is_empty())
}

pub fn provider_error_cause_from_abort_reason(reason: &AbortReason) -> Option<Box<ProviderErrorCause>> {
    provider_error_cause_from_abort_reason_at_depth(reason, 0)
}

fn provider_error_cause_from_abort_reason_at_depth(
    reason: &AbortReason,
    depth: usize,
) -> Option<Box<ProviderErrorCause>> {
    if depth >= MAX_CAUSE_DEPTH {
        return None;
    }
    let error = match reason {
        AbortReason::Error(error) | AbortReason::DomException(error) => error,
        AbortReason::Value(_) => return None,
    };
    Some(Box::new(ProviderErrorCause {
        name: Some(error.name.clone()),
        message: error.message.clone(),
        code: error.value().get("code").cloned(),
        cause: error
            .cause()
            .and_then(|cause| provider_error_cause_from_abort_reason_at_depth(cause, depth + 1)),
    }))
}

fn deepest_cause(cause: Option<&ProviderErrorCause>) -> Option<&ProviderErrorCause> {
    let mut current = cause;
    let mut deepest = None;
    for _ in 0..MAX_CAUSE_DEPTH {
        let Some(cause) = current else {
            break;
        };
        deepest = Some(cause);
        current = cause.cause.as_deref();
    }
    deepest
}

fn format_deepest_cause(cause: &ProviderErrorCause) -> JsString {
    let mut detail = if cause.message.is_empty() {
        cause.name.clone().unwrap_or_default()
    } else {
        cause.message.clone()
    }
    .trim();
    let code = match &cause.code {
        Some(Value::String(code)) => Some(code.clone()),
        Some(Value::Number(code)) => Some(js_number_to_string(*code).into()),
        _ => None,
    };
    if let Some(code) = code
        && !detail.contains(&code)
    {
        detail = if detail.is_empty() {
            code
        } else {
            JsString::join([detail, " (".into(), code, ")".into()], "")
        };
    }
    detail
}

pub fn with_cause_detail(message: &JsString, cause: Option<&ProviderErrorCause>) -> JsString {
    let Some(cause) = deepest_cause(cause) else {
        return message.clone();
    };
    let detail = format_deepest_cause(cause);
    if detail.is_empty() || message.contains(&detail) {
        return message.clone();
    }
    if message.is_empty() {
        detail
    } else {
        JsString::join([message.clone(), ": ".into(), detail], "")
    }
}

fn format_statusless_body(normalized: &NormalizedProviderError, prefix: Option<&str>) -> Option<JsString> {
    if normalized.status.is_some() || normalized.message_carries_body {
        return None;
    }
    let body = normalized.body.as_ref()?;
    let message = JsString::join([normalized.message.clone(), ": ".into(), body.clone()], "");
    Some(prefix.map_or(message.clone(), |prefix| {
        JsString::join([prefix.into(), ": ".into(), message], "")
    }))
}

pub fn format_provider_error(normalized: &NormalizedProviderError, prefix: Option<&str>) -> JsString {
    if let Some(message) = format_statusless_body(normalized, prefix) {
        return message;
    }

    let carries_body = normalized.message_carries_body || normalized.status.is_none() || normalized.body.is_none();

    if carries_body {
        return match (prefix, normalized.status) {
            (Some(prefix), Some(status)) => JsString::join(
                [
                    JsString::from(format!("{prefix} ({}): ", js_number_to_string(status))),
                    normalized.message.clone(),
                ],
                "",
            ),
            _ => normalized.message.clone(),
        };
    }

    let status = normalized.status.expect("status is present when the body is surfaced");
    let body = normalized.body.as_ref().expect("body is present when it is surfaced");
    match prefix {
        Some(prefix) => JsString::join(
            [
                JsString::from(format!("{prefix} ({}): ", js_number_to_string(status))),
                body.clone(),
            ],
            "",
        ),
        None => JsString::join(
            [
                JsString::from(format!("{}: ", js_number_to_string(status))),
                body.clone(),
            ],
            "",
        ),
    }
}

pub fn truncate_error_text(text: &JsString, max_chars: usize) -> JsString {
    if text.len() <= max_chars {
        return text.clone();
    }
    JsString::join(
        [
            text.slice(0, max_chars),
            format!("... [truncated {} chars]", text.len() - max_chars).into(),
        ],
        "",
    )
}

pub fn safe_json_stringify(value: &Value) -> JsString {
    js_json::stringify_lossless(value).into()
}

/// These provider patterns contain ASCII letters only. JS non-Unicode `/i`
/// never folds a non-ASCII code unit into an ASCII letter.
pub(crate) fn fold_ascii_error_text(text: &JsString) -> Cow<'_, JsString> {
    let uppercase = u16::from(b'A')..=u16::from(b'Z');
    let Some(first) = text.units().iter().position(|unit| uppercase.contains(unit)) else {
        return Cow::Borrowed(text);
    };
    let mut units = text.units().to_vec();
    for unit in &mut units[first..] {
        if uppercase.contains(unit) {
            *unit += u16::from(b'a' - b'A');
        }
    }
    Cow::Owned(JsString::from_utf16(units))
}
