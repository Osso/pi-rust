//! Codex SSE fetch attempts, retries, delays and header timeouts.

use super::*;

fn get_retry_after_delay_ms(headers: &IndexMap<String, String>) -> Option<f64> {
    let mut provider_headers = ProviderErrorHeaders::new();
    for (name, value) in headers {
        provider_headers.insert(name.as_str(), value.as_str());
    }
    get_retry_after_ms(Some(&provider_headers))
}

fn cap_retry_delay_ms(delay_ms: f64, options: &OpenAICodexResponsesOptions) -> f64 {
    let maximum = options
        .stream
        .request
        .max_retry_delay_ms
        .unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
    if maximum > 0.0 {
        pi_js_compat::number::js_math_min(delay_ms, maximum)
    } else {
        delay_ms
    }
}

async fn sleep_abortable(ms: f64, signal: Option<&AbortSignal>) -> Result<(), CallbackError> {
    if is_aborted(signal) {
        return Err(CallbackError::new("Request was aborted"));
    }
    let delay = tokio::time::sleep(codex_timer_duration(ms));
    if let Some(signal) = signal {
        tokio::select! {
            () = delay => Ok(()),
            _ = signal.wait() => Err(CallbackError::new("Request was aborted")),
        }
    } else {
        delay.await;
        Ok(())
    }
}

pub(super) fn codex_timer_duration(milliseconds: f64) -> Duration {
    let normalized = pi_js_compat::node_timers::normalize_timeout_delay(milliseconds);
    Duration::from_millis(normalized.trunc() as u64)
}

pub(super) fn format_codex_callback_error(error: CallbackError) -> CodexStreamError {
    use crate::utils::error_body::{
        ErrorBody, ProviderError, ProviderErrorInput, format_provider_error, normalize_provider_error,
    };
    let input = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Value(value) => ProviderErrorInput::Value(value),
        pi_js_compat::abort::AbortReason::Error(error) | pi_js_compat::abort::AbortReason::DomException(error) => {
            let value = error.value();
            ProviderErrorInput::Error(Box::new(ProviderError {
                message: error.message,
                status_code: value.get("statusCode").and_then(JsValue::as_f64),
                status: value.get("status").and_then(JsValue::as_f64),
                body: value.get("body").cloned().map(ErrorBody::Json),
                error: value.get("error").cloned(),
                metadata_http_status_code: value
                    .get("$metadata")
                    .and_then(|value| value.get("httpStatusCode"))
                    .and_then(JsValue::as_f64),
                response_status_code: value
                    .get("$response")
                    .and_then(|value| value.get("statusCode"))
                    .and_then(JsValue::as_f64),
                response_body: value
                    .get("$response")
                    .and_then(|value| value.get("body"))
                    .cloned()
                    .map(ErrorBody::Json),
            }))
        }
    };
    CodexStreamError::Transport(format_provider_error(&normalize_provider_error(&input), None))
}

fn retry_error_as_native_error(error: CallbackError) -> Result<CallbackError, CodexStreamError> {
    if matches!(error.thrown_value(), pi_js_compat::abort::AbortReason::Value(_)) {
        return error
            .error_or_string_message()
            .map(CallbackError::new)
            .map_err(format_codex_callback_error);
    }
    Ok(error)
}

enum SseAttemptFailure {
    Transport(Box<CallbackError>),
    HttpResponse {
        error: Box<CodexStreamError>,
        retry_after_ms: Option<f64>,
    },
}

impl From<CallbackError> for SseAttemptFailure {
    fn from(error: CallbackError) -> Self {
        Self::Transport(Box::new(error))
    }
}

fn build_sse_request(model: &Model, headers: &CodexHeaders, body: &[u8]) -> Result<HttpRequest, CallbackError> {
    Ok(HttpRequest {
        method: "POST".into(),
        url: crate::request::request_url(&resolve_codex_url(&model.base_url))?,
        headers: headers
            .iter()
            .flat_map(|(name, values)| {
                values
                    .iter()
                    .map(move |value| crate::request::header_value(value).map(|value| (name.clone(), value)))
            })
            .collect::<Result<_, _>>()?,
        body: Some(body.to_vec()),
    })
}

struct SseResponseMetadata {
    headers: IndexMap<String, String>,
    retry_after_ms: Option<f64>,
}

