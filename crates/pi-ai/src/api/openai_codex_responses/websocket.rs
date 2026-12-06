use super::*;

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
                // TS has no application message listener between requests.
                Poll::Ready(Some(Ok(_))) => {}
            }
        }
    }
}

struct CacheEntry {
    socket: Option<WsConnection>,
    busy: bool,
    created_at: tokio::time::Instant,
    idle_cancel: AbortController,
    /// Aborted by `closeOpenAICodexWebSocketSessions`; a leased socket then sends `debug_close`.
    session_closed: AbortController,
    continuation: Option<CachedWebSocketContinuationState>,
}

#[derive(Clone, Default)]
struct CachedWebSocketContinuationState {
    last_request_body: JsValue,
    last_response_id: String,
    last_response_items: Vec<JsValue>,
}

struct WsLease {
    connection: Option<WsConnection>,
    cache_key: Option<(JsString, WebSocketCacheIdentity)>,
    entry: Option<Arc<Mutex<CacheEntry>>>,
    reused: bool,
}

impl WsLease {
    fn take_connection(&mut self) -> Option<WsConnection> {
        self.connection.take()
    }
}

type WebSocketCacheIdentity = (String, String);
type WebSocketSessionCache = BTreeMap<JsString, BTreeMap<WebSocketCacheIdentity, Arc<Mutex<CacheEntry>>>>;

fn websocket_session_cache() -> &'static Mutex<WebSocketSessionCache> {
    static CACHE: OnceLock<Mutex<WebSocketSessionCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn websocket_debug_stats_store() -> &'static Mutex<BTreeMap<JsString, OpenAICodexWebSocketDebugStats>> {
    static STATS: OnceLock<Mutex<BTreeMap<JsString, OpenAICodexWebSocketDebugStats>>> = OnceLock::new();
    STATS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn cache_entry_mutex(entry: &Arc<Mutex<CacheEntry>>) -> std::sync::MutexGuard<'_, CacheEntry> {
    entry.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn cache_lock() -> std::sync::MutexGuard<'static, WebSocketSessionCache> {
    websocket_session_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `getOpenAICodexWebSocketDebugStats`.
pub fn get_openai_codex_websocket_debug_stats(session_id: &JsString) -> Option<OpenAICodexWebSocketDebugStats> {
    websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(session_id)
        .cloned()
}

/// `resetOpenAICodexWebSocketDebugStats`.
pub fn reset_openai_codex_websocket_debug_stats(session_id: Option<&JsString>) {
    let mut stats = websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match session_id.filter(|session_id| !session_id.is_empty()) {
        Some(session_id) => {
            stats.remove(session_id);
        }
        None => stats.clear(),
    }
}

fn update_websocket_debug_stats(session_id: &JsString, update: impl FnOnce(&mut OpenAICodexWebSocketDebugStats)) {
    let mut stats = websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = stats.entry(session_id.to_owned()).or_default();
    update(entry);
}

/// `closeOpenAICodexWebSocketSessions`.
pub fn close_openai_codex_websocket_sessions(session_id: Option<&JsString>) {
    let mut cache = cache_lock();
    let mut sockets = Vec::new();
    match session_id.filter(|session_id| !session_id.is_empty()) {
        Some(session_id) => {
            if let Some(account_entries) = cache.remove(session_id) {
                for entry in account_entries.into_values() {
                    let mut entry = cache_entry_mutex(&entry);
                    entry.idle_cancel.abort(None);
                    entry.session_closed.abort(None);
                    if let Some(socket) = entry.socket.take() {
                        sockets.push(socket);
                    }
                }
            }
        }
        None => {
            for account_entries in std::mem::take(&mut *cache).into_values() {
                for entry in account_entries.into_values() {
                    let mut entry = cache_entry_mutex(&entry);
                    entry.idle_cancel.abort(None);
                    entry.session_closed.abort(None);
                    if let Some(socket) = entry.socket.take() {
                        sockets.push(socket);
                    }
                }
            }
        }
    }
    drop(cache);
    // The source's `socket.close()` returns before the close frame is written;
    // the frame needs a runtime, so without one the sockets are only dropped.
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        for socket in sockets {
            runtime.spawn(close_websocket(socket, 1000, "debug_close"));
        }
    }
}

fn register_websocket_cleanup() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        let _ = register_session_resource_cleanup(Box::new(|session_id| {
            close_openai_codex_websocket_sessions(session_id);
            Ok(())
        }));
    });
}

