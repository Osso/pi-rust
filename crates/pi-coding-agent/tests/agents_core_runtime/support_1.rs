use super::*;

pub(super) struct TestPersistence {
    pub(super) control_db_path: String,
    pub(super) session_path: JsString,
}

impl SessionPersistence for TestPersistence {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.control_db_path.as_str().into())
    }

    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.session_path.clone())
    }
}

pub(super) struct TestDir {
    pub(super) _dir: tempfile::TempDir,
    pub(super) control_db_path: String,
    pub(super) session_path: JsString,
    pub(super) session_id: JsString,
    pub(super) cwd: String,
}

pub(super) fn test_dir() -> TestDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").display().to_string();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let session_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let session_manager = SessionManager::create(
        &JsString::from(&cwd),
        Some(&JsString::from(session_dir.display().to_string())),
        None,
    )
    .expect("session manager");
    let session_path = session_manager.get_session_file().expect("session file").to_owned();
    let session_id = session_manager.get_session_id().to_owned();
    TestDir {
        _dir: dir,
        control_db_path,
        session_path,
        session_id,
        cwd,
    }
}

pub(super) fn store_with_persistence(test: &TestDir) -> Arc<MultiAgentStore> {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        // Frozen multi-agent-store.ts:939-945 persists before enqueue; DB expiry uses Date.now().
        now: Some(Arc::new(|| {
            Ok(pi_coding_agent::utils::iso_time::now_iso_string().into())
        })),
    }));
    store.set_persistence_session_manager(Some(&TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    }));
    store
}

#[derive(Default)]
pub(super) struct RecordingNotifier {
    pub(super) notifications: Mutex<Vec<JsString>>,
}

impl DesktopNotifier for RecordingNotifier {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, pi_js_compat::callback_error::CallbackError> {
        self.notifications.lock().expect("notifications").push(JsString::join(
            [notification.title.clone(), notification.body.clone()],
            "|",
        ));
        Ok(None)
    }
}

#[derive(Default)]
pub(super) struct RecordingUi {
    pub(super) notifications: Mutex<Vec<(JsString, Option<NotifyType>)>>,
    pub(super) editor_text: Mutex<JsString>,
}

impl ExtensionUiContext for RecordingUi {
    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.notifications
            .lock()
            .expect("notifications")
            .push((message.to_owned(), notify_type));
        Ok(())
    }

    fn set_editor_text(&self, text: &JsString) -> Result<(), pi_ai::request::CallbackError> {
        *self.editor_text.lock().expect("editor text") = text.to_owned();
        Ok(())
    }
}

pub(super) fn actions() -> ExtensionActions {
    ExtensionActions {
        send_message: Arc::new(|_, _| Ok(())),
        send_user_message: Arc::new(|_, _| Ok(())),
        append_entry: Arc::new(|_, _| Ok(())),
        request_resume_continuation: Arc::new(|| Ok(())),
        set_session_name: Arc::new(|_, _| {
            Ok(pi_coding_agent::core::session_control_db::SessionNameWriteResult {
                name: None,
                has_stored_value: false,
                written: false,
                revision: None,
            })
        }),
        get_session_name: Arc::new(|| Ok(None)),
        set_label: Arc::new(|_, _| Ok(())),
        get_active_tools: Arc::new(|| Ok(Vec::new())),
        get_all_tools: Arc::new(|| Ok(Vec::new())),
        set_active_tools: Arc::new(|_| Ok(())),
        call_tool: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        call_command: Arc::new(|_, _| Box::pin(async { Ok(None) })),
        refresh_tools: Arc::new(|| Ok(())),
        get_commands: Arc::new(|| Ok(Vec::new())),
        set_model: Arc::new(|_| Box::pin(async { Ok(false) })),
        get_thinking_level: Arc::new(|| Ok(pi_agent_core::harness::ThinkingLevel::Off)),
        set_thinking_level: Arc::new(|_| Ok(())),
    }
}

