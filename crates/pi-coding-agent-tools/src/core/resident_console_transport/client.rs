//! Resident console client, event dispatch and reply handling.

use super::*;

struct ClientState<Event> {
    pending: Mutex<HashMap<JsString, oneshot::Sender<Result<(), JsString>>>>,
    listeners: EventListeners<Event>,
    close_listeners: DisconnectListeners,
    runtime: tokio::runtime::Handle,
    next_listener: AtomicU64,
    closed: AtomicBool,
    finish_guard: AtomicBool,
    finished: tokio::sync::watch::Sender<bool>,
}

pub struct ResidentConsoleClient<Entry, Event> {
    snapshot: ResidentConsoleSnapshot<Entry>,
    sender: LineSender,
    state: Arc<ClientState<Event>>,
}

impl<Entry, Event> ResidentConsoleClient<Entry, Event>
where
    Entry: DeserializeOwned + Send + 'static,
    Event: DeserializeOwned + Send + 'static,
{
    pub async fn connect(socket_path: impl Into<JsString>, service: ResidentConsoleService) -> Result<Self, JsString> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|error| JsString::from(error.to_string()))?;
        let socket_path = socket_path.into();
        assert_unix_socket_support()?;
        let stream = connect_resident_console(&socket_path).await?;
        let (read_half, write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let sender = spawn_writer(write_half);
        let _ = sender.send(Some(json!({
            "type": "attach",
            "version": RESIDENT_CONSOLE_PROTOCOL_VERSION,
            "service": service,
        })));
        let line = read_attach_line(&mut reader).await?;
        let snapshot = parse_attach_response::<Entry>(&line, service)?;
        let (finished, _finished_rx) = tokio::sync::watch::channel(false);
        let state = Arc::new(ClientState::new(runtime, finished));
        spawn_client_reader(reader, Arc::clone(&state));
        Ok(Self {
            snapshot,
            sender,
            state,
        })
    }

    pub fn snapshot(&self) -> &ResidentConsoleSnapshot<Entry> {
        &self.snapshot
    }

    pub async fn prompt(&self, id: impl Into<JsString>, text: impl Into<JsString>) -> Result<(), JsString> {
        let id = id.into();
        let text = text.into();
        if self.state.closed.load(Ordering::SeqCst) {
            return Err("Resident console is closed".into());
        }
        if id.is_empty() || text.is_empty() {
            return Err("Resident console prompt id and text are required".into());
        }
        let (result_sender, result_receiver) = oneshot::channel();
        {
            let mut pending = self.state.pending();
            if pending.contains_key(&id) {
                return Err(js_format!("Resident console prompt already pending: {}", id));
            }
            pending.insert(id.to_owned(), result_sender);
        }
        let _ = self
            .sender
            .send(Some(json!({"type": "prompt", "id": id, "text": text})));
        match result_receiver.await {
            Ok(result) => result,
            Err(_) => Err("Resident console disconnected".into()),
        }
    }

    pub fn on_event(&self, listener: EventListener<Event>) -> Unsubscribe {
        let id = self.state.next_listener.fetch_add(1, Ordering::SeqCst);
        {
            let mut events = self.state.listeners();
            events.listeners.push((id, listener));
            let unheard_events = std::mem::take(&mut events.unheard_events);
            for event in unheard_events {
                for (_, listener) in &events.listeners {
                    listener(&event);
                }
            }
        }
        let events = Arc::clone(&self.state.listeners);
        Box::new(move || {
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .listeners
                .retain(|(listener_id, _)| *listener_id != id);
        })
    }

    pub fn on_disconnect(&self, listener: DisconnectListener) -> Unsubscribe {
        let id = self.state.next_listener.fetch_add(1, Ordering::SeqCst);
        let late_error = {
            let mut state = self.state.close_listeners();
            match &mut *state {
                DisconnectState::Open(listeners) => {
                    listeners.push((id, Arc::clone(&listener)));
                    None
                }
                DisconnectState::Closed(error) => Some(error.clone()),
            }
        };
        if let Some(error) = late_error {
            self.state.runtime.spawn(async move {
                tokio::task::yield_now().await;
                listener(error);
            });
        }
        let close_listeners = Arc::clone(&self.state.close_listeners);
        Box::new(move || {
            if let DisconnectState::Open(listeners) = &mut *close_listeners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                listeners.retain(|(listener_id, _)| *listener_id != id);
            }
        })
    }

    pub async fn close(&self) {
        if self.state.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut finished = self.state.finished.subscribe();
        let _ = self.sender.send(Some(json!({"type": "disconnect"})));
        let _ = self.sender.send(None);
        let _ = finished.wait_for(|value| *value).await;
    }
}

