use super::*;

pub(super) const REVIEW_PROVIDER: &str = "supervisor-review-test";
pub(super) const REVIEW_MODEL: &str = "policy";
pub(super) const REVIEW_INSTRUCTIONS: &str = "The saved evidence still lacks a passing build.";
pub(super) const DUE_TASK_JSON: &str = r#"[{"id":"lt-7ccc","title":"Review pool order","description":"Move open-grove after paid members.","due_at":"2026-11-15T02:00:00Z"}]"#;

pub(super) type SelectCallLog = Arc<Mutex<Vec<(JsString, Vec<JsString>)>>>;

pub(super) struct TestUi {
    pub(super) notifications: Arc<Mutex<Vec<JsString>>>,
    pub(super) question_panels: Arc<AtomicUsize>,
    pub(super) question_panel_response: Arc<Mutex<Option<JsValue>>>,
    pub(super) select_result: Arc<Mutex<Option<JsString>>>,
    pub(super) input_result: Arc<Mutex<Option<JsString>>>,
    pub(super) select_calls: SelectCallLog,
    pub(super) input_calls: Arc<Mutex<Vec<JsString>>>,
}

impl ExtensionUiContext for TestUi {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, pi_js_compat::callback_error::CallbackError>> {
        self.select_calls
            .lock()
            .unwrap()
            .push((title.clone(), options.to_vec()));
        let selected = self.select_result.lock().unwrap().take();
        Box::pin(async move { Ok(selected) })
    }

    fn input<'a>(
        &'a self,
        title: &JsString,
        _placeholder: Option<&JsString>,
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, pi_js_compat::callback_error::CallbackError>> {
        self.input_calls.lock().unwrap().push(title.clone());
        let input = self.input_result.lock().unwrap().take();
        Box::pin(async move { Ok(input) })
    }

    fn custom<'a>(
        &'a self,
        _factory: ExtensionUiCustomFactory,
        _options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        self.question_panels.fetch_add(1, Ordering::SeqCst);
        let response = self.question_panel_response.lock().unwrap().clone().unwrap_or_else(|| {
            JsValue::object([
                ("answers", JsValue::Object(JsObject::new())),
                ("cancelled", JsValue::Bool(true)),
            ])
        });
        Box::pin(async move { Ok(Some(response)) })
    }

    fn notify(
        &self,
        message: &JsString,
        _notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.notifications.lock().unwrap().push(message.clone());
        Ok(())
    }
}

pub(super) struct Harness {
    pub(super) _directory: TempDir,
    pub(super) runner: Arc<ExtensionRunner>,
    pub(super) session: SharedSessionManager,
    pub(super) control_db_path: JsString,
    pub(super) messages: Arc<Mutex<Vec<CustomMessagePayload>>>,
    pub(super) message_receiver: mpsc::UnboundedReceiver<CustomMessagePayload>,
    pub(super) notifications: Arc<Mutex<Vec<JsString>>>,
    pub(super) question_panels: Arc<AtomicUsize>,
    pub(super) question_panel_response: Arc<Mutex<Option<JsValue>>>,
    pub(super) select_result: Arc<Mutex<Option<JsString>>>,
    pub(super) input_result: Arc<Mutex<Option<JsString>>>,
    pub(super) select_calls: SelectCallLog,
    pub(super) input_calls: Arc<Mutex<Vec<JsString>>>,
    pub(super) abort_count: Arc<AtomicUsize>,
    pub(super) idle: Arc<AtomicBool>,
    pub(super) persist_reminders: Arc<AtomicBool>,
}