pub(super) fn context_actions(
    control_db_path: String,
    agent_id: Option<String>,
    requires_agent_id: bool,
    store: Option<Arc<MultiAgentStore>>,
) -> ExtensionContextActions {
    let mut actions = ExtensionContextActions {
        get_model: Arc::new(|| None),
        get_thinking_level: None,
        set_thinking_level: None,
        get_scoped_models: None,
        get_footer_data: None,
        is_idle: Arc::new(|| true),
        has_active_retry: Arc::new(|| false),
        is_project_trusted: Arc::new(|| true),
        get_signal: Arc::new(|| None),
        abort: Arc::new(|| {}),
        has_pending_messages: Arc::new(|| false),
        shutdown: Arc::new(|| {}),
        restart: Arc::new(|_| Box::pin(async { Ok(()) })),
        get_control_db_path: Some(Arc::new(move || Some(control_db_path.clone().into()))),
        get_context_usage: Arc::new(|| None),
        get_multi_agent_agent_id: None,
        get_multi_agent_parent_session_id: None,
        register_supervisor_review_cancellation: None,
        get_no_supervisor: None,
        get_multi_agent_requires_agent_id: None,
        get_multi_agent_store: None,
        get_tool_detach_registry: None,
        compact: Arc::new(|_| {}),
        get_system_prompt: Arc::new(JsString::default),
        get_system_prompt_options: None,
    };
    if let Some(store) = store {
        actions.get_multi_agent_store = Some(Arc::new(move || Some(Arc::clone(&store))));
    }
    if let Some(agent_id) = agent_id {
        actions.get_multi_agent_agent_id = Some(Arc::new(move || Some(agent_id.clone().into())));
    }
    if requires_agent_id {
        actions.get_multi_agent_requires_agent_id = Some(Arc::new(|| true));
    }
    actions
}

pub(super) async fn test_context(
    test: &TestDir,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    test_context_with(test, session_manager, ui, agent_id, requires_agent_id).await
}

pub(super) async fn test_context_with(
    test: &TestDir,
    session_manager: SharedSessionManager,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    test_context_with_extensions(test, session_manager, ui, agent_id, requires_agent_id, Vec::new(), None).await
}

pub(super) async fn test_context_with_extensions(
    test: &TestDir,
    session_manager: SharedSessionManager,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
    extensions: Vec<pi_coding_agent::core::extensions::Extension>,
    store: Option<Arc<MultiAgentStore>>,
) -> (ExtensionRunner, ExtensionContext) {
    let runtime = create_extension_runtime();
    let storage = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new());
    let model_registry = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(storage).unwrap();
    let registry = Arc::new(model_registry);
    let mut runner = ExtensionRunner::new(extensions, runtime, &test.cwd, session_manager, registry, None);
    runner
        .bind_core(
            actions(),
            context_actions(test.control_db_path.clone(), agent_id, requires_agent_id, store),
            None,
        )
        .unwrap();
    if let Some(ui) = ui {
        runner.set_ui_context(Some(ui), ExtensionMode::Rpc);
    }
    let ctx = runner.create_context();
    (runner, ctx)
}

pub(super) async fn test_context_with_store(
    test: &TestDir,
    store: Option<Arc<MultiAgentStore>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    test_context_with_extensions(
        test,
        session_manager,
        None,
        agent_id,
        requires_agent_id,
        Vec::new(),
        store,
    )
    .await
}

pub(super) fn seed_child(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
) -> AgentSnapshot {
    seed_child_named(store, test, id, transcript_session, "Child")
}

pub(super) fn seed_child_named(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    display_name: &str,
) -> AgentSnapshot {
    seed_child_named_under_parent(store, test, id, transcript_session, display_name, "main".into(), false)
}

pub(super) fn seed_consultation(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    parent_id: JsString,
) -> AgentSnapshot {
    seed_child_named_under_parent(store, test, id, transcript_session, "Consultation", parent_id, true)
}

pub(super) fn seed_child_named_under_parent(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    display_name: &str,
    parent_id: JsString,
    explore_consultation: bool,
) -> AgentSnapshot {
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let mut prepared = coordinator
        .prepare_child(
            &pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput {
                spawn: pi_coding_agent::core::multi_agent_store::SpawnAgent {
                    parent_id: Some(parent_id),
                    display_name: display_name.to_owned().into(),
                    agent_type: "explore".into(),
                    origin: None,
                    cwd: test.cwd.clone().into(),
                    permission: pi_coding_agent::core::multi_agent_store::AgentPermission {
                        policy: "on-request".into(),
                        inherited_from: None,
                        narrowed: true,
                    },
                    network_access: None,
                    worktree: None,
                    model: None,
                    account: None,
                    slot: None,
                    transcript: Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                        session_id: transcript_session.to_owned().into(),
                        path: Some(format!("/tmp/{transcript_session}.jsonl").into()),
                        host: None,
                    }),
                    event_stream: None,
                    worker: None,
                },
                agent_id: Some(id.to_owned().into()),
                detached: None,
                result: None,
            },
        )
        .unwrap();
    if explore_consultation {
        pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut prepared);
    }
    let created = coordinator
        .commit_running_child(
            &prepared,
            &test.session_id,
            pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .expect("commit child");
    let agent = match created {
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
            agent,
            ..
        } => *agent,
        other => panic!("unexpected child creation: {other:?}"),
    };
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    agent
}

