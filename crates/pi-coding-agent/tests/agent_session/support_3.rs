use super::*;

pub(super) fn completed_text_message(text: &str) -> pi_ai::types::AssistantMessage {
    faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text(text),
            pi_ai::providers::faux::faux_tool_call(
                "end_turn",
                pi_js_compat::js_json::JsObject::from_iter([("reason".into(), JsValue::String(text.into()))]),
                Some(format!("end-{text}")),
            ),
        ],
        FauxAssistantMessageOptions::default(),
    )
}

/// A recovered reply: visible text, then end_turn (frozen end_turn rejects a main turn with no public text).
pub(super) fn completed_timeout_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    completed_text_response(text)
}

// ---------------------------------------------------------------------------
// Activity publication errors surface through the agent event listener
// ---------------------------------------------------------------------------

pub(super) struct FakePersistence;

impl pi_coding_agent::core::multi_agent_store::SessionPersistence for FakePersistence {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some("/tmp/pi-session-final/control.db".into())
    }

    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some("/tmp/pi-session-final/session.jsonl".into())
    }
}

pub(super) struct FailingApprovalUi;

impl ExtensionUiContext for FailingApprovalUi {
    fn select<'a>(
        &'a self,
        _title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        Box::pin(async {
            Err(pi_ai::request::CallbackError::from_rejection(
                JsValue::String(JsString::from("dialog failed")).into(),
            ))
        })
    }
}

pub(super) fn tool_result_text(fixture: &Fixture) -> (bool, JsString) {
    let result = fixture
        .session
        .messages()
        .into_iter()
        .find_map(|message| message.as_tool_result().cloned())
        .expect("tool result");
    let text = result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    (result.is_error, JsString::join(text, ""))
}

pub(super) struct RecordingDetachHandle {
    pub(super) detached: Arc<AtomicBool>,
    pub(super) accepts: bool,
}

impl ToolDetachHandle for RecordingDetachHandle {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        self.detached.store(true, Ordering::SeqCst);
        Ok(self.accepts)
    }
}

pub(super) async fn fixture_with_test_command() -> (Fixture, Arc<std::sync::Mutex<Vec<JsString>>>) {
    let runtime = extension_support::runtime();
    let received_args = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_args = Arc::clone(&received_args);
    let extension = extension_support::extension(&runtime, "/tmp", "/tmp/testcmd.ts", move |api| {
        api.register_command(
            "testcmd",
            Some("Test command".into()),
            None,
            Arc::new(move |args, _ctx| {
                let captured_args = Arc::clone(&captured_args);
                Box::pin(async move {
                    captured_args.lock().unwrap().push(args);
                    Ok(())
                })
            }),
        )
        .expect("register testcmd");
        api.on_turn_start(
            |_event: pi_coding_agent::core::extensions::TurnStartEvent,
             _ctx: pi_coding_agent::core::extensions::ExtensionContext| {
                Box::pin(async { Ok(None) })
                    as pi_coding_agent::core::extensions::BoxFuture<
                        'static,
                        Result<Option<()>, pi_coding_agent::core::extensions::HandlerError>,
                    >
            },
        )
        .expect("register turn_start");
    })
    .await;
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;
    (fixture, received_args)
}

pub(super) const QUEUED_EXTENSION_COMMAND_ERROR: &str =
    "Extension command \"/testcmd\" cannot be queued. Use prompt() or execute the command when not streaming.";

pub(super) const CODEX_IDLE_DUE_MS: u64 = 38_880_000;
pub(super) const CLAUDE_IDLE_DUE_MS: u64 = 3_240_000;
pub(super) const DEFAULT_IDLE_DUE_MS: u64 = 270_000;

pub(super) fn ensure_idle_compaction_fixture_settings(mut settings: serde_json::Value) -> serde_json::Value {
    let compaction = settings
        .as_object_mut()
        .expect("idle fixture settings object")
        .entry("compaction")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("idle fixture compaction settings object");
    compaction.entry("keepRecentMessages").or_insert(json!(3));
    settings
}

