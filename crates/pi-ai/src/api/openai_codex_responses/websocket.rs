use super::*;

mod event_source;
mod request_body;
mod session_cache;
use event_source::{WebSocketLiveness, WsEventSource, WsEventSourceConfig};
use request_body::{
    build_cached_websocket_request_body, codex_type_error, convert_response_items, payload_length,
    response_create_frame,
};
use session_cache::{
    CacheEntry, CachedWebSocketContinuationState, WsLease, acquire_websocket, cache_entry_mutex,
    record_websocket_failure, register_websocket_cleanup, release_websocket, update_websocket_debug_stats,
};
pub use session_cache::{
    close_openai_codex_websocket_sessions, get_openai_codex_websocket_debug_stats,
    reset_openai_codex_websocket_debug_stats,
};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct WsConnection {
    stream: Option<WsStream>,
    closed: bool,
}

impl WsConnection {
    fn new(stream: WsStream) -> Self {
        Self {
            stream: Some(stream),
            closed: false,
        }
    }

    fn take_stream(&mut self) -> Option<WsStream> {
        self.stream.take()
    }

    /// TS `readyState === OPEN`; drain any frames already readable at the lease boundary.
    fn is_reusable(&mut self) -> bool {
        self.poll_idle_frames(&mut TaskContext::from_waker(Waker::noop()));
        !self.closed && self.stream.is_some()
    }

    fn poll_idle_frames(&mut self, cx: &mut TaskContext<'_>) {
        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        loop {
            // Further reads flush tungstenite's automatic pong and close replies.
            match stream.poll_next_unpin(cx) {
                Poll::Pending => return,
                Poll::Ready(Some(Ok(Message::Close(_)))) => self.closed = true,
                Poll::Ready(None | Some(Err(_))) => {
                    self.closed = true;
                    self.stream = None;
                    return;
                }
                // Ignore application messages between requests.
                Poll::Ready(Some(Ok(_))) => {}
            }
        }
    }
}

async fn close_websocket(mut connection: WsConnection, code: u16, reason: &str) {
    let Some(mut stream) = connection.stream.take() else {
        return;
    };
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_owned().into(),
    };
    let _ = stream.close(Some(frame)).await;
}

async fn connect_websocket(
    url: &JsString,
    headers: &IndexMap<String, JsString>,
    signal: Option<AbortSignal>,
    connect_timeout_ms: Option<f64>,
) -> Result<WsConnection, CodexStreamError> {
    if is_aborted(signal.as_ref()) {
        return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
    }
    let url = crate::request::request_url(url).map_err(|error| CodexStreamError::Transport(error.message))?;
    let mut request = url
        .into_client_request()
        .map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
        let value = crate::request::header_bytes(value).map_err(|error| CodexStreamError::Transport(error.message))?;
        let value =
            HeaderValue::from_bytes(&value).map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
        request.headers_mut().insert(name, value);
    }

    let connect = tokio_tungstenite::connect_async(request);
    tokio::pin!(connect);
    let abort = async {
        match &signal {
            Some(signal) => signal.wait().await,
            None => std::future::pending().await,
        }
    };
    let timeout_ms = connect_timeout_ms.unwrap_or(DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS);

    let result = if timeout_ms > 0.0 {
        tokio::select! {
            result = &mut connect => Some(result),
            () = tokio::time::sleep(codex_timer_duration(timeout_ms)) => {
                return Err(CodexStreamError::Transport(format!(
                    "WebSocket connect timeout after {timeout_ms}ms"
                ).into()));
            }
            _ = abort => {
                return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
            }
        }
    } else {
        tokio::select! {
            result = &mut connect => Some(result),
            _ = abort => {
                return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
            }
        }
    };

    match result {
        Some(Ok((stream, _response))) => Ok(WsConnection::new(stream)),
        Some(Err(error)) => {
            if is_aborted(signal.as_ref()) {
                Err(CodexStreamError::Transport("Request was aborted".to_owned().into()))
            } else {
                Err(CodexStreamError::Transport(websocket_error_message(&error).into()))
            }
        }
        None => Err(CodexStreamError::Transport("WebSocket error".to_owned().into())),
    }
}

fn websocket_error_message(error: &tokio_tungstenite::tungstenite::Error) -> String {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            let status = response.status();
            let body = response
                .body()
                .as_ref()
                .map(|body| String::from_utf8_lossy(body).into_owned())
                .unwrap_or_default();
            if body.is_empty() {
                format!("WebSocket error: HTTP {status}")
            } else {
                format!("WebSocket error: HTTP {status}: {body}")
            }
        }
        other => format!("WebSocket error: {other}"),
    }
}

