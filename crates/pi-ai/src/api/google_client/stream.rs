use super::*;

impl GoogleStream {
    /// Next parsed stream chunk; `None` at end of stream.
    pub async fn next_chunk(&mut self) -> Option<Result<GoogleChunk, GoogleRequestError>> {
        let body = self.body.as_mut()?;
        let mut search_from = self.frame_start;
        let result = loop {
            if let Some(chunk) = next_buffered_chunk(&self.buffer, &mut self.frame_start, search_from) {
                break Some(chunk);
            }
            // Keep only the partial frame when another body read is needed.
            self.buffer.drain(..self.frame_start);
            self.frame_start = 0;
            // Only a prefix of the longest delimiter (CRLF CRLF) can span reads.
            search_from = self.buffer.len().saturating_sub(3);
            match body.next_chunk().await {
                None => {
                    break (!js_trim(&self.buffer).is_empty())
                        .then(|| Err(GoogleRequestError::new("Incomplete JSON segment at the end", None)));
                }
                Some(Err(error)) => break Some(Err(GoogleRequestError::new(error.error_or_json_message(), None))),
                Some(Ok(bytes)) => {
                    let text = self.decoder.decode(&bytes);
                    if let Err(error) = check_chunk_error(&text) {
                        break Some(Err(error));
                    }
                    self.buffer.push_str(&text);
                }
            }
        };
        if !matches!(result, Some(Ok(_))) {
            self.body = None;
        }
        result
    }
}

fn next_buffered_chunk(
    buffer: &str,
    frame_start: &mut usize,
    mut search_from: usize,
) -> Option<Result<GoogleChunk, GoogleRequestError>> {
    while let Some(separator) = super::super::find_sse_separator(&buffer.as_bytes()[search_from..]) {
        let frame = &buffer[*frame_start..search_from + separator.start];
        *frame_start = search_from + separator.end;
        if let Some(chunk) = parse_sse_event(frame) {
            return Some(chunk);
        }
        search_from = *frame_start;
    }
    None
}

fn parse_sse_event(event: &str) -> Option<Result<GoogleChunk, GoogleRequestError>> {
    let data = js_trim(event).strip_prefix("data:")?;
    let payload = js_trim(data);
    Some(
        pi_js_compat::js_json::parse_lossless(payload)
            .map_err(|error| GoogleRequestError::new(error.to_string(), None))
            .and_then(|value| {
                pi_js_compat::js_json::from_value(&value).map_err(|error| {
                    GoogleRequestError::new(format!("exception parsing stream chunk {payload}. {error}"), None)
                })
            }),
    )
}

fn check_chunk_error(text: &str) -> Result<(), GoogleRequestError> {
    if !text.trim_start().starts_with('{') {
        return Ok(());
    }
    let Ok(chunk) = parse_lossless(text) else {
        return Ok(());
    };
    check_parsed_chunk_error(&chunk)
}

fn check_parsed_chunk_error(chunk: &JsValue) -> Result<(), GoogleRequestError> {
    let Some(error) = chunk.get("error") else {
        return Ok(());
    };
    let Some((code, status)) = chunk_error_details(error) else {
        return Ok(());
    };
    let body = stringify_lossless(chunk);
    let message = pi_js_compat::js_format!("got status: {}. {}", status, body);
    Err(GoogleRequestError::new(message, Some(code)))
}

fn chunk_error_details(error: &JsValue) -> Option<(f64, pi_js_compat::js_json::JsString)> {
    let code = error
        .get("code")
        .and_then(JsValue::as_f64)
        .filter(|code| (400.0..600.0).contains(code))?;
    let status = error
        .get("status")
        .map(to_js_string)
        .transpose()
        .ok()?
        .unwrap_or_else(|| "undefined".into());
    Some((code, status))
}