fn record_websocket_failure(session_id: Option<&JsString>, error: &CodexStreamError) {
    let Some(session_id) = session_id.filter(|session_id| !session_id.is_empty()) else {
        return;
    };
    update_websocket_debug_stats(session_id, |stats| {
        stats.websocket_failures += 1;
        stats.last_websocket_error = Some(format_thrown_value(&error.thrown_value()));
    });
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

enum AcquireDecision {
    Reuse(Arc<Mutex<CacheEntry>>, WsConnection),
    Expired(Option<WsConnection>),
    Busy,
    Fresh,
}

fn hosted_tools_cache_identity(body: &JsValue) -> Result<String, CodexStreamError> {
    if matches!(body, JsValue::Null) {
        return Err(format_codex_callback_error(codex_type_error(
            "Cannot read properties of null (reading 'tools')",
        )));
    }

    let Some(tools) = body.get("tools").filter(|tools| !matches!(tools, JsValue::Null)) else {
        return Ok("[]".to_owned());
    };
    let Some(tools) = tools.as_array() else {
        return Err(format_codex_callback_error(codex_type_error(
            "body.tools.filter is not a function",
        )));
    };
    if tools.iter().any(|tool| matches!(tool, JsValue::Null)) {
        return Err(format_codex_callback_error(codex_type_error(
            "Cannot read properties of null (reading 'type')",
        )));
    }

    let hosted_tools = tools.iter().filter(|tool| !is_function_tool(tool)).cloned().collect();
    Ok(js_json::stringify_lossless(&JsValue::Array(hosted_tools)))
}

fn is_function_tool(tool: &JsValue) -> bool {
    tool.get("type")
        .and_then(JsValue::as_string)
        .and_then(|value| value.to_utf8().ok())
        .is_some_and(|value| value == "function")
}

fn take_cached_connection(session_id: &JsString, identity: &WebSocketCacheIdentity) -> AcquireDecision {
    let mut cache = cache_lock();
    let Some(entry) = cache.get(session_id).and_then(|entries| entries.get(identity)).cloned() else {
        return AcquireDecision::Fresh;
    };
    let mut entry_state = cache_entry_mutex(&entry);
    entry_state.idle_cancel.abort(None);
    if entry_state.busy {
        return AcquireDecision::Busy;
    }
    let expired = entry_state.created_at.elapsed() >= Duration::from_millis(SESSION_WEBSOCKET_MAX_AGE_MS);
    let mut socket = entry_state.socket.take();
    let reusable = socket.as_mut().is_some_and(WsConnection::is_reusable);
    match socket {
        Some(socket) if !expired && reusable => {
            entry_state.busy = true;
            drop(entry_state);
            AcquireDecision::Reuse(entry, socket)
        }
        socket => {
            drop(entry_state);
            remove_cached_entry(&mut cache, session_id, identity, &entry);
            AcquireDecision::Expired(socket)
        }
    }
}

async fn acquire_websocket(
    url: &JsString,
    headers: &IndexMap<String, JsString>,
    session_id: Option<&JsString>,
    account_id: &str,
    body: &JsValue,
    signal: Option<AbortSignal>,
    connect_timeout_ms: Option<f64>,
) -> Result<WsLease, CodexStreamError> {
    let Some(session_id) = session_id else {
        let connection = connect_websocket(url, headers, signal, connect_timeout_ms).await?;
        return Ok(WsLease {
            connection: Some(connection),
            cache_key: None,
            entry: None,
            reused: false,
        });
    };

    let identity = (account_id.to_owned(), hosted_tools_cache_identity(body)?);
    let decision = take_cached_connection(session_id, &identity);
    match decision {
        AcquireDecision::Reuse(entry, connection) => Ok(WsLease {
            connection: Some(connection),
            cache_key: Some((session_id.to_owned(), identity)),
            entry: Some(entry),
            reused: true,
        }),
        AcquireDecision::Expired(socket) => {
            if let Some(socket) = socket {
                close_websocket(socket, 1000, "connection_age_limit").await;
            }
            let connection = connect_websocket(url, headers, signal, connect_timeout_ms).await?;
            let entry = insert_cached_entry(session_id, identity.clone());
            Ok(WsLease {
                connection: Some(connection),
                cache_key: Some((session_id.to_owned(), identity)),
                entry: Some(entry),
                reused: false,
            })
        }
        AcquireDecision::Busy => {
            let connection = connect_websocket(url, headers, signal, connect_timeout_ms).await?;
            Ok(WsLease {
                connection: Some(connection),
                cache_key: None,
                entry: None,
                reused: false,
            })
        }
        AcquireDecision::Fresh => {
            let connection = connect_websocket(url, headers, signal, connect_timeout_ms).await?;
            let entry = insert_cached_entry(session_id, identity.clone());
            Ok(WsLease {
                connection: Some(connection),
                cache_key: Some((session_id.to_owned(), identity)),
                entry: Some(entry),
                reused: false,
            })
        }
    }
}

fn insert_cached_entry(session_id: &JsString, identity: WebSocketCacheIdentity) -> Arc<Mutex<CacheEntry>> {
    let entry = Arc::new(Mutex::new(CacheEntry {
        socket: None,
        busy: true,
        created_at: tokio::time::Instant::now(),
        idle_cancel: AbortController::new(),
        session_closed: AbortController::new(),
        continuation: None,
    }));
    cache_lock()
        .entry(session_id.to_owned())
        .or_default()
        .insert(identity, Arc::clone(&entry));
    entry
}

fn remove_cached_entry(
    cache: &mut WebSocketSessionCache,
    session_id: &JsString,
    identity: &WebSocketCacheIdentity,
    entry: &Arc<Mutex<CacheEntry>>,
) {
    if let Some(entries) = cache.get_mut(session_id) {
        if entries.get(identity).is_some_and(|current| Arc::ptr_eq(current, entry)) {
            entries.remove(identity);
        }
        if entries.is_empty() {
            cache.remove(session_id);
        }
    }
}

async fn release_websocket(lease: WsLease, mut connection: Option<WsConnection>, keep: bool) {
    let Some((session_id, identity)) = lease.cache_key else {
        if let Some(connection) = connection {
            close_websocket(connection, 1000, "done").await;
        }
        return;
    };
    let Some(entry) = lease.entry else {
        if let Some(connection) = connection {
            close_websocket(connection, 1000, "done").await;
        }
        return;
    };
    let open = keep && connection.as_mut().is_some_and(WsConnection::is_reusable);
    // Check session cleanup and park the socket under one lock (cache, then entry, like
    // `close_openai_codex_websocket_sessions`), so a concurrent close cannot be missed.
    let idle_cancel = {
        let mut cache = cache_lock();
        let mut entry_state = cache_entry_mutex(&entry);
        entry_state.busy = false;
        if !open || entry_state.session_closed.signal().aborted() {
            entry_state.idle_cancel.abort(None);
            entry_state.socket = None;
            drop(entry_state);
            remove_cached_entry(&mut cache, &session_id, &identity, &entry);
            None
        } else {
            entry_state.socket = connection.take();
            entry_state.idle_cancel = AbortController::new();
            Some(entry_state.idle_cancel.signal())
        }
    };
    let Some(idle_cancel) = idle_cancel else {
        if let Some(connection) = connection {
            close_websocket(connection, 1000, "done").await;
        }
        return;
    };
    schedule_session_websocket_expiry(session_id, identity, entry, idle_cancel);
}

fn poll_cached_socket(entry: &Arc<Mutex<CacheEntry>>, idle_cancel: &AbortSignal, cx: &mut TaskContext<'_>) -> Poll<()> {
    let mut entry_state = cache_entry_mutex(entry);
    // The lease can be acquired and released again between polls. Check this
    // idle period's cancellation under the same lock as socket acquisition.
    if idle_cancel.aborted() {
        return Poll::Ready(());
    }
    if let Some(socket) = entry_state.socket.as_mut() {
        socket.poll_idle_frames(cx);
    }
    // Expiry or acquisition owns cache removal, even after a peer close.
    Poll::Pending
}

fn schedule_session_websocket_expiry(
    session_id: JsString,
    identity: WebSocketCacheIdentity,
    entry: Arc<Mutex<CacheEntry>>,
    idle_cancel: AbortSignal,
) {
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = idle_cancel.wait() => return,
            () = tokio::time::sleep(Duration::from_millis(SESSION_WEBSOCKET_CACHE_TTL_MS)) => {}
            () = std::future::poll_fn(|cx| poll_cached_socket(&entry, &idle_cancel, cx)) => return,
        }
        let socket = {
            let mut cache = cache_lock();
            let mut entry_state = cache_entry_mutex(&entry);
            if entry_state.busy || idle_cancel.aborted() {
                return;
            }
            let Some(socket) = entry_state.socket.take() else {
                return;
            };
            remove_cached_entry(&mut cache, &session_id, &identity, &entry);
            socket
        };
        close_websocket(socket, 1000, "idle_timeout").await;
    });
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
    start_emitted: &mut bool,
    mut diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<(), CodexStreamError> {
    register_websocket_cleanup();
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
        let start_emitted_flag = Arc::new(AtomicBool::new(*start_emitted));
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
        *start_emitted = start_emitted_flag.load(Ordering::SeqCst);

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
    // Frozen setup throws before the release try/finally. Keep the busy socket
    // reachable by explicit session cleanup, rather than inventing recovery.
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

async fn process_websocket_stream(
    execution: &WebSocketExecution<'_>,
    output: &mut AssistantMessage,
    sender: &AssistantMessageEventSender,
    use_cached_context: bool,
    websocket_started: Arc<AtomicBool>,
    start_emitted: Arc<AtomicBool>,
    diagnostic: Option<&mut CodexDiagnosticObserver>,
) -> Result<(), CodexStreamError> {
    let mut lease = acquire_websocket(
        &resolve_codex_websocket_url(&execution.model.base_url),
        &execution.headers,
        execution.cache_session_id,
        execution.account_id,
        &execution.body,
        execution.options.stream.request.signal.clone(),
        execution.websocket_connect_timeout_ms,
    )
    .await?;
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
    let body = &execution.body;

    if let Some(session_id) = execution.cache_session_id {
        let null_body = record_websocket_request_stats(session_id, &request_body, lease.reused, use_cached_context);
        if null_body {
            return Err(retain_busy_websocket_setup_error(
                lease,
                codex_type_error("Cannot read properties of null (reading 'store')"),
            ));
        }
    }

    let mut connection = lease.take_connection().ok_or_else(|| {
        CodexStreamError::Transport("WebSocket transport is not available in this runtime".to_owned().into())
    })?;
    let stream = connection.take_stream().ok_or_else(|| {
        CodexStreamError::Transport("WebSocket transport is not available in this runtime".to_owned().into())
    })?;
    let (mut sink, split_stream) = stream.split();
    let liveness = WebSocketLiveness::new();
    if let Err(error) = send_websocket_create_frame(&mut sink, &request_body).await {
        append_websocket_liveness_diagnostic(output, &error, &liveness);
        connection.closed = true;
        release_websocket(lease, None, false).await;
        return Err(error);
    }

    let mut source = WsEventSource::new(
        sink,
        split_stream,
        WsEventSourceConfig {
            signal: execution.options.stream.request.signal.clone(),
            session_closed: entry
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
    let result = process_responses_stream(
        &mut source,
        output,
        sender,
        execution.model,
        Some(&codex_stream_options(execution.model, &execution.body)),
    )
    .await;
    let (mut connection, liveness) = source.into_connection();

    let aborted = is_aborted(execution.options.stream.request.signal.as_ref());
    let result = result.map_err(CodexStreamError::from_responses_failure).and_then(|()| {
        if !aborted && use_cached_context {
            save_websocket_continuation(execution.model, body, entry.as_ref(), output)?;
        }
        Ok(())
    });
    if let Err(error) = &result {
        append_websocket_liveness_diagnostic(output, error, &liveness);
    }
    if result.is_err() {
        if let Some(entry) = &entry {
            cache_entry_mutex(entry).continuation = None;
        }
        connection.closed = true;
    }
    let keep_connection = !aborted && result.is_ok();
    release_websocket(lease, Some(connection), keep_connection).await;
    result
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
        match previous_response_id {
            Some(previous_response_id) => {
                stats.delta_requests += 1;
                stats.last_delta_input_items = Some(request_items);
                stats.last_previous_response_id = Some(previous_response_id);
            }
            None => {
                stats.full_context_requests += 1;
                stats.last_delta_input_items = None;
                stats.last_previous_response_id = None;
            }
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

fn response_create_frame(body: &JsValue) -> JsValue {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String("response.create".into()));
    frame.extend(spread_payload_properties(body));
    JsValue::Object(frame)
}

fn spread_payload_properties(body: &JsValue) -> JsObject {
    let mut frame = JsObject::new();
    match body {
        JsValue::Object(object) => {
            for (key, value) in object {
                frame.insert(key.clone(), value.clone());
            }
        }
        JsValue::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                frame.insert(index.to_string().into(), value.clone());
            }
        }
        JsValue::String(text) => {
            for (index, unit) in text.units().iter().enumerate() {
                frame.insert(
                    index.to_string().into(),
                    JsValue::String(JsString::from_utf16(vec![*unit])),
                );
            }
        }
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => {}
    }
    frame
}

fn convert_response_items(model: &Model, output: &AssistantMessage) -> Result<Vec<JsValue>, JsString> {
    let response_context = Context {
        system_prompt: None,
        messages: vec![ChatMessage::Assistant(Box::new(output.clone()))],
        tools: None,
    };
    convert_responses_messages(
        model,
        &response_context,
        &codex_tool_call_providers(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(false),
        }),
    )
    .map(|items| {
        items
            .into_iter()
            .filter(|item| {
                !item
                    .get("type")
                    .and_then(JsValue::as_string)
                    .is_some_and(|kind| kind == "function_call_output")
            })
            .collect()
    })
}

fn codex_type_error(message: impl Into<JsString>) -> CallbackError {
    pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .into()
}

fn request_body_without_input(body: &JsValue) -> Result<JsValue, CallbackError> {
    if matches!(body, JsValue::Null) {
        return Err(codex_type_error(
            "Cannot destructure property 'input' of 'body' as it is null.",
        ));
    }
    let mut rest = spread_payload_properties(body);
    rest.shift_remove("input");
    rest.shift_remove("previous_response_id");
    Ok(JsValue::Object(rest))
}

fn request_bodies_match_except_input(a: &JsValue, b: &JsValue) -> Result<bool, CallbackError> {
    Ok(js_json::stringify_lossless(&request_body_without_input(a)?)
        == js_json::stringify_lossless(&request_body_without_input(b)?))
}

fn input_or_empty(body: &JsValue) -> JsValue {
    body.get("input")
        .filter(|value| !matches!(value, JsValue::Null))
        .cloned()
        .unwrap_or_else(|| JsValue::Array(Vec::new()))
}

fn payload_length(value: &JsValue) -> Option<JsValue> {
    match value {
        JsValue::Array(values) => Some(JsValue::Number(values.len() as f64)),
        JsValue::String(text) => Some(JsValue::Number(text.units().len() as f64)),
        JsValue::Object(properties) => properties.get("length").cloned(),
        _ => None,
    }
}

fn spread_cached_input(value: JsValue) -> Result<Vec<JsValue>, CallbackError> {
    match value.into_parts() {
        JsValueParts::Array(values) => Ok(values),
        JsValueParts::String(text) => {
            let mut index = 0;
            let mut values = Vec::new();
            while index < text.units().len() {
                let paired = (0xd800..=0xdbff).contains(&text.units()[index])
                    && text
                        .units()
                        .get(index + 1)
                        .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit));
                let end = index + if paired { 2 } else { 1 };
                values.push(JsValue::String(text.slice(index, end)));
                index = end;
            }
            Ok(values)
        }
        _ => Err(codex_type_error(
            "(continuation.lastRequestBody.input ?? []) is not iterable",
        )),
    }
}

