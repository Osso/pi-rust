//! Reading Responses events from a WebSocket with liveness tracking.

use super::*;

enum WsWait {
    Message(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    Ping,
    PongTimeout,
    Idle,
    Aborted,
    SessionClosed,
}

pub(super) struct WebSocketLiveness {
    started_at: tokio::time::Instant,
    pings_sent: u64,
    pongs_received: u64,
    last_ping_at: Option<tokio::time::Instant>,
    last_pong_at: Option<tokio::time::Instant>,
    last_event_at: Option<tokio::time::Instant>,
    last_event_type: Option<String>,
}

impl WebSocketLiveness {
    pub(super) fn new() -> Self {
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

    pub(super) fn details(&self) -> Map<String, Value> {
        let now = tokio::time::Instant::now();
        let milliseconds_since = |at: Option<tokio::time::Instant>| {
            at.map_or(Value::Null, |at| {
                Value::from(now.saturating_duration_since(at).as_millis() as u64)
            })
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

pub(super) struct WsEventSourceConfig {
    pub(super) signal: Option<AbortSignal>,
    pub(super) session_closed: Option<AbortSignal>,
    pub(super) idle_timeout_ms: Option<f64>,
    pub(super) sender: AssistantMessageEventSender,
    pub(super) partial: AssistantMessage,
    pub(super) websocket_started: Arc<AtomicBool>,
    pub(super) start_emitted: Arc<AtomicBool>,
    pub(super) liveness: WebSocketLiveness,
}

pub(super) struct WsEventSource {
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
    pub(super) fn new(
        sink: SplitSink<WsStream, Message>,
        stream: SplitStream<WsStream>,
        config: WsEventSourceConfig,
    ) -> Self {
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

    pub(super) fn into_connection(self) -> (WsConnection, WebSocketLiveness) {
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
