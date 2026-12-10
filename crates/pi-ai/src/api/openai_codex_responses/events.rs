//! Codex SSE event source and event mapping into the shared Responses consumer.

use super::*;

enum SseStep {
    Event(JsValue),
    Skip,
    Incomplete,
}

pub(super) struct SseEventSource {
    body: Box<dyn HttpBody>,
    buffer: String,
    decoder: pi_js_compat::text_decoder::Utf8StreamDecoder,
    timeout_ms: Option<f64>,
    signal: Option<AbortSignal>,
    eof: bool,
}

impl SseEventSource {
    pub(super) fn new(body: Box<dyn HttpBody>, timeout_ms: Option<f64>, signal: Option<AbortSignal>) -> Self {
        Self {
            body,
            buffer: String::new(),
            decoder: pi_js_compat::text_decoder::Utf8StreamDecoder::new(),
            timeout_ms,
            signal,
            eof: false,
        }
    }

    fn take_event(&mut self) -> Result<SseStep, CodexStreamError> {
        let Some(index) = self.buffer.find("\n\n") else {
            return Ok(SseStep::Incomplete);
        };
        let remaining = self.buffer.split_off(index + 2);
        let mut chunk = std::mem::replace(&mut self.buffer, remaining);
        chunk.truncate(index);
        let data = chunk
            .split('\n')
            .filter(|line| line.starts_with("data:"))
            .map(|line| pi_js_compat::string::js_trim(&line[5..]))
            .collect::<Vec<_>>()
            .join("\n");
        let data = pi_js_compat::string::js_trim(&data);
        if data.is_empty() || data == "[DONE]" {
            return Ok(SseStep::Skip);
        }
        pi_js_compat::js_json::parse_lossless(data)
            .map(SseStep::Event)
            .map_err(|error| CodexStreamError::Protocol {
                message: JsString::join(["Invalid Codex SSE JSON: ".into(), error.into_message()], ""),
                payload: Some(JsValue::String(data.into())),
            })
    }

    fn normalize_line_endings(&mut self, eof: bool) {
        let held_cr = !eof && self.buffer.ends_with('\r');
        if held_cr {
            self.buffer.pop();
        }
        self.buffer = self.buffer.replace("\r\n", "\n").replace('\r', "\n");
        if held_cr {
            self.buffer.push('\r');
        }
    }

    async fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, CodexStreamError> {
        let signal = self.signal.clone();
        let body = self.body.as_mut();
        let mut read = body.next_chunk();
        let abort = async {
            match &signal {
                Some(signal) => signal.wait().await,
                None => std::future::pending().await,
            }
        };

        let result = match self.timeout_ms.filter(|timeout| *timeout > 0.0) {
            Some(timeout_ms) => read_sse_chunk_with_timeout(read, abort, timeout_ms).await?,
            None => {
                tokio::select! {
                    chunk = &mut read => chunk,
                    _ = abort => {
                        return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                    }
                }
            }
        };

        match result {
            Some(Ok(bytes)) => Ok(Some(bytes)),
            Some(Err(error)) => {
                if is_aborted(self.signal.as_ref()) {
                    Err(CodexStreamError::Transport("Request was aborted".to_owned().into()))
                } else {
                    Err(CodexStreamError::Transport(error.message))
                }
            }
            None => Ok(None),
        }
    }
}

type SseChunk = Option<Result<Vec<u8>, CallbackError>>;

async fn read_sse_chunk_with_timeout(
    mut read: BoxFuture<'_, SseChunk>,
    abort: impl std::future::Future,
    timeout_ms: f64,
) -> Result<SseChunk, CodexStreamError> {
    Ok(tokio::select! {
        chunk = &mut read => chunk,
        () = tokio::time::sleep(codex_timer_duration(timeout_ms)) => {
            return Err(CodexStreamError::Transport(format!(
                "Codex SSE body read timed out after {timeout_ms}ms"
            ).into()));
        }
        _ = abort => {
            return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
        }
    })
}

impl ResponsesEventSource for SseEventSource {
    type Error = CodexStreamError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move {
            loop {
                if is_aborted(self.signal.as_ref()) {
                    return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                }
                match self.take_event()? {
                    SseStep::Event(event) => return Ok(Some(event)),
                    SseStep::Skip => continue,
                    SseStep::Incomplete => {}
                }
                if self.eof {
                    return Ok(None);
                }
                if let Some(bytes) = self.read_chunk().await? {
                    self.buffer.push_str(&self.decoder.decode(&bytes));
                    self.normalize_line_endings(false);
                } else {
                    self.buffer.push_str(&self.decoder.finish());
                    self.normalize_line_endings(true);
                    if !pi_js_compat::string::js_trim(&self.buffer).is_empty() {
                        self.buffer.push_str("\n\n");
                    }
                    self.eof = true;
                }
            }
        })
    }
}

pub(super) struct CodexMappedSource<S> {
    inner: S,
    finished: bool,
    http_request_id: Option<JsString>,
}

impl<S> CodexMappedSource<S> {
    pub(super) fn new(inner: S, http_request_id: Option<JsString>) -> Self {
        Self {
            inner,
            finished: false,
            http_request_id,
        }
    }
}