impl Harness {
    pub(super) async fn start(&self) {
        let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        });
        self.runner.emit(&mut event).await;
    }

    pub(super) async fn settle(&self) {
        let mut event = ExtensionEvent::AgentSettled(AgentSettledEvent {});
        self.runner.emit(&mut event).await;
    }

    pub(super) async fn shutdown(&self) {
        self.shutdown_with_reason(SessionShutdownReason::Quit).await;
    }

    pub(super) async fn shutdown_with_reason(&self, reason: SessionShutdownReason) {
        emit_session_shutdown_event(
            self.runner.as_ref(),
            SessionShutdownEvent {
                reason,
                target_session_file: None,
                close_transcript: None,
            },
        )
        .await;
    }

    pub(super) async fn receive_message(&mut self, custom_type: &str) -> CustomMessagePayload {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let message = self.message_receiver.recv().await.expect("message sender remains open");
                if message.custom_type == custom_type {
                    return message;
                }
            }
        })
        .await
        .expect("extension message arrives")
    }

    pub(super) fn append_response(&self, arguments: JsObject) {
        let mut assistant = AssistantMessage::empty("anthropic-messages", "fixture", "fixture", 1.0);
        assistant.content = vec![AssistantContent::ToolCall(ToolCall::new(
            "supervisor-response-call",
            "supervisor_response",
            arguments,
        ))];
        assistant.stop_reason = StopReason::ToolUse;
        self.session
            .lock()
            .unwrap()
            .append_message(AgentMessage::Assistant(Box::new(assistant)))
            .unwrap();
    }

    pub(super) fn append_text_response(&self, text: &str) {
        let mut assistant = AssistantMessage::empty("anthropic-messages", "fixture", "fixture", 1.0);
        assistant.content = vec![AssistantContent::Text(pi_ai::types::TextContent::new(text))];
        assistant.stop_reason = StopReason::Stop;
        self.session
            .lock()
            .unwrap()
            .append_message(AgentMessage::Assistant(Box::new(assistant)))
            .unwrap();
    }

    pub(super) fn post_approval_request(&self) -> i64 {
        let request_id = post_supervisor_request(
            self.control_db_path.clone(),
            &PostSupervisorRequestInput {
                sender_session_id: "asking-session".into(),
                project_id: "pi".into(),
                kind: SupervisorRequestKind::ApprovalReview,
                payload: JsObject::from([("toolName".into(), JsValue::String("read".into()))]),
                reply_to: None,
                deadline_at: future_deadline(),
            },
        )
        .unwrap();
        notify_supervisor_request(&self.control_db_path);
        request_id
    }
}

pub(super) async fn build_harness(
    supervisor: bool,
    tasks_url: Option<JsString>,
    due_task_options: DueTaskOptions,
) -> Harness {
    build_harness_with_supervisor_host(supervisor, tasks_url, due_task_options, None).await
}

pub(super) async fn build_harness_with_supervisor_host(
    supervisor: bool,
    tasks_url: Option<JsString>,
    due_task_options: DueTaskOptions,
    supervisor_host: Option<JsString>,
) -> Harness {
    let model_registry = extension_support::model_registry().await;
    build_harness_with_settings(due_task_options, model_registry, |_, session_id| {
        let supervisor_id = if supervisor {
            session_id
        } else {
            "another-session".into()
        };
        let settings = supervisor_settings(supervisor_id, tasks_url, supervisor_host);
        SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default())
    })
    .await
}

