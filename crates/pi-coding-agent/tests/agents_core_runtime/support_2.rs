use super::*;

pub(super) fn spawn_runtime_input(
    store: Arc<MultiAgentStore>,
    ctx: ExtensionContext,
    runtime_handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: ChildAgentSessionFactory,
    params: Value,
) -> SpawnAgentRuntimeInput<'static> {
    SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(factory),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&runtime_handles.dispatches),
        handles: Some(Arc::clone(&runtime_handles.sessions)),
        ownerships: Arc::clone(&runtime_handles.ownerships),
        params,
        store,
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    }
}

pub(super) type ConsultationInputs = Arc<
    Mutex<
        Vec<(
            AgentSnapshot,
            pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext,
        )>,
    >,
>;

pub(super) fn delayed_consultation_factory(
    factory_started: &Arc<tokio::sync::Notify>,
    factory_release: &Arc<tokio::sync::Notify>,
    prompt_release: &Arc<tokio::sync::Notify>,
    calls: &Arc<std::sync::atomic::AtomicUsize>,
    created: &ConsultationInputs,
) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new({
        let factory_started = Arc::clone(factory_started);
        let factory_release = Arc::clone(factory_release);
        let prompt_release = Arc::clone(prompt_release);
        let calls = Arc::clone(calls);
        let created = Arc::clone(created);
        move |input| {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            created
                .lock()
                .expect("created consultation inputs")
                .push((input.agent.clone(), input.context));
            if call == 0 {
                factory_started.notify_one();
            }
            let factory_release = Arc::clone(&factory_release);
            let prompt_release = Arc::clone(&prompt_release);
            Box::pin(async move {
                if call == 0 {
                    factory_release.notified().await;
                }
                let mut session = FakeSession::new("consultation report", Some("consultation-session"));
                if call == 0 {
                    session.prompt_gate = Some(prompt_release);
                }
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        }
    })
}

pub(super) async fn assert_pending_consultation_rejections(
    store: &Arc<MultiAgentStore>,
    requester_ctx: &ExtensionContext,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: &ChildAgentSessionFactory,
    calls: &std::sync::atomic::AtomicUsize,
) {
    for (params, expected) in [
        (
            json!({"prompt": "missing type"}),
            "Child agents can only spawn explore consultations.",
        ),
        (
            json!({"agentType": "implement", "prompt": "wrong type"}),
            "Child agents can only spawn explore consultations.",
        ),
        (
            json!({"agentType": "explore", "parentId": "someone-else", "prompt": "wrong parent"}),
            "Explore consultations must belong to the requesting child.",
        ),
        (
            json!({"agentType": "explore", "prompt": "duplicate while starting"}),
            "This child already has an active explore consultation.",
        ),
    ] {
        let error = spawn_agent(spawn_runtime_input(
            Arc::clone(store),
            requester_ctx.clone(),
            handles,
            factory.clone(),
            params,
        ))
        .await
        .expect_err("invalid or duplicate consultation must fail");
        assert_eq!(error.message, expected);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    assert_eq!(store.list_agents().len(), 1);
}

pub(super) async fn assert_active_consultation_rejections(
    store: &Arc<MultiAgentStore>,
    consultation_ctx: ExtensionContext,
    requester_ctx: &ExtensionContext,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: &ChildAgentSessionFactory,
    calls: &std::sync::atomic::AtomicUsize,
) {
    let nested_error = spawn_agent(spawn_runtime_input(
        Arc::clone(store),
        consultation_ctx,
        handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "recursive"}),
    ))
    .await
    .expect_err("consultations cannot delegate");
    assert_eq!(
        nested_error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );

    let active_error = spawn_agent(spawn_runtime_input(
        Arc::clone(store),
        requester_ctx.clone(),
        handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "duplicate while running"}),
    ))
    .await
    .expect_err("an active consultation blocks a second one");
    assert_eq!(
        active_error.message,
        "This child already has an active explore consultation."
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

pub(super) fn consultation_completion_factory(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    drain_calls: &Arc<std::sync::atomic::AtomicUsize>,
) -> ChildAgentSessionFactory {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    ChildAgentSessionFactory::new({
        let store = Arc::clone(store);
        let cwd = test.cwd.clone();
        let owner_session_id = test.session_id.clone();
        let control_db_path = test.control_db_path.clone();
        let session_path = test.session_path.clone();
        let drain_calls = Arc::clone(drain_calls);
        move |input| {
            let parent_id = input.agent.id;
            let store = Arc::clone(&store);
            let cwd = cwd.clone();
            let owner_session_id = owner_session_id.clone();
            let control_db_path = control_db_path.clone();
            let session_path = session_path.clone();
            let drain_calls = Arc::clone(&drain_calls);
            Box::pin(async move {
                let mut session = FakeSession::new("requester completed", Some("requester-session"));
                session.drain_calls = Some(drain_calls);
                session.on_prompt = Some(Arc::new(move || {
                    let consultation = seed_explore_consultation_under_parent(
                        &store,
                        &parent_id,
                        "completed-consultation",
                        &owner_session_id,
                        &cwd,
                    );
                    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
                        &control_db_path,
                        &session_path,
                        &consultation.id,
                    )
                    .expect("read consultation ownership")
                    .expect("consultation ownership");
                    let coordinator =
                        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(
                            &store,
                        )
                        .expect("coordinator");
                    let completed = coordinator
                        .finalize_child(&FinalizeChildCommandInput {
                            agent: consultation,
                            ownership,
                            error: None,
                            result: Some(AgentResult {
                                summary: Some("consultation report".into()),
                                file_refs: None,
                                duration_ms: None,
                                tool_call_id: None,
                            }),
                            terminal_lifecycle: "completed".into(),
                        })
                        .expect("finalize consultation");
                    let LifecycleCommandResult::Ok { agent: completed } = completed else {
                        panic!("consultation completion failed: {completed:?}");
                    };
                    store
                        .publish_terminal_outbox_snapshot(&completed)
                        .expect("publish completed consultation");
                }));
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        }
    })
}

pub(super) type DetachedChildCapture = Arc<
    Mutex<
        Option<(
            Arc<pi_coding_agent::core::lifecycle_coordinator::LifecycleCoordinator>,
            AgentSnapshot,
            pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwnership,
        )>,
    >,
>;

pub(super) fn detached_child_parent_factory(
    factory_store: Arc<MultiAgentStore>,
    captured: DetachedChildCapture,
    identity: pi_coding_agent::core::runtime_process::ProcessIdentity,
    owner_id: JsString,
) -> ChildAgentSessionFactory {
    use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
    use pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput;
    use pi_coding_agent::core::multi_agent_store::SpawnAgent;
    use pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult;

    ChildAgentSessionFactory::new(move |input| {
        let store = Arc::clone(&factory_store);
        let captured = Arc::clone(&captured);
        let identity = identity.clone();
        let owner_id = owner_id.clone();
        Box::pin(async move {
            let mut session = FakeSession::new("parent done", Some("parent-session"));
            let started = std::sync::atomic::AtomicBool::new(false);
            session.on_prompt = Some(Arc::new(move || {
                if started.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let coordinator = create_lifecycle_coordinator(&store).unwrap();
                let spawn: SpawnAgent = pi_js_compat::js_json::from_value(&json!({
                    "parentId":input.agent.id,"displayName":"background-job","agentType":"background","cwd":"/tmp",
                    "permission":{"policy":"on-request","narrowed":true},"worker":{"adapter":"runtime","handleId":"job"}
                }))
                .unwrap();
                let prepared = coordinator
                    .prepare_child(&PrepareChildCommandInput {
                        spawn,
                        agent_id: None,
                        detached: Some(true),
                        result: Some(
                            pi_js_compat::js_json::from_value(
                                &json!({"fileRefs":[{"path":"/tmp/job","label":"Bash output"}]}),
                            )
                            .unwrap(),
                        ),
                    })
                    .unwrap();
                let result = coordinator
                    .commit_running_child(&prepared, &owner_id, &identity, None)
                    .unwrap();
                let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } = result else {
                    panic!("child commit {result:?}")
                };
                store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
                *captured.lock().unwrap() = Some((coordinator, *agent, *ownership));
            }));
            Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
        })
    })
}

pub(super) async fn assert_attached_child_rejects_main_routes(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    ctx: &ExtensionContext,
) {
    for target in ["main", "supervisor"] {
        let result = send_agent_message(
            store,
            &SendAgentMessageParams {
                file_refs: None,
                message: "wrong main address".into(),
                thread_id: None,
                to_agent_id: target.into(),
                to_session_id: Some("saved-session".into()),
                to_host: None,
            },
            Some(ctx),
            None,
        )
        .await
        .expect("route error");
        assert_eq!(
            text(&result),
            format!(
                "Could not send agent message to {target} in session saved-session: Session saved-session has child-agent listeners (child) but no main-thread listener. Set toAgentId to the intended child agent ID; \"main\" and \"supervisor\" address only a main thread."
            )
        );
        assert_eq!(result.is_error, Some(true));
        assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
        assert_eq!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().len(), 1);
    }
}