async fn report_sse_response(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    status: u16,
    headers: &[(String, String)],
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<SseResponseMetadata, CallbackError> {
    let header_map = crate::utils::headers::headers_to_record(headers.iter().cloned());
    let retry_after_ms = get_retry_after_delay_ms(&header_map);
    if let Some(diagnostic) = diagnostic {
        diagnostic.receive_response(
            status,
            header_map.get("x-request-id").map(String::as_str),
            retry_after_ms,
        );
    }
    if let Some(on_response) = &options.stream.request.on_response {
        on_response(
            crate::types::ProviderResponse {
                status: f64::from(status),
                headers: header_map.clone(),
            },
            model.clone(),
        )
        .await?;
    }
    Ok(SseResponseMetadata {
        headers: header_map,
        retry_after_ms,
    })
}

fn sse_http_retry_delay_ms(
    status: u16,
    error_text: &str,
    headers: &IndexMap<String, String>,
    options: &OpenAICodexResponsesOptions,
    attempt: f64,
    max_retries: f64,
) -> Option<f64> {
    let error_text_value = JsString::from(error_text.to_owned());
    if attempt < max_retries && is_retryable_http_error(f64::from(status), &error_text_value) {
        // Reparse date-based delays after the response callback and body read.
        return Some(match get_retry_after_delay_ms(headers) {
            Some(delay) if status == 429 => cap_retry_delay_ms(delay, options),
            Some(delay) => delay,
            None => BASE_DELAY_MS * 2f64.powf(attempt),
        });
    }
    None
}

fn map_sse_http_failure(
    status: u16,
    status_text: &str,
    error_text: &str,
    metadata: &SseResponseMetadata,
) -> Result<SseAttemptFailure, CallbackError> {
    let info = parse_error_response(status, status_text, error_text);
    let header_id = metadata
        .headers
        .get("x-request-id")
        .filter(|id| !id.is_empty())
        .map(|id| JsString::from(id.as_str()));
    let request_id = header_id.as_ref().or(info.request_id.as_ref());
    let message = info.friendly_message.map(JsValue::String).unwrap_or(info.message);
    let message = pi_js_compat::js_json::to_js_string(&message).map_err(codex_conversion_error)?;
    Ok(SseAttemptFailure::HttpResponse {
        error: Box::new(CodexStreamError::Api {
            code: None,
            message: format_codex_request_id(message, request_id),
            payload: None,
        }),
        retry_after_ms: metadata.retry_after_ms,
    })
}

async fn fetch_sse_attempt(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    headers: &CodexHeaders,
    body: &[u8],
    http_timeout_ms: Option<f64>,
    attempt: f64,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<Option<HttpResponse>, SseAttemptFailure> {
    let max_retries = options.stream.request.max_retries.unwrap_or(DEFAULT_MAX_RETRIES);
    let request = build_sse_request(model, headers, body)?;
    let fetch = options.stream.request.fetch.clone().unwrap_or_else(default_fetch);
    let response = fetch_with_header_timeout(
        fetch.as_ref(),
        request,
        options.stream.request.signal.clone(),
        http_timeout_ms,
    )
    .await?;
    let metadata = report_sse_response(
        model,
        options,
        response.status,
        &response.headers,
        diagnostic.as_deref_mut(),
    )
    .await?;
    classify_sse_response(model, options, response, metadata, attempt, max_retries, diagnostic).await
}

async fn classify_sse_response(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    response: HttpResponse,
    metadata: SseResponseMetadata,
    attempt: f64,
    max_retries: f64,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<Option<HttpResponse>, SseAttemptFailure> {
    if (200..300).contains(&response.status) {
        return Ok(Some(response));
    }
    let error_text = crate::request::read_body_text(response.body).await?;
    if let Some(diagnostic) = diagnostic {
        diagnostic.fail_http(&error_text);
    }
    if let Some(delay_ms) = sse_http_retry_delay_ms(
        response.status,
        &error_text,
        &metadata.headers,
        options,
        attempt,
        max_retries,
    ) {
        notify_retry(
            options,
            attempt + 2.0,
            max_retries + 1.0,
            delay_ms,
            format!("HTTP {}", response.status),
            model,
        )?;
        sleep_abortable(delay_ms, options.stream.request.signal.as_ref()).await?;
        return Ok(None);
    }
    Err(map_sse_http_failure(
        response.status,
        &response.status_text,
        &error_text,
        &metadata,
    )?)
}

fn is_sse_abort_error(error: &CallbackError) -> bool {
    error.name == "AbortError" || error.message == "Request was aborted"
}

fn report_sse_transport_failure(
    diagnostic: &mut CodexDiagnosticObserver,
    options: &OpenAICodexResponsesOptions,
    error: &CallbackError,
) {
    let failure_kind = if is_aborted(options.stream.request.signal.as_ref()) || is_sse_abort_error(error) {
        ProviderDiagnosticFailureKind::Aborted
    } else {
        ProviderDiagnosticFailureKind::Transport
    };
    diagnostic.fail(failure_kind, None);
}

async fn retry_sse_transport_error(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    error: CallbackError,
    attempt: f64,
    max_retries: f64,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<CallbackError, CodexStreamError> {
    if let Some(diagnostic) = diagnostic {
        report_sse_transport_failure(diagnostic, options, &error);
    }
    if is_sse_abort_error(&error) {
        return Err(CodexStreamError::Transport("Request was aborted".into()));
    }
    let error = retry_error_as_native_error(error)?;
    if attempt < max_retries {
        let delay_ms = BASE_DELAY_MS * 2f64.powf(attempt);
        notify_retry(
            options,
            attempt + 2.0,
            max_retries + 1.0,
            delay_ms,
            error.message.clone(),
            model,
        )
        .map_err(format_codex_callback_error)?;
        sleep_abortable(delay_ms, options.stream.request.signal.as_ref())
            .await
            .map_err(format_codex_callback_error)?;
        Ok(error)
    } else {
        Err(format_codex_callback_error(error))
    }
}

pub(super) async fn fetch_sse_with_retries(
    model: &Model,
    options: &OpenAICodexResponsesOptions,
    headers: &CodexHeaders,
    body: Vec<u8>,
    http_timeout_ms: Option<f64>,
    failure_retry_after_ms: &mut Option<f64>,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<HttpResponse, CodexStreamError> {
    let max_retries = options.stream.request.max_retries.unwrap_or(DEFAULT_MAX_RETRIES);
    let mut attempt = 0.0;
    let mut last_error = None;
    while attempt <= max_retries {
        if is_aborted(options.stream.request.signal.as_ref()) {
            return Err(CodexStreamError::Transport("Request was aborted".into()));
        }
        if let Some(diagnostic) = diagnostic.as_deref_mut() {
            diagnostic.begin(ProviderDiagnosticTransport::Sse, attempt + 1.0, Some(max_retries + 1.0));
        }
        match fetch_sse_attempt(
            model,
            options,
            headers,
            &body,
            http_timeout_ms,
            attempt,
            diagnostic.as_deref_mut(),
        )
        .await
        {
            Ok(Some(response)) => {
                *failure_retry_after_ms = None;
                return Ok(response);
            }
            Ok(None) => {}
            Err(SseAttemptFailure::HttpResponse { error, retry_after_ms }) => {
                *failure_retry_after_ms = retry_after_ms;
                return Err(*error);
            }
            Err(SseAttemptFailure::Transport(error)) => {
                last_error = Some(
                    retry_sse_transport_error(model, options, *error, attempt, max_retries, diagnostic.as_deref_mut())
                        .await?,
                );
            }
        }
        attempt += 1.0;
    }
    Err(last_error.map_or_else(
        || CodexStreamError::Transport("Failed after retries".into()),
        format_codex_callback_error,
    ))
}

fn notify_retry(
    options: &OpenAICodexResponsesOptions,
    attempt: f64,
    max_attempts: f64,
    delay_ms: f64,
    reason: impl Into<JsString>,
    model: &Model,
) -> Result<(), CallbackError> {
    if let Some(on_retry) = &options.stream.on_retry {
        on_retry(
            ProviderRetryEvent {
                attempt,
                max_attempts: Some(max_attempts),
                delay_ms: Some(delay_ms),
                reason: reason.into(),
                fallback_transport: None,
            },
            model,
        )?;
    }
    Ok(())
}

async fn fetch_with_header_timeout(
    fetch: &dyn Fetch,
    request: HttpRequest,
    signal: Option<AbortSignal>,
    timeout_ms: Option<f64>,
) -> Result<HttpResponse, CallbackError> {
    let timeout_signal = timeout_ms
        .filter(|timeout| *timeout > 0.0)
        .map(AbortSignal::timeout)
        .transpose()
        .map_err(CallbackError::from)?;
    let combined = crate::utils::abort_signals::combine_abort_signals(&[signal.clone(), timeout_signal.clone()]);
    // Await fetch itself; transports that ignore abort may still succeed.
    let result = fetch.fetch(request, combined.signal().cloned()).await;
    combined.cleanup();
    if result.is_err() && timeout_signal.as_ref().is_some_and(AbortSignal::aborted) && !is_aborted(signal.as_ref()) {
        return Err(CallbackError::new(format!(
            "Codex SSE response headers timed out after {}ms",
            pi_js_compat::number::js_number_to_string(timeout_ms.expect("timeout signal has duration"))
        )));
    }
    result
}
