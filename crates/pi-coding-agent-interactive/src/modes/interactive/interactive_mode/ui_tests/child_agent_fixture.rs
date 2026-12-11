use super::*;

#[tokio::test(flavor = "current_thread")]
async fn daxnuts_easter_egg_triggers_for_opencode_kimi_models() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let mut model = mode.session().model();
            model.provider = "opencode".to_owned();
            model.id = "kimi-k2.5-preview".to_owned();
            let before = mode.chat_container.borrow().children().len();
            mode.check_daxnuts_easter_egg(&model);
            let after = mode.chat_container.borrow().children().len();
            assert_eq!(after, before + 2, "spacer plus the daxnuts component");

            let mut other = model;
            other.id = "kimi-k2".to_owned();
            mode.check_daxnuts_easter_egg(&other);
            assert_eq!(mode.chat_container.borrow().children().len(), after);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn daxnuts_animation_reveals_art_and_text_from_mode_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            terminal.borrow_mut().rows = 60;
            let _events = start(&mode).await;
            let mut model = mode.session().model();
            model.provider = "opencode".to_owned();
            model.id = "kimi-k2.5-preview".to_owned();
            mode.check_daxnuts_easter_egg(&model);
            mode.ui.flush_pending().unwrap();
            assert!(!terminal.borrow().output().contains("Free Kimi K2.5 via OpenCode Zen"));
            terminal.borrow_mut().writes.clear();

            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(80)).await;
                mode.poll_timers();
                mode.ui.flush_pending().unwrap();
            }

            let output = terminal.borrow().output();
            assert!(output.contains("▄"), "image rows must be revealed: {output:?}");
            assert!(output.contains("Free Kimi K2.5 via OpenCode Zen"), "{output:?}");
            assert!(output.contains("Try OpenCode"), "{output:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[derive(Default)]
pub(super) struct FakeLiveChildAgentSession {
    pub(super) finished: std::sync::Mutex<Vec<AgentSessionEvent>>,
    pub(super) listeners:
        std::sync::Mutex<std::collections::HashMap<u64, crate::core::agent_session::AgentSessionEventListener>>,
    pub(super) next_listener_id: std::sync::atomic::AtomicU64,
}

impl FakeLiveChildAgentSession {
    pub(super) fn emit(&self, event: AgentSessionEvent) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().values().cloned().collect();
        for listener in listeners {
            listener(&event);
        }
    }

    pub(super) fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

impl ChildAgentSession for FakeLiveChildAgentSession {
    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        Vec::new()
    }

    fn prompt(
        &self,
        _text: JsString,
        _expand_prompt_templates: bool,
    ) -> pi_ai::request::BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn transcript(&self) -> Option<crate::core::multi_agent_store::AgentTranscriptMetadata> {
        None
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.finished.lock().unwrap().clone()
    }

    fn subscribe_events(&self, listener: crate::core::agent_session::AgentSessionEventListener) -> Option<u64> {
        let subscription_id = self.next_listener_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.listeners.lock().unwrap().insert(subscription_id, listener);
        Some(subscription_id)
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.listeners.lock().unwrap().remove(&subscription_id);
    }
}

pub(super) fn completed_child_tool_event(tool_call_id: &str, output: &str) -> AgentSessionEvent {
    AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "read".to_owned(),
        result: pi_agent_core::agent::types::AgentToolResult::text(output),
        is_error: false,
        started_at: 1.0,
        finished_at: 2.0,
    })
}

#[derive(Clone)]
pub(super) struct FakeClock(pub(super) Rc<Cell<f64>>);

impl FakeClock {
    pub(super) fn new(millis: f64) -> Self {
        Self(Rc::new(Cell::new(millis)))
    }

    pub(super) fn install(&self, mode: &Rc<InteractiveMode>) {
        let clock = self.clone();
        *mode.now_millis.borrow_mut() = Rc::new(move || clock.0.get());
    }

    pub(super) fn advance(&self, millis: f64) {
        self.0.set(self.0.get() + millis);
    }
}

pub(super) fn status_text(mode: &Rc<InteractiveMode>) -> JsString {
    let rendered = JsString::join(mode.status_container.borrow_mut().render(160), "\n");
    pi_tui::utils::strip_terminal_sequences(&rendered)
}

pub(in super::super) fn chat_text(mode: &Rc<InteractiveMode>) -> JsString {
    let rendered = JsString::join(mode.chat_container.borrow_mut().render(160), "\n");
    pi_tui::utils::strip_terminal_sequences(&rendered)
}

pub(super) fn test_store() -> Arc<MultiAgentStore> {
    Arc::new(MultiAgentStore::new(
        crate::core::multi_agent_store::MultiAgentStoreOptions {
            now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
        },
    ))
}

pub(super) fn spawn_agent(
    store: &MultiAgentStore,
    name: &str,
    slot: Option<i64>,
    transcript_path: Option<&JsString>,
    model: Option<crate::core::multi_agent_store::AgentModel>,
) -> JsString {
    let agent = AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: store.allocate_agent_id_for_lifecycle_coordinator("agent").unwrap(),
        parent_id: None,
        display_name: JsString::from(name.to_owned()),
        agent_type: JsString::from("worker"),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: JsString::from("2026-06-27T00:00:00.000Z"),
        updated_at: JsString::from("2026-06-27T00:00:00.000Z"),
        cwd: JsString::from("/repo"),
        worktree: None,
        model,
        account: None,
        permission: crate::core::multi_agent_store::AgentPermission {
            policy: JsString::from("on-request"),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        slot: slot.map(|index| crate::core::multi_agent_store::AgentSlot { index, pinned: true }),
        transcript: transcript_path.map(|path| crate::core::multi_agent_store::AgentTranscriptMetadata {
            session_id: JsString::from("child-session"),
            path: Some(path.to_owned()),
            host: None,
        }),
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: serde_json::Map::new()
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
    };
    let id = agent.id.clone();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    id
}