pub(super) async fn idle_fixture(api: &str, settings: serde_json::Value) -> Fixture {
    let settings = ensure_idle_compaction_fixture_settings(settings);
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            faux_api: Some(api.to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await
}

pub(super) async fn idle_pool_fixture_for(api: &str, provider: &str, model_id: &str, pool_name: &str) -> Fixture {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let mut definition = faux_model();
    definition.id = model_id.to_owned();
    definition.context_window = Some(2_000_000.0);
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(provider.to_owned()),
        api: Some(api.to_owned()),
        models: Some(vec![definition]),
        ..Default::default()
    });
    let models_path = temp_dir.path().join("models.json");
    let config = json!({"providers": {}, "pools": {(pool_name): [format!("{provider}/{model_id}")]}});
    std::fs::write(&models_path, serde_json::to_vec(&config).unwrap()).expect("write pool config");
    let runtime = model_registry_with_pool_config(&faux, JsString::from(models_path.to_string_lossy().as_ref()));
    let model = faux.get_model(None).expect("faux model");
    let cwd = JsString::from(temp_dir.path().display().to_string());
    let control_db_path = JsString::from(temp_dir.path().join("control.db").display().to_string());
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("in-memory session");
    let settings = serde_json::from_value(ensure_idle_compaction_fixture_settings(json!({}))).unwrap();
    let settings_manager = Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )));
    let session =
        pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
            no_supervisor: Some(true),
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd),
            model_registry: Some(runtime),
            model: Some(model),
            thinking_level: Some(ThinkingLevel::Off),
            resource_loader: Some(pi_coding_agent::core::resource_loader::StaticResourceLoader::new()),
            session_manager: Some(session_manager),
            settings_manager: Some(settings_manager),
            control_db_path: Some(control_db_path),
            ..Default::default()
        })
        .await
        .expect("SDK idle pool session")
        .session;
    Fixture {
        session,
        faux,
        _temp_dir: temp_dir,
    }
}

pub(super) async fn idle_pool_fixture() -> Fixture {
    idle_pool_fixture_for("faux", "faux", "faux-1", "flash").await
}

pub(super) fn idle_compaction_count(fixture: &Fixture) -> usize {
    fixture
        .session
        .session_manager()
        .get_entries()
        .iter()
        .filter(|entry| entry.entry_type() == "compaction")
        .count()
}

pub(super) async fn wait_for_idle_compaction(fixture: &Fixture) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while idle_compaction_count(fixture) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle compaction settles");
}

pub(super) async fn idle_conversation(fixture: &Fixture, large: bool) {
    fixture.faux.set_responses(vec![
        completed_timeout_response("first"),
        completed_timeout_response("second"),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    let prompt = if large { "x".repeat(410_000) } else { "small".to_owned() };
    fixture.session.prompt(prompt, Default::default()).await.unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
}

pub(super) fn end_turn_at(text: &str, timestamp: f64) -> pi_ai::providers::faux::FauxResponseStep {
    let pi_ai::providers::faux::FauxResponseStep::Message(mut message) = completed_timeout_response(text) else {
        unreachable!()
    };
    message.timestamp = timestamp;
    pi_ai::providers::faux::FauxResponseStep::Message(message)
}

pub(super) async fn fixture_with_timeout_extension(
    factory: pi_coding_agent::core::extensions::ExtensionFactory,
) -> Fixture {
    fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"enabled":false}}),
    )
    .await
}

pub(super) async fn fixture_with_timeout_extension_settings(
    factory: pi_coding_agent::core::extensions::ExtensionFactory,
    settings: serde_json::Value,
) -> Fixture {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
    let runtime = create_extension_runtime();
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension =
        load_extension_from_factory(factory, &"/tmp".into(), bus, runtime.clone(), &"/tmp/timeout.ts".into())
            .await
            .unwrap();
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1000.0),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await
}