impl<Event> ClientState<Event> {
    fn new(runtime: tokio::runtime::Handle, finished: tokio::sync::watch::Sender<bool>) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            listeners: Arc::new(Mutex::new(EventDispatchState {
                listeners: Vec::new(),
                unheard_events: Vec::new(),
            })),
            close_listeners: Arc::new(Mutex::new(DisconnectState::Open(Vec::new()))),
            runtime,
            next_listener: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            finish_guard: AtomicBool::new(false),
            finished,
        }
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<JsString, oneshot::Sender<Result<(), JsString>>>> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn listeners(&self) -> MutexGuard<'_, EventDispatchState<Event>> {
        self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn close_listeners(&self) -> MutexGuard<'_, DisconnectState> {
        self.close_listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn emit_event(&self, event: ResidentConsoleEvent<Event>) {
        let mut events = self.listeners();
        if events.listeners.is_empty() {
            events.unheard_events.push(event);
            return;
        }
        for (_, listener) in &events.listeners {
            listener(&event);
        }
    }

    fn finish(&self, error: Option<&JsString>) {
        if self.finish_guard.swap(true, Ordering::SeqCst) {
            return;
        }
        self.closed.store(true, Ordering::SeqCst);
        let failure = error.cloned().unwrap_or_else(|| "Resident console disconnected".into());
        for (_, sender) in self.pending().drain() {
            let _ = sender.send(Err(failure.clone()));
        }
        let listeners = {
            let mut state = self.close_listeners();
            match std::mem::replace(&mut *state, DisconnectState::Closed(error.cloned())) {
                DisconnectState::Open(listeners) => listeners,
                DisconnectState::Closed(_) => return,
            }
        };
        for (_, listener) in listeners {
            listener(error.cloned());
        }
        let _ = self.finished.send(true);
    }
}