pub(super) fn assert_attach_tool_registration(extension: &pi_coding_agent::core::extensions::Extension) {
    let attach = extension
        .read()
        .tools
        .get("attach_session_agent")
        .unwrap()
        .definition
        .clone();
    assert_eq!(
        Value::from(attach.parameters),
        json!({
            "type":"object","properties":{
                "agentType":{"type":"string"}, "displayName":{"type":"string"},
                "name":{"type":"string","description":"Session name; provide exactly one of name, path, or sessionId."},
                "parentId":{"type":"string"},
                "path":{"type":"string","description":"Session transcript path; provide exactly one of name, path, or sessionId."},
                "prompt":{"type":"string"},
                "sessionId":{"type":"string","description":"Session ID or unique prefix; provide exactly one of name, path, or sessionId."}
            }
        })
    );
}

pub(super) fn assert_wait_and_background_command_registration(
    extension: &pi_coding_agent::core::extensions::Extension,
) {
    let wait = extension
        .read()
        .tools
        .get("wait_agent")
        .expect("wait tool")
        .definition
        .clone();
    assert_eq!(
        Value::from(wait.parameters),
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("bg"))
            .expect("bg")
            .description
            .clone(),
        Some(JsString::from("Run a prompt as a background agent job."))
    );
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("jobs"))
            .expect("jobs")
            .description
            .clone(),
        Some(JsString::from("List background agent jobs."))
    );
}