fn slice_cached_input(value: &JsValue, start: usize, end: usize) -> Result<JsValue, CallbackError> {
    match value {
        JsValue::Array(values) => Ok(JsValue::Array(
            values[start.min(values.len())..end.min(values.len())].to_vec(),
        )),
        JsValue::String(text) => Ok(JsValue::String(
            text.slice(start.min(text.units().len()), end.min(text.units().len())),
        )),
        _ => Err(codex_type_error("currentInput.slice is not a function")),
    }
}

fn cached_websocket_input_delta(
    body: &JsValue,
    continuation: &CachedWebSocketContinuationState,
) -> Result<Option<JsValue>, CallbackError> {
    if !request_bodies_match_except_input(body, &continuation.last_request_body)? {
        return Ok(None);
    }
    let current = input_or_empty(body);
    let mut baseline = spread_cached_input(input_or_empty(&continuation.last_request_body))?;
    baseline.extend(continuation.last_response_items.iter().cloned());
    let length = payload_length(&current)
        .map(|value| js_json::to_js_number(&value))
        .transpose()
        .map_err(codex_type_error)?
        .unwrap_or(f64::NAN);
    if length < baseline.len() as f64 {
        return Ok(None);
    }
    let prefix = slice_cached_input(&current, 0, baseline.len())?;
    if js_json::stringify_lossless(&prefix) != js_json::stringify_lossless(&JsValue::Array(baseline.clone())) {
        return Ok(None);
    }
    slice_cached_input(&current, baseline.len(), usize::MAX).map(Some)
}