pub(super) struct WebSocketExecution<'a> {
    pub(super) model: &'a Model,
    pub(super) options: &'a OpenAICodexResponsesOptions,
    pub(super) body: JsValue,
    pub(super) body_json: &'a str,
    pub(super) headers: IndexMap<String, JsString>,
    pub(super) http_timeout_ms: Option<f64>,
    pub(super) websocket_connect_timeout_ms: Option<f64>,
    pub(super) cache_session_id: Option<&'a JsString>,
    pub(super) account_id: &'a str,
}

pub(super) async fn execute_websocket(
    execution: &WebSocketExecution<'_>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<(), CodexStreamError> {
    register_websocket_cleanup();
    let mut start_emitted = false;
    let transport = execution.options.stream.transport.unwrap_or(Transport::Auto);
    let use_cached_context = matches!(transport, Transport::WebsocketCached | Transport::Auto);
    let mut retried_connection_limit = false;
    let mut retried_missing_continuation = false;

    loop {
        if let Some(diagnostic) = diagnostic.as_deref_mut() {
            diagnostic.begin(
                ProviderDiagnosticTransport::Websocket,
                if retried_connection_limit { 2.0 } else { 1.0 },
                None,
            );
        }
        let websocket_started = Arc::new(AtomicBool::new(false));
        let start_emitted_flag = Arc::new(AtomicBool::new(start_emitted));
        let result = process_websocket_stream(
            execution,
            output,
            sender,
            use_cached_context,
            websocket_started.clone(),
            start_emitted_flag.clone(),
            diagnostic.as_deref_mut(),
        )
        .await;
        start_emitted = start_emitted_flag.load(Ordering::SeqCst);

        match result {
            Ok(()) => {
                if is_aborted(execution.options.stream.request.signal.as_ref()) {
                    return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                }
                return Ok(());
            }
            Err(error) => {
                if let Some(diagnostic) = diagnostic.as_deref_mut() {
                    diagnostic.fail(
                        error.diagnostic_failure_kind(execution.options.stream.request.signal.as_ref()),
                        error.diagnostic_payload(),
                    );
                }
                let aborted = is_aborted(execution.options.stream.request.signal.as_ref());
                let started = websocket_started.load(Ordering::SeqCst);
                let missing_continuation = matches!(
                    &error,
                    CodexStreamError::Api { code: Some(code), .. }
                        if code == PREVIOUS_RESPONSE_NOT_FOUND_CODE
                );
                if !aborted && missing_continuation && !retried_missing_continuation {
                    retried_missing_continuation = true;
                    continue;
                }
                let connection_limit_before_start = !started && error.is_websocket_connection_limit_reached();
                if !aborted && connection_limit_before_start && !retried_connection_limit {
                    retried_connection_limit = true;
                    if let Some(on_retry) = &execution.options.stream.on_retry {
                        on_retry(
                            ProviderRetryEvent {
                                attempt: 2.0,
                                max_attempts: None,
                                delay_ms: None,
                                reason: "WebSocket connection limit reached, reconnecting".into(),
                                fallback_transport: None,
                            },
                            execution.model,
                        )
                        .map_err(format_codex_callback_error)?;
                    }
                    continue;
                }
                if aborted || (error.is_non_transport() && !connection_limit_before_start) {
                    return Err(if aborted {
                        CodexStreamError::Transport("Request was aborted".to_owned().into())
                    } else {
                        error
                    });
                }
                record_failed_websocket_attempt(execution, output, transport, started, &error);
                return Err(error);
            }
        }
    }
}

fn record_failed_websocket_attempt(
    execution: &WebSocketExecution<'_>,
    output: &mut AssistantMessage,
    transport: Transport,
    started: bool,
    error: &CodexStreamError,
) {
    let mut details = Map::new();
    details.insert(
        "configuredTransport".to_owned(),
        Value::String(transport_name(transport).to_owned()),
    );
    details.insert("eventsEmitted".to_owned(), Value::Bool(started));
    details.insert(
        "phase".to_owned(),
        Value::String(
            if started {
                "after_message_stream_start"
            } else {
                "before_message_stream_start"
            }
            .to_owned(),
        ),
    );
    details.insert("requestBytes".to_owned(), Value::from(execution.body_json.len() as u64));
    append_assistant_message_diagnostic(
        &mut output.diagnostics,
        create_assistant_message_diagnostic("provider_transport_failure", &error.thrown_value(), Some(details)),
    );
    record_websocket_failure(execution.options.stream.session_id.as_ref(), error);
}