pub(super) async fn build_harness_with_settings(
    due_task_options: DueTaskOptions,
    model_registry: Arc<ModelRegistry>,
    create_settings: impl FnOnce(&str, JsString) -> SettingsManager,
) -> Harness {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let path = JsString::from(cwd.as_str());
    let manager = pi_coding_agent::core::session_manager::SessionManager::create(&path, Some(&path), None).unwrap();
    let session = Arc::new(Mutex::new(manager));
    let session_id = session.lock().unwrap().get_session_id().clone();
    let control_db_path = get_control_db_path(&cwd);
    let settings_manager = Arc::new(Mutex::new(create_settings(&cwd, session_id)));
    let runtime = create_extension_runtime();
    let extension = extension_support::extension(&runtime, &cwd, "<first-party:supervisor-session>", move |api| {
        supervisor_session_extension(api, due_task_options).unwrap();
    })
    .await;
    let naming = extension_support::extension(&runtime, &cwd, "<first-party:session-autoname>", |api| {
        pi_coding_agent::bundled_extensions::session_autoname::session_autoname_extension(api).unwrap();
    })
    .await;
    let notifications = Arc::new(Mutex::new(Vec::new()));
    let question_panels = Arc::new(AtomicUsize::new(0));
    let question_panel_response = Arc::new(Mutex::new(None));
    let select_result = Arc::new(Mutex::new(None));
    let input_result = Arc::new(Mutex::new(None));
    let select_calls = Arc::new(Mutex::new(Vec::new()));
    let input_calls = Arc::new(Mutex::new(Vec::new()));
    let messages = Arc::new(Mutex::new(Vec::new()));
    let (message_sender, message_receiver) = mpsc::unbounded_channel();
    let abort_count = Arc::new(AtomicUsize::new(0));
    let idle = Arc::new(AtomicBool::new(true));
    let persist_reminders = Arc::new(AtomicBool::new(true));
    let mut runner = ExtensionRunner::new(
        vec![extension, naming],
        runtime,
        cwd,
        Arc::clone(&session),
        model_registry,
        Some(settings_manager),
    );
    runner.set_ui_context(
        Some(Arc::new(TestUi {
            notifications: Arc::clone(&notifications),
            question_panels: Arc::clone(&question_panels),
            question_panel_response: Arc::clone(&question_panel_response),
            select_result: Arc::clone(&select_result),
            input_result: Arc::clone(&input_result),
            select_calls: Arc::clone(&select_calls),
            input_calls: Arc::clone(&input_calls),
        })),
        ExtensionMode::Tui,
    );

    let mut actions = recording_supervisor_actions(&session, &messages, &persist_reminders, message_sender);
    bind_startup_tools(&runner, &mut actions);
    let mut context_actions = extension_support::context_actions();
    let database_path = control_db_path.clone();
    context_actions.get_control_db_path = Some(Arc::new(move || Some(database_path.clone())));
    let idle_state = Arc::clone(&idle);
    context_actions.is_idle = Arc::new(move || idle_state.load(Ordering::SeqCst));
    let aborted = Arc::clone(&abort_count);
    context_actions.abort = Arc::new(move || {
        aborted.fetch_add(1, Ordering::SeqCst);
    });
    runner.bind_core(actions, context_actions, None).unwrap();

    Harness {
        _directory: directory,
        runner: Arc::new(runner),
        session,
        control_db_path,
        messages,
        message_receiver,
        notifications,
        question_panels,
        question_panel_response,
        select_result,
        input_result,
        select_calls,
        input_calls,
        abort_count,
        idle,
        persist_reminders,
    }
}

/// Start with the ordinary extension tools enabled. The Supervisor's session_start hook
/// must remove the naming tool, not rely on the default empty test inventory.
fn bind_startup_tools(runner: &ExtensionRunner, actions: &mut pi_coding_agent::core::extensions::ExtensionActions) {
    let tools: Vec<_> = runner
        .get_all_registered_tools()
        .into_iter()
        .map(|tool| pi_coding_agent::core::extensions::types::ToolInfo {
            name: tool.definition.name,
            description: tool.definition.description,
            parameters: tool.definition.parameters,
            prompt_guidelines: tool.definition.prompt_guidelines,
            source_info: tool.source_info,
        })
        .collect();
    let active = Arc::new(Mutex::new(
        tools.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>(),
    ));
    let current = Arc::clone(&active);
    actions.get_all_tools = Arc::new(move || Ok(tools.clone()));
    actions.get_active_tools = Arc::new(move || Ok(current.lock().unwrap().clone()));
    actions.set_active_tools = Arc::new(move |names| {
        *active.lock().unwrap() = names.to_vec();
        Ok(())
    });
}

pub(super) fn recording_supervisor_actions(
    session: &SharedSessionManager,
    messages: &Arc<Mutex<Vec<CustomMessagePayload>>>,
    persist_reminders: &Arc<AtomicBool>,
    message_sender: mpsc::UnboundedSender<CustomMessagePayload>,
) -> pi_coding_agent::core::extensions::ExtensionActions {
    let mut actions = extension_support::actions();
    let session_for_messages = Arc::clone(session);
    let recorded_messages = Arc::clone(messages);
    let persist_reminders_for_messages = Arc::clone(persist_reminders);
    actions.send_message = Arc::new(move |message, _options| {
        let persist_entry = message.custom_type != "reminder" || persist_reminders_for_messages.load(Ordering::SeqCst);
        if persist_entry {
            session_for_messages
                .lock()
                .unwrap()
                .append_custom_message_entry(
                    &message.custom_type,
                    message.content.clone(),
                    message.display,
                    message.details.clone(),
                )
                .map_err(|error| pi_coding_agent::core::extensions::types::HandlerError::new(error.to_string()))?;
        }
        recorded_messages.lock().unwrap().push(message.clone());
        let _ = message_sender.send(message);
        Ok(())
    });
    actions
}