impl<S> ResponsesEventSource for CodexMappedSource<S>
where
    S: ResponsesEventSource<Error = CodexStreamError> + Send,
{
    type Error = CodexStreamError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move {
            if self.finished {
                return Ok(None);
            }
            loop {
                let Some(event) = self.inner.next_event().await? else {
                    return Ok(None);
                };
                let Some(event) = map_codex_event(event, self.http_request_id.as_ref())? else {
                    continue;
                };
                if matches!(
                    event.get("type").and_then(ingress_metadata_text).as_deref(),
                    Some("response.completed" | "response.incomplete")
                ) {
                    self.finished = true;
                }
                return Ok(Some(event));
            }
        })
    }
}

pub(super) fn map_codex_event(
    mut event: JsValue,
    http_request_id: Option<&JsString>,
) -> Result<Option<JsValue>, CodexStreamError> {
    if matches!(event, JsValue::Null) {
        return Err(CodexStreamError::Transport(
            "Cannot read properties of null (reading 'type')".into(),
        ));
    }
    crate::api::openai_responses_shared::validate_responses_metadata(&event)
        .map_err(|error| CodexStreamError::Transport(error.into()))?;
    let Some(event_type) = event
        .get("type")
        .and_then(ingress_metadata_text)
        .as_deref()
        .map(str::to_owned)
    else {
        return Ok(None);
    };

    match event_type.as_str() {
        "error" => map_codex_api_error(event, http_request_id),
        "response.failed" => {
            let response = event.get("response").cloned().unwrap_or(JsValue::Null);
            let code = response
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(ingress_metadata_text)
                .as_deref()
                .map(str::to_owned);
            let default_message = JsValue::String("Codex response failed".into());
            let message = response
                .get("error")
                .and_then(|error| error.get("message"))
                .filter(|value| pi_js_compat::js_json::is_truthy(value))
                .unwrap_or(&default_message);
            let message = pi_js_compat::js_json::to_js_string(message)
                .map_err(|message| CodexStreamError::Transport(message.into()))?;
            let request_id = http_request_id
                .filter(|id| !id.is_empty())
                .cloned()
                .or_else(|| extract_codex_request_id(&event));
            Err(CodexStreamError::Api {
                message: format_codex_request_id(message, request_id.as_ref()),
                code,
                payload: Some(event),
            })
        }
        "response.done" | "response.completed" | "response.incomplete" => {
            let response = event.get("response").cloned().unwrap_or(JsValue::Null);
            let normalized = normalize_codex_response(response);
            let object = event.as_object_mut().expect("codex event is an object");
            object.insert(
                "type".into(),
                JsValue::String(
                    if event_type == "response.incomplete" {
                        "response.incomplete"
                    } else {
                        "response.completed"
                    }
                    .into(),
                ),
            );
            object.insert("response".into(), normalized);
            Ok(Some(event))
        }
        _ => Ok(Some(event)),
    }
}

fn map_codex_api_error(
    event: JsValue,
    http_request_id: Option<&JsString>,
) -> Result<Option<JsValue>, CodexStreamError> {
    let (code, message) = extract_codex_event_error(&event);
    let detail = message
        .filter(|message| !message.is_empty())
        .or_else(|| {
            code.as_ref()
                .filter(|code| !code.is_empty())
                .map(|code| JsString::from(code.as_str()))
        })
        .unwrap_or_else(|| pi_js_compat::js_json::stringify_lossless(&event).into());
    let message = pi_js_compat::js_format!("Codex error: {}", detail);
    let request_id = http_request_id
        .filter(|id| !id.is_empty())
        .cloned()
        .or_else(|| extract_codex_request_id(&event));
    Err(CodexStreamError::Api {
        message: format_codex_request_id(message, request_id.as_ref()),
        code,
        payload: Some(event),
    })
}

fn normalize_codex_response(response: JsValue) -> JsValue {
    let JsValue::Object(_) = response else {
        return response;
    };
    let JsValueParts::Object(mut object) = response.into_parts() else {
        unreachable!("checked above")
    };
    let status = object
        .get("status")
        .and_then(ingress_metadata_text)
        .as_deref()
        .filter(|status| CODEX_RESPONSE_STATUSES.contains(status))
        .map(str::to_owned);
    match status {
        Some(status) => {
            object.insert("status".into(), JsValue::String(status.into()));
        }
        None => {
            object.insert("status".into(), JsValue::Null);
        }
    }
    JsValue::Object(object)
}

fn extract_codex_event_error(event: &JsValue) -> (Option<String>, Option<JsString>) {
    let nested = event.get("error").filter(|error| error.is_object());
    let code = event.get("code").and_then(ingress_metadata_text).or_else(|| {
        nested
            .and_then(|error| error.get("code"))
            .and_then(ingress_metadata_text)
    });
    let message = event.get("message").and_then(JsValue::as_string).cloned().or_else(|| {
        nested
            .and_then(|error| error.get("message"))
            .and_then(JsValue::as_string)
            .cloned()
    });
    (code, message)
}
