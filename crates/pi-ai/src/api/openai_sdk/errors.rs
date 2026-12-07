//! SDK, request and callback error formatting, and provider errors built from HTTP response bodies.

use super::*;

/// Format an SDK failure the way the provider modules do: SDK errors go through
/// `normalizeProviderError` + `formatProviderError`, other messages verbatim.
pub fn format_sdk_error(error: &SdkError, prefix: Option<&str>) -> JsString {
    match error {
        SdkError::Provider(error) => {
            let normalized = normalized_provider_error(error);
            crate::utils::error_body::format_provider_error(&normalized, prefix)
        }
        SdkError::Message(message) => message.clone(),
    }
}

fn provider_error_input_from_native_error(
    error: pi_js_compat::node_error::NativeNodeError,
) -> crate::utils::error_body::ProviderErrorInput {
    use crate::utils::error_body::{ErrorBody, ProviderError, ProviderErrorInput};

    let cause = error
        .cause()
        .and_then(crate::utils::error_body::provider_error_cause_from_abort_reason);
    let fields = error.value();
    let number = |name| fields.get(name).and_then(JsValue::as_f64);
    let nested_number = |name, key| {
        fields
            .get(name)
            .and_then(|value| value.get(key))
            .and_then(JsValue::as_f64)
    };
    let provider_error = Box::new(ProviderError {
        message: error.message,
        status_code: number("statusCode"),
        status: number("status"),
        body: fields.get("body").cloned().map(ErrorBody::Json),
        error: fields.get("error").cloned(),
        metadata_http_status_code: nested_number("$metadata", "httpStatusCode"),
        response_status_code: nested_number("$response", "statusCode"),
        response_body: fields
            .get("$response")
            .and_then(|value| value.get("body"))
            .cloned()
            .map(ErrorBody::Json),
    });
    match cause {
        Some(cause) => ProviderErrorInput::ErrorWithCause(provider_error, cause),
        None => ProviderErrorInput::Error(provider_error),
    }
}

/// Preserve the thrown value and SDK-shaped fields at a provider's callback catch.
pub(crate) fn format_callback_error(error: &CallbackError, prefix: Option<&str>) -> JsString {
    use crate::utils::error_body::{ProviderErrorInput, format_provider_error, normalize_provider_error};
    use pi_js_compat::abort::AbortReason;

    let input = match error.thrown_value() {
        AbortReason::Value(value) => ProviderErrorInput::Value(value),
        AbortReason::Error(error) | AbortReason::DomException(error) => provider_error_input_from_native_error(error),
    };
    format_provider_error(&normalize_provider_error(&input), prefix)
}

/// Format a retry-layer failure (`ProviderRequestError<CallbackError>`).
pub fn format_request_error(error: &ProviderRequestError<CallbackError>, prefix: Option<&str>) -> JsString {
    match error {
        ProviderRequestError::Provider(error) => {
            let normalized = normalized_provider_error(error);
            crate::utils::error_body::format_provider_error(&normalized, prefix)
        }
        ProviderRequestError::Other(error) => error.message.clone(),
        ProviderRequestError::Abort(_) => "Request was aborted.".into(),
        ProviderRequestError::RetryDelayLimit(error) => error.message(),
    }
}

fn normalized_provider_error(error: &ProviderError) -> crate::utils::error_body::NormalizedProviderError {
    let body = error.body.as_ref().map(|body| {
        crate::utils::error_body::truncate_error_text(
            &body.trim(),
            crate::utils::error_body::MAX_PROVIDER_ERROR_BODY_CHARS,
        )
    });
    let body = body.filter(|body| !body.is_empty());
    crate::utils::error_body::NormalizedProviderError {
        status: error.status,
        message_carries_body: body.as_ref().is_none_or(|body| error.message.contains(body)),
        body,
        message: error.message.clone(),
    }
}

/// Build the SDK's API error from the HTTP status and response text.
pub fn provider_error_from_body(status: u16, body: impl Into<JsString>) -> ProviderError {
    let body = body.into();
    let parsed = pi_js_compat::js_json::parse_lossless(&body).ok();
    let inner = parsed.as_ref().and_then(|value| value.get("error"));
    let has_truthy_json = parsed.as_ref().is_some_and(is_truthy_ingress);
    let raw_message = (!has_truthy_json).then_some(body);
    ProviderError {
        message: make_api_error_message(Some(status), inner, raw_message),
        status: Some(f64::from(status)),
        headers: ProviderErrorHeaders::new(),
        body: inner
            .filter(|error| is_plain_non_empty_object(error))
            .map(|error| pi_js_compat::js_json::stringify_lossless(error).into()),
        inner_error: inner.cloned().map(Box::new),
    }
}