pub(super) fn supervisor_settings(
    session_id: JsString,
    tasks_url: Option<JsString>,
    supervisor_host: Option<JsString>,
) -> JsObject {
    let mut supervisor = JsObject::new();
    supervisor.insert("sessionId".into(), JsValue::String(session_id));
    if let Some(tasks_url) = tasks_url {
        supervisor.insert("tasksUrl".into(), JsValue::String(tasks_url));
    }
    if let Some(supervisor_host) = supervisor_host {
        supervisor.insert("host".into(), JsValue::String(supervisor_host));
    }
    JsObject::from([("supervisor".into(), JsValue::Object(supervisor))])
}

pub(super) fn tool_call_event(name: &str) -> ToolCallEvent {
    ToolCallEvent {
        tool_name: ToolName::parse(name),
        tool_call_id: "fixture-call".to_owned(),
        bypass_permissions: false,
        input: JsObject::new(),
    }
}

pub(super) fn incoming_supervisor_request_mail(recipient_session_id: JsString) -> RuntimeMailboxMessage {
    let now = pi_js_compat::date::js_now_millis() as i64;
    let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let deadline_at = pi_coding_agent::utils::iso_time::format_iso_millis(now + 3_600_000);
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("mail-request-1".into())),
    ]);
    let body = JsValue::object([
        ("kind", JsValue::String("supervisor_advisory".into())),
        (
            "payload",
            JsValue::object([("question", JsValue::String("Is this pinned?".into()))]),
        ),
        ("projectId", JsValue::String("pi".into())),
        ("deadlineAt", JsValue::String(deadline_at.into())),
        ("replyTo", reply_to),
    ]);
    RuntimeMailboxMessage {
        id: 1,
        recipient: RuntimeMailboxAddress {
            session_id: recipient_session_id,
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: "asking-session".into(),
            agent_id: None,
        },
        sender_host: None,
        kind: RuntimeMailboxMessageKind::Message,
        body: pi_js_compat::js_json::stringify_lossless(&body).into(),
        images: Vec::new(),
        thread_id: None,
        file_refs: None,
        target_checkpoint: None,
        from_user: None,
        store_ref: RuntimeMailboxStoreRef {
            message_id: "supervisor_request:mail-request-1".into(),
            session_path: "/asking-session.jsonl".into(),
        },
        status: RuntimeMailboxMessageStatus::Claimed,
        created_at: created_at.clone().into(),
        updated_at: created_at.into(),
        claimed_at: None,
        error: None,
    }
}

pub(super) async fn wait_for_request_status(
    db: &JsString,
    request_id: i64,
    expected_status: SupervisorRequestStatus,
) -> SupervisorRequest {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(request) = read_supervisor_request(db.clone(), request_id).unwrap()
                && request.status == expected_status
            {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Supervisor request reaches its expected status")
}

pub(super) async fn wait_for_completed_request(db: &JsString, request_id: i64) -> SupervisorRequest {
    wait_for_request_status(db, request_id, SupervisorRequestStatus::Completed).await
}

pub(super) fn supervisor_replies_with_kind(messages: &[RuntimeMailboxMessage], response_kind: &str) -> Vec<JsValue> {
    messages
        .iter()
        .filter(|message| {
            message.kind == RuntimeMailboxMessageKind::Reply && message.recipient.session_id == "asking-session"
        })
        .filter_map(|message| pi_js_compat::js_json::parse_lossless(&message.body).ok())
        .filter(|body| {
            body.get("response")
                .and_then(|response| response.get("kind"))
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == response_kind)
        })
        .collect()
}

pub(super) fn future_deadline() -> String {
    pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000)
}

pub(super) fn post_path_question_request(db: &JsString, request_id: &str) -> i64 {
    let payload = pi_js_compat::js_json::parse_lossless(
        r#"{"questions":[{"question":"Which path should I use?","header":"Path","options":[{"label":"Local"},{"label":"Remote"}]}]}"#,
    )
    .unwrap()
    .as_object()
    .unwrap()
    .clone();
    post_supervisor_request(
        db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(JsValue::object([
                ("sessionId", JsValue::String("asking-session".into())),
                ("agentId", JsValue::Null),
                ("requestId", JsValue::String(request_id.into())),
            ])),
            deadline_at: future_deadline(),
        },
    )
    .unwrap()
}