fn build_cached_websocket_request_body(entry: &mut CacheEntry, body: &JsValue) -> Result<JsValue, CallbackError> {
    let Some(continuation) = entry.continuation.clone() else {
        return Ok(body.clone());
    };
    let Some(delta) = cached_websocket_input_delta(body, &continuation)? else {
        entry.continuation = None;
        return Ok(body.clone());
    };
    if continuation.last_response_id.is_empty() {
        entry.continuation = None;
        return Ok(body.clone());
    }
    let mut object = spread_payload_properties(body);
    object.insert(
        "previous_response_id".into(),
        JsValue::String(continuation.last_response_id.into()),
    );
    object.insert("input".into(), delta);
    Ok(JsValue::Object(object))
}

enum WsWait {
    Message(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    Ping,
    PongTimeout,
    Idle,
    Aborted,
    SessionClosed,
}

struct WebSocketLiveness {
    started_at: tokio::time::Instant,
    pings_sent: u64,
    pongs_received: u64,
    last_ping_at: Option<tokio::time::Instant>,
    last_pong_at: Option<tokio::time::Instant>,
    last_event_at: Option<tokio::time::Instant>,
    last_event_type: Option<String>,
}

impl WebSocketLiveness {
    fn new() -> Self {
        Self {
            started_at: tokio::time::Instant::now(),
            pings_sent: 0,
            pongs_received: 0,
            last_ping_at: None,
            last_pong_at: None,
            last_event_at: None,
            last_event_type: None,
        }
    }