pub(super) fn seed_explore_consultation_under_parent(
    store: &Arc<MultiAgentStore>,
    parent_id: &JsString,
    id: &str,
    owner_session_id: &JsString,
    cwd: &str,
) -> AgentSnapshot {
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let mut prepared = coordinator
        .prepare_child(
            &pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput {
                spawn: pi_coding_agent::core::multi_agent_store::SpawnAgent {
                    parent_id: Some(parent_id.clone()),
                    display_name: "Consultation".into(),
                    agent_type: "explore".into(),
                    origin: None,
                    cwd: cwd.into(),
                    permission: pi_coding_agent::core::multi_agent_store::AgentPermission {
                        policy: "on-request".into(),
                        inherited_from: None,
                        narrowed: true,
                    },
                    network_access: None,
                    worktree: None,
                    model: None,
                    account: None,
                    slot: None,
                    transcript: None,
                    event_stream: None,
                    worker: None,
                },
                agent_id: Some(id.into()),
                detached: None,
                result: None,
            },
        )
        .expect("prepare consultation");
    pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut prepared);
    let created = coordinator
        .commit_running_child(
            &prepared,
            owner_session_id,
            pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .expect("commit consultation");
    let agent = match created {
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
            agent,
            ..
        } => *agent,
        other => panic!("unexpected consultation creation: {other:?}"),
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("publish consultation");
    agent
}

pub(super) fn seed_parked_child(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
) -> AgentSnapshot {
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: test.session_id.clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        Default::default(),
    )
    .unwrap();
    let mut child = seed_child_named(store, test, id, transcript_session, "Idle child");
    child.lifecycle = AgentLifecycle::WaitingForInput;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    child
}

pub(super) struct FakeSession {
    pub(super) messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
    pub(super) transcript: Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata>,
    pub(super) summary: String,
    pub(super) abort_calls: Arc<Mutex<usize>>,
    pub(super) on_prompt: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) prompt_gate: Option<Arc<tokio::sync::Notify>>,
    pub(super) drain_calls: Option<Arc<std::sync::atomic::AtomicUsize>>,
    pub(super) response_error: Option<JsString>,
}

impl FakeSession {
    pub(super) fn new(summary: &str, transcript_session: Option<&str>) -> Self {
        Self {
            messages: Arc::new(Mutex::new(Vec::new())),
            transcript: transcript_session.map(|session_id| {
                pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                    session_id: session_id.to_owned().into(),
                    path: Some(format!("/tmp/{session_id}.jsonl").into()),
                    host: None,
                }
            }),
            summary: summary.to_owned(),
            abort_calls: Arc::new(Mutex::new(0)),
            on_prompt: None,
            prompt_gate: None,
            drain_calls: None,
            response_error: None,
        }
    }
}

impl ChildAgentSession for FakeSession {
    fn abort(&self) {
        *self.abort_calls.lock().expect("abort") += 1;
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), JsString>>> {
        let calls = self.drain_calls.clone()?;
        Some(Box::pin(async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }))
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.messages.lock().expect("messages").clone()
    }

    fn prompt(&self, text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        if let Some(on_prompt) = &self.on_prompt {
            on_prompt();
        }
        let summary = self.summary.clone();
        let prompt_gate = self.prompt_gate.clone();
        let user: AgentMessage = pi_js_compat::js_json::from_value(&json!({
            "role": "user",
            "content": text,
            "timestamp": 0
        }))
        .expect("user message");
        let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 1.0);
        assistant
            .content
            .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                summary,
            )));
        if let Some(error) = &self.response_error {
            assistant.stop_reason = pi_ai::types::StopReason::Error;
            assistant.error_message = Some(error.clone());
        }
        let session_messages = Arc::clone(&self.messages);
        Box::pin(async move {
            if let Some(prompt_gate) = prompt_gate {
                prompt_gate.notified().await;
            }
            session_messages.lock().expect("messages").push(Arc::new(user));
            session_messages
                .lock()
                .expect("messages")
                .push(Arc::new(AgentMessage::Assistant(Box::new(assistant))));
            Ok(())
        })
    }

    fn transcript(&self) -> Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata> {
        self.transcript.clone()
    }
}

pub(super) fn fake_factory(summary: &'static str, transcript: bool) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new(move |_input: ChildAgentDispatchInput| {
        Box::pin(async move {
            Ok(
                Arc::new(FakeSession::new(summary, transcript.then_some("child-session")))
                    as Arc<dyn ChildAgentSession>,
            )
        })
    })
}