#[derive(Default)]
pub(super) struct RejectBackgroundCompletion {
    pub(super) notifications: Mutex<Vec<(JsString, Option<NotifyType>)>>,
}

impl ExtensionUiContext for RejectBackgroundCompletion {
    fn notify(&self, message: &JsString, kind: Option<NotifyType>) -> Result<(), CallbackError> {
        self.notifications.lock().unwrap().push((message.clone(), kind));
        if message.starts_with("Background job ") && message.contains(" started.") {
            Ok(())
        } else {
            Err(CallbackError::from_rejection(pi_js_compat::abort::AbortReason::Value(
                json!({"rejected":"background completion"}),
            )))
        }
    }
    fn set_editor_text(&self, _: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }
}

pub(super) fn finalize_test_child_without_projecting_terminal_outbox(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    terminal_lifecycle: &str,
) -> AgentSnapshot {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &test.control_db_path,
        &test.session_path,
        &agent.id,
    )
    .expect("read runtime ownership")
    .expect("runtime ownership");
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let finalized = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: agent.clone(),
            ownership,
            error: None,
            result: Some(AgentResult {
                summary: Some("external done".into()),
                file_refs: None,
                duration_ms: None,
                tool_call_id: None,
            }),
            terminal_lifecycle: terminal_lifecycle.into(),
        })
        .expect("finalize child");
    let LifecycleCommandResult::Ok { agent } = finalized else {
        panic!("expected terminal child snapshot: {finalized:?}");
    };
    *agent
}

pub(super) fn text(result: &AgentToolResult) -> JsString {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.clone(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text content"),
    }
}

pub(super) async fn wait_slice_fixture(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    agent_id: Option<String>,
) -> (
    pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    ExtensionRunner,
    ExtensionContext,
) {
    let handles = create_multi_agent_runtime_handles();
    let options = MultiAgentExtensionOptions {
        store: Some(store.clone()),
        runtime_handles: Some(handles.clone()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&(test.cwd)),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<wait-slice>"),
    )
    .await
    .unwrap();
    let session = Arc::new(Mutex::new(
        SessionManager::open(&JsString::from(&test.session_path), None, None).unwrap(),
    ));
    let (runner, ctx) = test_context_with_extensions(test, session, None, agent_id, false, vec![extension], None).await;
    (handles, runner, ctx)
}

pub(super) async fn emit_event(runner: &ExtensionRunner, event: pi_js_compat::js_json::JsValue) {
    let mut event: pi_coding_agent::core::extensions::types::ExtensionEvent =
        pi_js_compat::js_json::from_value(&event).expect("extension event");
    runner.emit(&mut event).await;
}