    fn details(&self) -> Map<String, Value> {
        let now = tokio::time::Instant::now();
        let milliseconds_since = |at: Option<tokio::time::Instant>| {
            at.map(|at| Value::from(now.saturating_duration_since(at).as_millis() as u64))
                .unwrap_or(Value::Null)
        };
        let mut details = Map::new();
        details.insert(
            "elapsedMs".to_owned(),
            Value::from(now.saturating_duration_since(self.started_at).as_millis() as u64),
        );
        details.insert("pingsSent".to_owned(), Value::from(self.pings_sent));
        details.insert("pongsReceived".to_owned(), Value::from(self.pongs_received));
        details.insert("msSinceLastPing".to_owned(), milliseconds_since(self.last_ping_at));
        details.insert("msSinceLastPong".to_owned(), milliseconds_since(self.last_pong_at));
        details.insert("msSinceLastEvent".to_owned(), milliseconds_since(self.last_event_at));
        details.insert(
            "lastEventType".to_owned(),
            self.last_event_type.clone().map_or(Value::Null, Value::String),
        );
        details
    }
}

struct WsEventSourceConfig {
    signal: Option<AbortSignal>,
    session_closed: Option<AbortSignal>,
    idle_timeout_ms: Option<f64>,
    sender: AssistantMessageEventSender,
    partial: AssistantMessage,
    websocket_started: Arc<AtomicBool>,
    start_emitted: Arc<AtomicBool>,
    liveness: WebSocketLiveness,
}

struct WsEventSource {
    sink: SplitSink<WsStream, Message>,
    stream: SplitStream<WsStream>,
    signal: Option<AbortSignal>,
    /// Cleared once the `debug_close` frame is sent; the peer's close then ends the stream.
    session_closed: Option<AbortSignal>,
    idle_timeout_ms: Option<f64>,
    queue: VecDeque<JsValue>,
    done: bool,
    failed: Option<CodexStreamError>,
    saw_completion: bool,
    closed: bool,
    first_event: bool,
    sender: AssistantMessageEventSender,
    partial: AssistantMessage,
    websocket_started: Arc<AtomicBool>,
    start_emitted: Arc<AtomicBool>,
    liveness: WebSocketLiveness,
    ping_interval: tokio::time::Interval,
    pong_deadline: Option<tokio::time::Instant>,
    idle_deadline: Option<tokio::time::Instant>,
}

impl WsEventSource {
    fn new(sink: SplitSink<WsStream, Message>, stream: SplitStream<WsStream>, config: WsEventSourceConfig) -> Self {
        Self {
            sink,
            stream,
            signal: config.signal,
            session_closed: config.session_closed,
            idle_timeout_ms: config.idle_timeout_ms,
            queue: VecDeque::new(),
            done: false,
            failed: None,
            saw_completion: false,
            closed: false,
            first_event: true,
            sender: config.sender,
            partial: config.partial,
            websocket_started: config.websocket_started,
            start_emitted: config.start_emitted,
            liveness: config.liveness,
            ping_interval: tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_millis(WEBSOCKET_PING_INTERVAL_MS),
                Duration::from_millis(WEBSOCKET_PING_INTERVAL_MS),
            ),
            pong_deadline: None,
            idle_deadline: None,
        }
    }