async fn read_attach_line(reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> Result<String, JsString> {
    let mut line = String::new();
    if reader.read_line(&mut line).await.map_err(|error| error.to_string())? == 0 {
        return Err("Resident console disconnected before attach".into());
    }
    Ok(line)
}

fn parse_attach_response<Entry>(
    line: &str,
    service: ResidentConsoleService,
) -> Result<ResidentConsoleSnapshot<Entry>, JsString>
where
    Entry: DeserializeOwned,
{
    let Ok(message) = js_json::parse_lossless(line) else {
        return Err("Invalid resident console attach response".into());
    };
    if message["type"].as_string().is_some_and(|kind| kind == "error") {
        return Err(message["message"]
            .as_string()
            .cloned()
            .unwrap_or_else(|| "Resident attach failed".into()));
    }
    if !is_valid_attach_message(&message, service) {
        return Err("Invalid resident console attach response".into());
    }
    let branch: Vec<Entry> = js_json::from_value(&message["branch"])
        .map_err(|_| JsString::from("Invalid resident console attach response"))?;
    let identity = message
        .get("identity")
        .map(read_resident_console_identity)
        .transpose()?;
    Ok(ResidentConsoleSnapshot {
        service,
        session_id: message["sessionId"].as_string().cloned().unwrap_or_default(),
        cwd: message["cwd"].as_string().cloned().unwrap_or_default(),
        generation: message["generation"].as_u64().unwrap_or_default(),
        identity,
        branch,
    })
}

fn is_valid_attach_message(message: &Value, service: ResidentConsoleService) -> bool {
    message["type"]
        .as_string()
        .is_some_and(|kind| kind == "attached" || kind == "probed")
        && message["version"].as_u64() == Some(u64::from(RESIDENT_CONSOLE_PROTOCOL_VERSION))
        && js_json::from_value::<ResidentConsoleService>(&message["service"]).ok() == Some(service)
        && message["sessionId"].is_string()
        && message["cwd"].is_string()
        && message["generation"].as_u64().is_some()
        && message["branch"].is_array()
}

fn read_resident_console_identity(value: &Value) -> Result<ResidentConsoleIdentity, JsString> {
    let identity: ResidentConsoleIdentity =
        js_json::from_value(value).map_err(|_| JsString::from("Invalid resident console identity"))?;
    if !identity.ready || value.get("entrypoint").is_some_and(|entry| !entry.is_string()) {
        return Err("Invalid resident console identity".into());
    }
    Ok(identity)
}

fn spawn_client_reader<Event>(reader: BufReader<tokio::net::unix::OwnedReadHalf>, state: Arc<ClientState<Event>>)
where
    Event: DeserializeOwned + Send + 'static,
{
    let runtime = state.runtime.clone();
    runtime.spawn(async move {
        let mut lines = reader.lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => handle_client_line(&state, &line),
                Ok(None) => break,
                Err(_) => {
                    state.finish(Some(&"Resident console disconnected".into()));
                    return;
                }
            }
        }
        state.finish(None);
    });
}

fn handle_client_line<Event>(state: &Arc<ClientState<Event>>, line: &str)
where
    Event: DeserializeOwned,
{
    if line.is_empty() {
        return;
    }
    let Ok(message) = js_json::parse_lossless(line) else {
        state.finish(Some(&"Invalid resident console response".into()));
        return;
    };
    if message.as_object().is_none() {
        state.finish(Some(&"Invalid resident console response".into()));
        return;
    }
    match message["type"].as_string() {
        Some(kind) if kind == "event" && message["sequence"].as_u64().is_some() && message.get("event").is_some() => {
            dispatch_client_event(state, &message);
        }
        Some(kind) if kind == "prompt_accepted" || kind == "error" => settle_pending_prompt(state, &message),
        _ => {}
    }
}

fn dispatch_client_event<Event>(state: &Arc<ClientState<Event>>, message: &Value)
where
    Event: DeserializeOwned,
{
    let Ok(event) = js_json::from_value::<Event>(&message["event"]) else {
        state.finish(Some(&"Invalid resident console response".into()));
        return;
    };
    let event = ResidentConsoleEvent {
        sequence: message["sequence"].as_u64().unwrap_or_default(),
        event,
    };
    state.emit_event(event);
}

/// Resolves the pending prompt named by a `prompt_accepted` or `error` reply.
fn settle_pending_prompt<Event>(state: &Arc<ClientState<Event>>, message: &Value) {
    let Some(id) = message["id"].as_string() else {
        return;
    };
    let Some(pending) = state.pending().remove(id) else {
        return;
    };
    if message["type"]
        .as_string()
        .is_some_and(|kind| kind == "prompt_accepted")
    {
        let _ = pending.send(Ok(()));
    } else {
        let error = message["message"]
            .as_string()
            .cloned()
            .unwrap_or_else(|| "Resident prompt rejected".into());
        let _ = pending.send(Err(error));
    }
}

async fn connect_resident_console(socket_path: &JsString) -> Result<UnixStream, JsString> {
    match UnixStream::connect(encode_node_utf8(socket_path)).await {
        Ok(stream) => Ok(stream),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            Err(js_format!("Resident console is unavailable: {}", socket_path))
        }
        Err(error) => Err(error.to_string().into()),
    }
}