pub(super) async fn read_http_error(response: HttpResponse) -> GoogleRequestError {
    let status = response.status;
    let is_json = response
        .headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("content-type") && value.contains("application/json"));
    let text = match read_body_text(response.body).await {
        Ok(text) => text,
        Err(error) => return GoogleRequestError::new(error.error_or_json_message(), None),
    };
    let message = if is_json {
        // SDK `throwErrorIfNotOK` awaits `response.json()` uncaught: a non-JSON body surfaces the
        // `SyntaxError` without the status.
        match pi_js_compat::js_json::parse_lossless(text.as_str()) {
            Ok(value) => pi_js_compat::js_json::stringify_lossless(&value),
            Err(error) => return GoogleRequestError::new(error.into_message(), None),
        }
    } else {
        stringify_lossless(&pi_js_compat::js_json!({
            "error": {"message": text, "code": status, "status": response.status_text}
        }))
    };
    let api_status = (400..600).contains(&status).then(|| f64::from(status));
    GoogleRequestError::new(message, api_status)
}

/// Open the SDK stream without a provider retry wrapper.
pub(crate) async fn open_generate_stream(
    client: &GoogleClient,
    params: &JsValue,
    request: &crate::request::ProviderRequestOptions,
) -> Result<GoogleStream, GoogleRequestError> {
    let fetch = request.fetch.clone().unwrap_or_else(default_fetch);
    let Some(timeout_ms) = request.timeout_ms else {
        return client
            .generate_content_stream(params, fetch.as_ref(), request.signal.as_ref())
            .await;
    };

    let fetch = fetch.as_ref();
    with_response_header_timeout(
        timeout_ms,
        request.signal.clone(),
        request.signal.as_ref(),
        |signal| async move { client.generate_content_stream(params, fetch, signal.as_ref()).await },
        std::convert::identity,
        || {
            GoogleRequestError::new(
                format!(
                    "Google response headers timed out after {}ms",
                    pi_js_compat::number::js_number_to_string(timeout_ms)
                ),
                None,
            )
        },
    )
    .await
}

/// Shared Google stream lifecycle. The output timestamp is taken before `prepare`
/// resolves the client and payload; failures become one `error` event.
pub(crate) fn spawn_generate_stream<P>(
    api: &'static str,
    model: Model,
    request: crate::request::ProviderRequestOptions,
    prepare: P,
) -> crate::utils::event_stream::AssistantMessageEventStream
where
    P: std::future::Future<Output = Result<(GoogleClient, JsValue), JsString>> + Send + 'static,
{
    let (sender, stream) = crate::utils::event_stream::create_assistant_message_event_stream();
    tokio::spawn(async move {
        let signal = request.signal.clone();
        let mut output = AssistantMessage::empty(
            api,
            model.provider.clone(),
            model.id.clone(),
            crate::request::now_millis() as f64,
        );
        let result = async {
            let (client, params) = prepare.await?;
            run_generate_stream(&sender, &mut output, &model, &client, &params, &request).await
        }
        .await;
        if let Err(message) = result {
            output.retry_after_ms = output
                .retry_after_ms
                .or_else(|| crate::utils::retry_after::get_retry_after_ms_from_text(Some(&message)));
            let reason = if signal.as_ref().is_some_and(AbortSignal::aborted) {
                output.stop_reason = StopReason::Aborted;
                crate::types::ErrorReason::Aborted
            } else {
                output.stop_reason = StopReason::Error;
                crate::types::ErrorReason::Error
            };
            output.error_message = Some(message);
            sender.push(AssistantMessageEvent::Error {
                reason,
                error: output.clone(),
            });
            sender.end(Some(output));
        }
    });
    stream
}

async fn run_generate_stream(
    sender: &AssistantMessageEventSender,
    output: &mut AssistantMessage,
    model: &Model,
    client: &GoogleClient,
    params: &JsValue,
    request: &crate::request::ProviderRequestOptions,
) -> Result<(), JsString> {
    let mut google_stream = super::open_generate_stream(client, params, request)
        .await
        .map_err(|error| error.message)?;
    sender.push(AssistantMessageEvent::Start {
        partial: output.clone(),
    });
    let finished = pump_stream(&mut google_stream, output, sender, model)
        .await
        .map_err(|error| error.message)?;
    let reason = completed_reason(output, request.signal.as_ref())?;
    if !finished {
        return Err("Google stream ended without finishReason".into());
    }
    sender.push(AssistantMessageEvent::Done {
        reason,
        message: output.clone(),
    });
    sender.end(None);
    Ok(())
}