fn retain_busy_websocket_setup_error(mut lease: WsLease, error: CallbackError) -> CodexStreamError {
    // Setup fails before the release path. Keep the busy socket
    // reachable by explicit session cleanup.
    if let Some(entry) = lease.entry.clone() {
        cache_entry_mutex(&entry).socket = lease.take_connection();
    }
    CodexStreamError::Native(Box::new(error))
}

fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::Sse => "sse",
        Transport::Websocket => "websocket",
        Transport::WebsocketCached => "websocket-cached",
        Transport::Auto => "auto",
    }
}

struct PreparedWebSocketRequest {
    lease: WsLease,
    entry: Option<Arc<Mutex<CacheEntry>>>,
    body: JsValue,
}

async fn process_websocket_stream(
    execution: &WebSocketExecution<'_>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    use_cached_context: bool,
    websocket_started: Arc<AtomicBool>,
    start_emitted: Arc<AtomicBool>,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<(), CodexStreamError> {
    let lease = acquire_websocket(
        &resolve_codex_websocket_url(&execution.model.base_url),
        &execution.headers,
        execution.cache_session_id,
        execution.account_id,
        &execution.body,
        execution.options.stream.request.signal.clone(),
        execution.websocket_connect_timeout_ms,
    )
    .await?;
    let request = prepare_websocket_request(execution, lease, use_cached_context, diagnostic)?;
    let (request, mut source) =
        open_websocket_event_source(execution, request, output, sender, websocket_started, start_emitted).await?;
    let result = process_responses_stream(
        &mut source,
        output,
        sender,
        execution.model,
        Some(&codex_stream_options(execution.model, &execution.body)),
    )
    .await;
    finish_websocket_stream(execution, request, source, output, result, use_cached_context).await
}

fn prepare_websocket_request(
    execution: &WebSocketExecution<'_>,
    lease: WsLease,
    use_cached_context: bool,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<PreparedWebSocketRequest, CodexStreamError> {
    let entry = lease.entry.clone();
    if let Some(diagnostic) = diagnostic {
        diagnostic.set_transport(if use_cached_context && entry.is_some() {
            ProviderDiagnosticTransport::WebsocketCached
        } else {
            ProviderDiagnosticTransport::Websocket
        });
    }
    let request_body = websocket_request_body(execution, entry.as_ref(), use_cached_context);
    let request_body = match request_body {
        Ok(body) => body,
        Err(error) => return Err(retain_busy_websocket_setup_error(lease, error)),
    };
    if let Some(session_id) = execution.cache_session_id
        && record_websocket_request_stats(session_id, &request_body, lease.reused, use_cached_context)
    {
        return Err(retain_busy_websocket_setup_error(
            lease,
            codex_type_error("Cannot read properties of null (reading 'store')"),
        ));
    }
    Ok(PreparedWebSocketRequest {
        lease,
        entry,
        body: request_body,
    })
}

async fn open_websocket_event_source(
    execution: &WebSocketExecution<'_>,
    mut request: PreparedWebSocketRequest,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    websocket_started: Arc<AtomicBool>,
    start_emitted: Arc<AtomicBool>,
) -> Result<(PreparedWebSocketRequest, WsEventSource), CodexStreamError> {
    let mut connection = request.lease.take_connection().ok_or_else(websocket_unavailable)?;
    let stream = connection.take_stream().ok_or_else(websocket_unavailable)?;
    let (mut sink, split_stream) = stream.split();
    let liveness = WebSocketLiveness::new();
    if let Err(error) = send_websocket_create_frame(&mut sink, &request.body).await {
        append_websocket_liveness_diagnostic(output, &error, &liveness);
        connection.closed = true;
        release_websocket(request.lease, None, false).await;
        return Err(error);
    }

    let source = WsEventSource::new(
        sink,
        split_stream,
        WsEventSourceConfig {
            signal: execution.options.stream.request.signal.clone(),
            session_closed: request
                .entry
                .as_ref()
                .map(|entry| cache_entry_mutex(entry).session_closed.signal()),
            idle_timeout_ms: execution.http_timeout_ms,
            sender: sender.clone(),
            partial: output.clone(),
            websocket_started,
            start_emitted,
            liveness,
        },
    );
    Ok((request, source))
}

async fn finish_websocket_stream(
    execution: &WebSocketExecution<'_>,
    request: PreparedWebSocketRequest,
    source: WsEventSource,
    output: &mut AssistantMessage,
    result: Result<(), ResponsesStreamFailure<CodexStreamError>>,
    use_cached_context: bool,
) -> Result<(), CodexStreamError> {
    let (mut connection, liveness) = source.into_connection();
    let aborted = is_aborted(execution.options.stream.request.signal.as_ref());
    let result = result.map_err(CodexStreamError::from_responses_failure).and_then(|()| {
        if !aborted && use_cached_context {
            save_websocket_continuation(execution.model, &execution.body, request.entry.as_ref(), output)?;
        }
        Ok(())
    });
    if let Err(error) = &result {
        append_websocket_liveness_diagnostic(output, error, &liveness);
        if let Some(entry) = &request.entry {
            cache_entry_mutex(entry).continuation = None;
        }
        connection.closed = true;
    }
    let keep_connection = !aborted && result.is_ok();
    release_websocket(request.lease, Some(connection), keep_connection).await;
    result
}

fn websocket_unavailable() -> CodexStreamError {
    CodexStreamError::Transport("WebSocket transport is not available in this runtime".to_owned().into())
}

fn websocket_request_body(
    execution: &WebSocketExecution<'_>,
    entry: Option<&Arc<Mutex<CacheEntry>>>,
    use_cached_context: bool,
) -> Result<JsValue, CallbackError> {
    if use_cached_context {
        match entry {
            Some(entry) => {
                let mut entry_state = cache_entry_mutex(entry);
                build_cached_websocket_request_body(&mut entry_state, &execution.body)
            }
            None => Ok(execution.body.clone()),
        }
    } else {
        Ok(execution.body.clone())
    }
}

fn record_websocket_request_stats(
    session_id: &JsString,
    request_body: &JsValue,
    reused: bool,
    use_cached_context: bool,
) -> bool {
    let null_body = matches!(request_body, JsValue::Null);
    let request_items = request_body
        .get("input")
        .and_then(payload_length)
        .filter(|length| !matches!(length, JsValue::Null))
        .unwrap_or(JsValue::Number(0.0));
    let previous_response_id = request_body
        .get("previous_response_id")
        .filter(|value| js_json::is_truthy(value))
        .cloned();
    let store_true = request_body.get("store").and_then(JsValue::as_bool) == Some(true);
    update_websocket_debug_stats(session_id, |stats| {
        stats.requests += 1;
        if reused {
            stats.connections_reused += 1;
        } else {
            stats.connections_created += 1;
        }
        if use_cached_context {
            stats.cached_context_requests += 1;
        }
        if null_body {
            return;
        }
        if store_true {
            stats.store_true_requests += 1;
        }
        stats.last_input_items = request_items.clone();
        if let Some(previous_response_id) = previous_response_id {
            stats.delta_requests += 1;
            stats.last_delta_input_items = Some(request_items);
            stats.last_previous_response_id = Some(previous_response_id);
        } else {
            stats.full_context_requests += 1;
            stats.last_delta_input_items = None;
            stats.last_previous_response_id = None;
        }
    });
    null_body
}

fn append_websocket_liveness_diagnostic(
    output: &mut AssistantMessage,
    error: &CodexStreamError,
    liveness: &WebSocketLiveness,
) {
    append_assistant_message_diagnostic(
        &mut output.diagnostics,
        create_assistant_message_diagnostic("websocket_liveness", &error.thrown_value(), Some(liveness.details())),
    );
}

fn save_websocket_continuation(
    model: &Model,
    body: &JsValue,
    entry: Option<&Arc<Mutex<CacheEntry>>>,
    output: &AssistantMessage,
) -> Result<(), CodexStreamError> {
    let Some(entry) = entry else {
        return Ok(());
    };
    let Some(response_id) = output.response_id.as_ref().filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let items = convert_response_items(model, output).map_err(CodexStreamError::Transport)?;
    cache_entry_mutex(entry).continuation = Some(CachedWebSocketContinuationState {
        last_request_body: body.clone(),
        last_response_id: response_id.clone(),
        last_response_items: items,
    });
    Ok(())
}

async fn send_websocket_create_frame(
    sink: &mut SplitSink<WsStream, Message>,
    body: &JsValue,
) -> Result<(), CodexStreamError> {
    let frame_json = serde_json::to_string(&response_create_frame(body))
        .map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
    sink.send(Message::text(frame_json))
        .await
        .map_err(|error| CodexStreamError::Transport(websocket_error_message(&error).into()))
}