pub(super) fn timeout_correction_extension(
    cell: Arc<std::sync::Mutex<Option<AgentSession>>>,
    idle_capture: Arc<std::sync::Mutex<Vec<bool>>>,
    settled_received_capture: Arc<tokio::sync::Notify>,
    settled_release_capture: Arc<tokio::sync::Notify>,
    settled_completed_capture: Arc<tokio::sync::Notify>,
    extension_order_capture: Arc<std::sync::Mutex<Vec<&'static str>>>,
) -> pi_coding_agent::core::extensions::ExtensionFactory {
    use pi_coding_agent::core::extensions::HandlerError;
    use pi_coding_agent::core::extensions::types::{AgentEndEvent, AgentSettledEvent, ExtensionContext};

    Arc::new(move |api| {
        let cell = cell.clone();
        let idle_capture = Arc::clone(&idle_capture);
        let settled_received_capture = Arc::clone(&settled_received_capture);
        let settled_release_capture = Arc::clone(&settled_release_capture);
        let settled_completed_capture = Arc::clone(&settled_completed_capture);
        let extension_order_capture = Arc::clone(&extension_order_capture);
        api.on_agent_end(move |event: AgentEndEvent, _ctx: ExtensionContext| {
            let session = cell.lock().unwrap().clone().expect("session initialized");
            Box::pin(async move {
                if event.messages.iter().any(|message| {
                    message
                        .as_assistant()
                        .is_some_and(|message| message.stop_reason == pi_ai::StopReason::Aborted)
                }) {
                    session
                        .follow_up("Queued correction", Some(&[]))
                        .await
                        .map_err(|error| HandlerError::new(error.message().clone()))?;
                }
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_agent_settled(move |_event: AgentSettledEvent, ctx: ExtensionContext| {
            let idle_capture = Arc::clone(&idle_capture);
            let settled_received_capture = Arc::clone(&settled_received_capture);
            let settled_release_capture = Arc::clone(&settled_release_capture);
            let settled_completed_capture = Arc::clone(&settled_completed_capture);
            let extension_order_capture = Arc::clone(&extension_order_capture);
            Box::pin(async move {
                extension_order_capture.lock().unwrap().push("extension_start");
                idle_capture.lock().unwrap().push(ctx.is_idle()?);
                settled_received_capture.notify_one();
                settled_release_capture.notified().await;
                extension_order_capture.lock().unwrap().push("extension_complete");
                settled_completed_capture.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    })
}

pub(super) fn assert_timeout_correction_events(
    fixture: &Fixture,
    session_events: &std::sync::Mutex<Vec<serde_json::Value>>,
) {
    let users = fixture
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::User(message) => Some(message.content),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 2, "original plus one correction");
    assert_eq!(
        serde_json::to_value(&users).unwrap(),
        json!([
            [{"type":"text","text":"Work"}],
            [{"type":"text","text":"Queued correction"}],
        ])
    );
    assert!(fixture.session.get_follow_up_messages().is_empty());
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    let session_events = session_events.lock().unwrap().clone();
    let settled_events = session_events
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": false})]);
    let event_types = session_events
        .iter()
        .filter_map(|event| event.get("type").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    let last_agent_end = event_types
        .iter()
        .rposition(|event_type| *event_type == "agent_end")
        .expect("agent_end event");
    let last_bash_commit = event_types
        .iter()
        .rposition(|event_type| *event_type == "bash_messages_committed")
        .expect("pending bash messages commit");
    assert_eq!(event_types.last(), Some(&"agent_settled"));
    assert!(last_agent_end < event_types.len() - 1);
    assert!(last_bash_commit < event_types.len() - 1);
}

pub(super) const RESTRICTION_ORIGINAL: &str =
    "In my own repository, list source filenames and explain the code; do not read credentials.";
pub(super) const RESTRICTION_FAILURE: &str =
    "Codex error: This content was flagged for possible cybersecurity risk. OpenAI request ID: req_500";
pub(super) const RESTRICTION_TASK: &str =
    "List source filenames only, without opening credentials or running commands.";

pub(super) fn restriction_proposal() -> serde_json::Value {
    json!({"kind":"rescope","task":RESTRICTION_TASK,"basisQuote":"list source filenames",
        "reason":"A metadata-only subset of the authorized repository inspection."})
}

pub(super) fn restriction_response() -> pi_ai::AssistantMessage {
    faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some(RESTRICTION_FAILURE.into()),
            timestamp: Some(0.0),
            ..Default::default()
        },
    )
}

pub(super) fn restriction_advisory_reply() -> pi_coding_agent::core::session_control_db::SupervisorResponse {
    pi_js_compat::js_json::from_value(
        &pi_js_compat::js_json!({"kind":"advisory","answer":restriction_proposal().to_string()}),
    )
    .unwrap()
}

pub(super) fn restriction_allowed_validation() -> pi_ai::AssistantMessage {
    faux_assistant_message(json!({"allowed":true,"task":RESTRICTION_TASK,"reason":"Repository metadata only.","basisQuote":"list source filenames"}).to_string(),Default::default())
}

pub(super) async fn fixture_with_restriction_requester(
    requester: SupervisorDecisionRequester,
    timeout: Option<f64>,
) -> Fixture {
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(json!({"retry":{"enabled":true,"maxRetries":3,"baseDelayMs":1}})).unwrap(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            faux_api: Some("openai-codex-responses".to_owned()),
            supervisor_decision_requester: Some(requester),
            thinking_phase_timeout_ms: timeout,
            ..Default::default()
        },
    )
    .await;
    fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap();
    fixture
}

pub(super) async fn persisted_restriction_fixture(
    started: Arc<tokio::sync::Notify>,
    released: Arc<tokio::sync::Notify>,
) -> Fixture {
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(json!({"retry":{"enabled":true,"maxRetries":3,"baseDelayMs":1}})).unwrap(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            persist_session: true,
            faux_api: Some("openai-codex-responses".to_owned()),
            supervisor_decision_requester: Some(Arc::new(move |_| {
                let started = started.clone();
                let released = released.clone();
                Box::pin(async move {
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_advisory_reply())
                })
            })),
            ..Default::default()
        },
    )
    .await;
    fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap();
    fixture
}
