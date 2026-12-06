//! Per-session WebSocket connection cache: leases, reuse, release, idle expiry and debug stats.

use super::*;

pub(super) struct CacheEntry {
    pub(super) socket: Option<WsConnection>,
    busy: bool,
    created_at: tokio::time::Instant,
    idle_cancel: AbortController,
    /// Aborted by `closeOpenAICodexWebSocketSessions`; a leased socket then sends `debug_close`.
    pub(super) session_closed: AbortController,
    pub(super) continuation: Option<CachedWebSocketContinuationState>,
}

#[derive(Clone, Default)]
pub(super) struct CachedWebSocketContinuationState {
    pub(super) last_request_body: JsValue,
    pub(super) last_response_id: String,
    pub(super) last_response_items: Vec<JsValue>,
}

pub(super) struct WsLease {
    connection: Option<WsConnection>,
    cache_key: Option<(JsString, WebSocketCacheIdentity)>,
    pub(super) entry: Option<Arc<Mutex<CacheEntry>>>,
    pub(super) reused: bool,
}

impl WsLease {
    pub(super) fn take_connection(&mut self) -> Option<WsConnection> {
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

pub(super) fn cache_entry_mutex(entry: &Arc<Mutex<CacheEntry>>) -> std::sync::MutexGuard<'_, CacheEntry> {
    entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cache_lock() -> std::sync::MutexGuard<'static, WebSocketSessionCache> {
    websocket_session_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `getOpenAICodexWebSocketDebugStats`.
pub fn get_openai_codex_websocket_debug_stats(session_id: &JsString) -> Option<OpenAICodexWebSocketDebugStats> {
    websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(session_id)
        .cloned()
}

/// `resetOpenAICodexWebSocketDebugStats`.
pub fn reset_openai_codex_websocket_debug_stats(session_id: Option<&JsString>) {
    let mut stats = websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match session_id.filter(|session_id| !session_id.is_empty()) {
        Some(session_id) => {
            stats.remove(session_id);
        }
        None => stats.clear(),
    }
}

pub(super) fn update_websocket_debug_stats(
    session_id: &JsString,
    update: impl FnOnce(&mut OpenAICodexWebSocketDebugStats),
) {
    let mut stats = websocket_debug_stats_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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

pub(super) fn register_websocket_cleanup() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        let _ = register_session_resource_cleanup(Box::new(|session_id| {
            close_openai_codex_websocket_sessions(session_id);
            Ok(())
        }));
    });
}

pub(super) fn record_websocket_failure(session_id: Option<&JsString>, error: &CodexStreamError) {
    let Some(session_id) = session_id.filter(|session_id| !session_id.is_empty()) else {
        return;
    };
    update_websocket_debug_stats(session_id, |stats| {
        stats.websocket_failures += 1;
        stats.last_websocket_error = Some(format_thrown_value(&error.thrown_value()));
    });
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

pub(super) async fn acquire_websocket(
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

pub(super) async fn release_websocket(lease: WsLease, mut connection: Option<WsConnection>, keep: bool) {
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