    fn into_connection(self) -> (WsConnection, WebSocketLiveness) {
        let Self {
            sink,
            stream,
            closed,
            liveness,
            ..
        } = self;
        let connection = match sink.reunite(stream) {
            Ok(stream) => WsConnection {
                stream: Some(stream),
                closed,
            },
            Err(_) => WsConnection {
                stream: None,
                closed: true,
            },
        };
        (connection, liveness)
    }

    fn emit_start_if_needed(&mut self) {
        if !self.first_event {
            return;
        }
        self.first_event = false;
        self.websocket_started.store(true, Ordering::SeqCst);
        if !self.start_emitted.swap(true, Ordering::SeqCst) {
            self.sender.push(AssistantMessageEvent::Start {
                partial: self.partial.clone(),
            });
        }
    }

    fn fail(&mut self, error: CodexStreamError) {
        self.failed = Some(error);
        self.done = true;
    }

    fn handle_text(&mut self, text: &str) {
        // TS `if (!text) return`: an empty message is ignored.
        if text.is_empty() {
            return;
        }
        let parsed: JsValue = match pi_js_compat::js_json::parse_lossless(text) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.fail(CodexStreamError::Protocol {
                    message: JsString::join(["Invalid Codex WebSocket JSON: ".into(), error.into_message()], ""),
                    payload: Some(JsValue::String(text.into())),
                });
                return;
            }
        };
        if !matches!(parsed, JsValue::Object(_)) {
            self.fail(CodexStreamError::Protocol {
                message: "Invalid Codex WebSocket JSON: Expected JSON object".into(),
                payload: Some(JsValue::String(text.into())),
            });
            return;
        }
        if let Err(error) = crate::api::openai_responses_shared::validate_responses_metadata(&parsed) {
            self.fail(CodexStreamError::Transport(error.into()));
            return;
        }
        let event_type = parsed.get("type").and_then(ingress_metadata_text).unwrap_or_default();
        self.liveness.last_event_at = Some(tokio::time::Instant::now());
        self.liveness.last_event_type = Some(event_type.clone());
        let terminal = matches!(
            event_type.as_str(),
            "response.completed" | "response.done" | "response.incomplete"
        );
        if terminal {
            self.saw_completion = true;
        }
        match map_codex_event(parsed, None) {
            Ok(Some(event)) => {
                self.queue.push_back(event);
                if terminal {
                    self.done = true;
                }
            }
            Ok(None) => {}
            Err(error) => self.fail(error),
        }
    }

    async fn wait(&mut self) -> WsWait {
        let abort = async {
            match &self.signal {
                Some(signal) => signal.wait().await,
                None => std::future::pending().await,
            }
        };
        let idle_sleep = self.idle_timeout_ms.filter(|timeout| *timeout > 0.0).map(|timeout_ms| {
            let deadline = *self
                .idle_deadline
                .get_or_insert_with(|| tokio::time::Instant::now() + codex_timer_duration(timeout_ms));
            tokio::time::sleep_until(deadline)
        });
        let pong_deadline = self.pong_deadline;
        let session_closed = self.session_closed.clone();
        let session_closed = async {
            match &session_closed {
                Some(signal) => signal.wait().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = async {
                match pong_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => WsWait::PongTimeout,
            _ = self.ping_interval.tick() => WsWait::Ping,
            message = self.stream.next() => WsWait::Message(message),
            () = async {
                match idle_sleep {
                    Some(sleep) => sleep.await,
                    None => std::future::pending().await,
                }
            } => WsWait::Idle,
            _ = abort => WsWait::Aborted,
            _ = session_closed => WsWait::SessionClosed,
        }
    }

    async fn close_with(&mut self, code: u16, reason: &str) {
        self.closed = true;
        let frame = CloseFrame {
            code: CloseCode::from(code),
            reason: reason.to_owned().into(),
        };
        let _ = self.sink.send(Message::Close(Some(frame))).await;
    }
}

impl ResponsesEventSource for WsEventSource {
    type Error = CodexStreamError;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move {
            loop {
                if is_aborted(self.signal.as_ref()) {
                    self.closed = true;
                    return Err(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                }
                if let Some(event) = self.queue.pop_front() {
                    self.emit_start_if_needed();
                    return Ok(Some(event));
                }
                if self.done {
                    return match self.failed.take() {
                        Some(error) => Err(error),
                        None => Ok(None),
                    };
                }

                let outcome = self.wait().await;
                if matches!(
                    outcome,
                    WsWait::Message(Some(Ok(Message::Text(_) | Message::Binary(_))))
                ) {
                    self.idle_deadline = None;
                }
                match outcome {
                    WsWait::Message(Some(Ok(Message::Text(text)))) => {
                        self.handle_text(text.as_str());
                    }
                    WsWait::Message(Some(Ok(Message::Binary(bytes)))) => {
                        let mut decoder = pi_js_compat::text_decoder::Utf8StreamDecoder::new();
                        let mut text = decoder.decode(&bytes);
                        text.push_str(&decoder.finish());
                        self.handle_text(&text);
                    }
                    WsWait::Message(Some(Ok(Message::Close(frame)))) => {
                        self.closed = true;
                        if !self.saw_completion {
                            self.fail(close_error(frame.as_ref()));
                        }
                        self.done = true;
                    }
                    WsWait::Message(Some(Ok(Message::Ping(_)))) | WsWait::Message(Some(Ok(Message::Frame(_)))) => {}
                    WsWait::Message(Some(Ok(Message::Pong(_)))) => {
                        self.liveness.pongs_received += 1;
                        self.liveness.last_pong_at = Some(tokio::time::Instant::now());
                        self.pong_deadline = None;
                    }
                    WsWait::Message(Some(Err(error))) => {
                        self.closed = true;
                        self.fail(CodexStreamError::Transport(format!("WebSocket error: {error}").into()));
                    }
                    WsWait::Message(None) => {
                        self.closed = true;
                        if !self.saw_completion {
                            self.fail(CodexStreamError::Transport("WebSocket closed".to_owned().into()));
                        }
                        self.done = true;
                    }
                    WsWait::Ping => {
                        if self.sink.send(Message::Ping(Vec::new().into())).await.is_ok() {
                            let ping_at = tokio::time::Instant::now();
                            self.liveness.pings_sent += 1;
                            self.liveness.last_ping_at = Some(ping_at);
                            self.pong_deadline
                                .get_or_insert_with(|| ping_at + Duration::from_millis(WEBSOCKET_PONG_TIMEOUT_MS));
                        }
                    }
                    WsWait::PongTimeout => {
                        self.close_with(1000, "pong_timeout").await;
                        self.fail(CodexStreamError::Transport(
                            format!("WebSocket pong timeout after {WEBSOCKET_PONG_TIMEOUT_MS}ms").into(),
                        ));
                    }
                    WsWait::Idle => {
                        let timeout_ms = self.idle_timeout_ms.unwrap_or_default();
                        self.close_with(1000, "idle_timeout").await;
                        self.fail(CodexStreamError::Transport(
                            format!("WebSocket idle timeout after {timeout_ms}ms").into(),
                        ));
                    }
                    WsWait::SessionClosed => {
                        self.session_closed = None;
                        self.close_with(1000, "debug_close").await;
                    }
                    WsWait::Aborted => {
                        self.closed = true;
                        self.fail(CodexStreamError::Transport("Request was aborted".to_owned().into()));
                    }
                }
            }
        })
    }
}

fn close_error(frame: Option<&CloseFrame>) -> CodexStreamError {
    let code = u16::from(frame.map_or(CloseCode::Status, |frame| frame.code));
    let reason = frame.map_or("", |frame| frame.reason.as_str());
    let mut reason_text = if reason.is_empty() {
        String::new()
    } else {
        format!(" {reason}")
    };
    if reason_text.is_empty() && code == WEBSOCKET_MESSAGE_TOO_BIG_CLOSE_CODE {
        reason_text = " message too big".to_owned();
    }
    let message = pi_js_compat::string::js_trim(&format!("WebSocket closed {code}{reason_text}")).to_owned();
    let error = pi_js_compat::node_error::NativeNodeError::new("WebSocketCloseError", message)
        .with_property("code", JsValue::Number(f64::from(code)));
    CodexStreamError::Native(Box::new(error.into()))
}
