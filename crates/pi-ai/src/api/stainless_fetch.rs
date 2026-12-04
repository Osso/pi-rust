//! Shared observable fetchWithTimeout/castToError behavior of the pinned Stainless SDKs.
use crate::request::{CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse, read_body_text};
use crate::utils::abort::AbortError;
use crate::utils::error_body::{provider_error_cause_from_abort_reason, with_cause_detail};
use crate::utils::provider_retry::{ProviderError, ProviderErrorHeaders, ProviderRequestError};
use pi_js_compat::abort::{AbortController, AbortReason, AbortSignal};
use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const DEFAULT_TIMEOUT_MS: f64 = 600_000.0;

pub(crate) async fn fetch_with_timeout(
    fetch: Arc<dyn Fetch>,
    request: HttpRequest,
    caller: Option<&AbortSignal>,
    timeout_ms: f64,
) -> Result<HttpResponse, CallbackError> {
    let controller = AbortController::new();
    if let Some(caller) = caller {
        let target = controller.clone();
        caller.add_listener(move |_| target.abort(None));
    }
    let future = fetch.fetch(request, Some(controller.signal()));
    tokio::pin!(future);
    let delay = pi_js_compat::node_timers::normalize_timeout_delay(timeout_ms);
    tokio::select! {
        result = &mut future => result,
        () = tokio::time::sleep(Duration::from_secs_f64(delay / 1000.0)) => {
            controller.abort(None);
            future.await
        }
    }
}

pub(super) fn classify_fetch_error(
    error: &CallbackError,
    caller: Option<&AbortSignal>,
) -> ProviderRequestError<CallbackError> {
    if caller.is_some_and(AbortSignal::aborted) {
        return ProviderRequestError::Abort(AbortError::new());
    }
    let message = match is_connection_timeout(error) {
        Ok(true) => "Request timed out.",
        Ok(false) => "Connection error.",
        Err(error) => return ProviderRequestError::Other(error),
    };
    ProviderRequestError::Provider(ProviderError {
        message: append_callback_cause(&message.into(), error),
        status: None,
        headers: ProviderErrorHeaders::new(),
        body: None,
        inner_error: None,
    })
}

pub(super) fn append_callback_cause(message: &JsString, error: &CallbackError) -> JsString {
    let cause = match error.thrown_value() {
        AbortReason::Error(error) | AbortReason::DomException(error) => {
            error.cause().and_then(provider_error_cause_from_abort_reason)
        }
        AbortReason::Value(_) => None,
    };
    with_cause_detail(message, cause.as_deref())
}

/// Both SDKs use `response.text().catch(err => castToError(err).message)` for HTTP status errors.
pub(super) async fn read_status_error_text(body: Box<dyn HttpBody>) -> JsString {
    match read_body_text(body).await {
        Ok(text) => text.into(),
        Err(error) => cast_to_error(&error).message,
    }
}

fn cast_to_error(error: &CallbackError) -> pi_js_compat::node_error::NativeNodeError {
    match error.thrown_value() {
        AbortReason::Error(error) | AbortReason::DomException(error) => error,
        AbortReason::Value(value) => {
            let message = match value {
                JsValue::Object(_) | JsValue::Array(_) => pi_js_compat::js_json::stringify_lossless(&value).into(),
                _ => pi_js_compat::js_json::to_js_string(&value).expect("primitive String conversion"),
            };
            pi_js_compat::node_error::NativeNodeError::new("Error", message)
        }
    }
}

const EXPO_FETCH_CANCELLATION: &str = "FetchRequestCanceledException";

pub(super) fn is_stream_abort(error: &CallbackError) -> bool {
    if let Some(AbortReason::Value(value)) = error.rejection.as_deref() {
        return value
            .get("name")
            .and_then(JsValue::as_string)
            .is_some_and(|name| name == "AbortError")
            || value
                .get("message")
                .and_then(|message| pi_js_compat::js_json::to_js_string(message).ok())
                .is_some_and(|message| message.contains(EXPO_FETCH_CANCELLATION));
    }
    error.name == "AbortError" || error.message.contains(EXPO_FETCH_CANCELLATION)
}

fn is_connection_timeout(error: &CallbackError) -> Result<bool, CallbackError> {
    let error = cast_to_error(error);
    if error.name == "AbortError" || error.message.contains(EXPO_FETCH_CANCELLATION) {
        return Ok(true);
    }
    let description = format_error_description(&error)?;
    Ok(matches_timeout_text(&description))
}

fn format_error_description(error: &pi_js_compat::node_error::NativeNodeError) -> Result<JsString, CallbackError> {
    let mut description = if error.name.is_empty() {
        error.message.clone()
    } else if error.message.is_empty() {
        error.name.clone()
    } else {
        JsString::join([error.name.clone(), ": ".into(), error.message.clone()], "")
    };
    if let Some(cause) = error.value().get("cause") {
        let cause = pi_js_compat::js_json::to_js_string(cause).map_err(|message| {
            CallbackError::from_rejection(AbortReason::Error(pi_js_compat::node_error::NativeNodeError::new(
                "TypeError",
                message,
            )))
        })?;
        description = JsString::join([description, cause], "");
    }
    Ok(description)
}

fn matches_timeout_text(description: &JsString) -> bool {
    // SDK regex is ASCII /timed? ?out/i; native units outside ASCII remain untouched.
    let units: Vec<u16> = description
        .units()
        .iter()
        .map(|unit| if (65..=90).contains(unit) { unit + 32 } else { *unit })
        .collect();
    ["timeout", "time out", "timedout", "timed out"].iter().any(|pattern| {
        let pattern: Vec<u16> = pattern.encode_utf16().collect();
        units.windows(pattern.len()).any(|window| window == pattern)
    })
}