pub(super) async fn build_mode_with_store(
    store: Arc<MultiAgentStore>,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        false,
        TestModeSetup {
            multi_agent_store: Some(store),
            ..Default::default()
        },
    )
    .await
}

pub(super) fn write_child_session(root: &Path, cwd: &JsString, messages: &[&str]) -> (JsString, JsString) {
    let session_dir = js_path(&root.join("child-sessions"));
    let mut manager = SessionManager::create(cwd, Some(&session_dir), None).expect("child session");
    manager
        .append_model_change(&JsString::from("faux"), &JsString::from("faux-2"))
        .expect("model change");
    manager
        .append_thinking_level_change(&JsString::from("high"))
        .expect("thinking change");
    for text in messages {
        manager
            .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text((*text).into()),
                input_source: None,
                provider_native: None,
                timestamp: 0.0,
            }))
            .expect("child message");
    }
    let mut assistant = faux_assistant_message(
        "child answer",
        pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
    );
    assistant.provider = "faux".to_owned();
    assistant.model = "faux-2".to_owned();
    assistant.usage.input = 1_500.0;
    assistant.usage.output = 300.0;
    manager
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("child assistant");
    manager.persist_for_recovery().expect("persist child");
    let path = manager.get_session_file().expect("child file").clone();
    (path, session_dir)
}

#[tokio::test(flavor = "current_thread")]
async fn agent_switcher_opens_without_agents_and_reports_the_selection() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_agent_switcher();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("Main thread")).await;
            assert!(output.contains("Main thread"), "{output:?}");

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let chat = chat_text(&mode);
            assert!(chat.contains("Main thread selected"), "{chat:?}");
        })
        .await;
}

/// QA r87: the open `/agents` switcher follows lifecycle changes, like the status widget,
/// instead of showing the list from when it opened.
#[tokio::test(flavor = "current_thread")]
async fn open_agent_switcher_shows_a_child_finishing() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let child = spawn_agent(&store, "Builder", Some(1), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            mode.show_agent_switcher();
            let switcher = || {
                pi_tui::utils::strip_terminal_sequences(JsString::join(
                    mode.editor_container.borrow_mut().render(160),
                    "\n",
                ))
                .to_utf8_lossy()
            };
            let before = switcher();
            assert!(before.contains("Builder") && before.contains("running"), "{before}");

            let mut snapshot = store.get_agent(&child).expect("agent");
            snapshot.lifecycle = AgentLifecycle::Completed;
            snapshot.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
            mode.poll_multi_agent_updates();

            let after = switcher();
            assert!(!after.contains("running"), "{after}");
            assert!(after.contains("1 closed agent hidden"), "{after}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agent_slot_keybindings_select_active_agents_and_main() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let first = spawn_agent(&store, "First", Some(1), None, None);
            let second = spawn_agent(&store, "Second", Some(2), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("\x1b2");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&first));
            let chat = chat_text(&mode);
            assert!(chat.contains("Viewing live agent: First"), "{chat:?}");

            terminal.borrow_mut().send_input("\x1b3");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&second));
            let chat = chat_text(&mode);
            assert!(chat.contains("Viewing live agent: Second"), "{chat:?}");

            terminal.borrow_mut().send_input("\x1b1");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), None);
            let chat = chat_text(&mode);
            assert!(!chat.contains("Viewing live agent:"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn kitty_agent_slot_release_does_not_reselect() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start_ui(&mode).await;

            terminal.borrow_mut().send_read(b"\x1b[50;3:1u");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), Some(child));

            terminal.borrow_mut().send_read(b"\x1b[49;3:1u");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), None);

            terminal.borrow_mut().send_read(b"\x1b[50;3:3u");
            mode.ui.process_events();
            assert_eq!(
                store.get_selected_agent_id(),
                None,
                "releasing Alt+2 must leave the main transcript selected"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn unassigned_agent_slot_binding_inserts_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, temp) = build_mode_with_store(test_store()).await;
            std::fs::write(temp.path().join("keybindings.json"), r#"{"app.agent.slot2":"x"}"#).unwrap();
            mode.keybindings.clone().reload();
            assert!(mode.keybindings.matches("x", "app.agent.slot2"));
            let _events = start_ui(&mode).await;

            terminal.borrow_mut().send_input("x");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "x");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn inactive_agent_slot_reports_status_without_switching() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let done = spawn_agent(&store, "Done", Some(1), None, None);
            let mut snapshot = store.get_agent(&JsString::from(&done)).expect("agent");
            snapshot.lifecycle = AgentLifecycle::Completed;
            snapshot.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
            let active = spawn_agent(&store, "Active", Some(2), None, None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&active));
            assert!(!status_text(&mode).contains("not active"));

            assert!(mode.select_agent_slot(2).unwrap());
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&active));
            assert!(!mode.select_agent_slot(5).unwrap());
        })
        .await;
}
