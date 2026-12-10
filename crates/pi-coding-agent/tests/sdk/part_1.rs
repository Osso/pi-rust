use super::*;

#[tokio::test]
async fn create_agent_session_uses_explicit_model_and_persists_prompt() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    faux.set_responses(vec![
        faux_assistant_message("hello", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session");
    assert!(result.model_fallback_message.is_none());
    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    let file = result.session.session_file().expect("persisted session file");
    let content = std::fs::read_to_string(encode_node_utf8(&file)).expect("session file");
    assert!(
        content.contains("\"role\":\"user\""),
        "user message persisted: {content}"
    );
    assert!(
        content.contains("\"role\":\"assistant\""),
        "assistant message persisted: {content}"
    );
}

#[tokio::test]
async fn unavailable_assistant_transcript_model_is_not_replaced_by_default() {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let faux = faux();
    let registry = faux_runtime(&faux).await;
    let settings = SettingsManager::in_memory(
        serde_json::from_value(json!({"defaultProvider":"faux","defaultModel":"faux-1"})).unwrap(),
        Default::default(),
    );
    let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
    let assistant = AssistantMessage::empty("faux", "faux", "retired", 1.0);
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(manager),
        resource_loader: Some(StaticResourceLoader::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(!result.session.has_model());
    assert_eq!(
        result.model_fallback_message,
        Some(JsString::from(
            "Could not restore model faux/retired: it is not in the model registry. Select a model."
        ))
    );
    result.session.dispose();
}

#[tokio::test]
async fn transcript_model_without_provider_auth_is_not_replaced_by_default() {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let mut auth = serde_json::Map::new();
    auth.insert("openai".to_owned(), json!({"type":"api_key","key":"fixture"}));
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(auth)).unwrap();
    let transcript_model = registry
        .find("anthropic", "claude-sonnet-4-5")
        .expect("transcript model is in the catalog");
    let settings = SettingsManager::in_memory(
        serde_json::from_value(json!({"defaultProvider":"openai","defaultModel":"gpt-4o"})).unwrap(),
        Default::default(),
    );
    let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
    let assistant = AssistantMessage::empty(
        transcript_model.api.clone(),
        transcript_model.provider.clone(),
        transcript_model.id.clone(),
        1.0,
    );
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(manager),
        resource_loader: Some(StaticResourceLoader::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(!result.session.has_model());
    assert_eq!(
        result.model_fallback_message,
        Some(JsString::from(
            "Could not restore model anthropic/claude-sonnet-4-5: its provider has no configured auth or is disabled. Select a model."
        ))
    );
    result.session.dispose();
}

#[tokio::test]
async fn prompt_and_idle_steer_with_placeholder_model_report_auth_guidance() {
    let temp = tempfile::tempdir().expect("temp dir");
    let result = create_session_without_model_credentials(temp.path()).await;
    assert_eq!(
        result.model_fallback_message.as_ref(),
        Some(pi_coding_agent::core::auth_guidance::format_no_models_available_message().unwrap()).as_ref()
    );
    assert_eq!(result.session.model().id, "unknown");
    assert_eq!(
        result.session.thinking_level(),
        pi_agent_core::harness::types::ThinkingLevel::Off
    );
    let prompt = result
        .session
        .prompt("hello", PromptOptions::default())
        .await
        .expect_err("prompt requires auth");
    let steer = result
        .session
        .steer_from("hello", Some(&[]), pi_ai::types::InputSource::Rpc)
        .await
        .expect_err("idle steer requires auth");
    let expected = pi_coding_agent::core::auth_guidance::format_no_api_key_found_message("unknown").unwrap();
    assert_eq!((prompt.message(), steer.message()), (&expected, &expected));
    result.session.dispose();
}

#[tokio::test]
async fn compact_with_placeholder_model_reports_empty_transcript() {
    let temp = tempfile::tempdir().expect("temp dir");
    let result = create_session_without_model_credentials(temp.path()).await;
    assert_eq!(result.session.model().id, "unknown");
    let error = result.session.compact(None).await.expect_err("nothing to compact");
    assert_eq!(error.message(), "Nothing to compact (session too small)");
    result.session.dispose();
}

#[tokio::test]
async fn services_and_from_services_create_a_working_session() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("service hello"),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    let services = create_agent_session_services(CreateAgentSessionServicesOptions {
        cwd: JsString::from(temp.path().display().to_string()),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        settings_manager: None,
        model_registry: Some(runtime),
        auth_storage: None,
        extension_flag_values: None,
        resource_loader_options: None,
        resource_loader: Some(StaticResourceLoader::new()),
        resource_loader_reload_options: None,
    })
    .await
    .expect("services");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = create_agent_session_from_services(CreateAgentSessionFromServicesOptions {
        no_supervisor: None,
        services,
        session_manager,
        model: Some(model),
        thinking_level: None,
        scoped_models: Vec::new(),
        tools: None,
        exclude_tools: None,
        no_tools: None,
        permission_prompt_tool: None,
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        custom_tools: Vec::new(),
        base_tools: Vec::new(),
        multi_agent_store: None,
        on_shared_channel_message_delivered: None,
        session_start_event: None,
        tool_session: false,
    })
    .await
    .expect("session");
    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    assert_eq!(result.session.messages().len(), 3);
}

#[tokio::test]
async fn excluded_tools_are_removed_from_initial_active_names() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        no_tools: Some(pi_coding_agent::core::sdk::NoTools::All),
        ..Default::default()
    })
    .await
    .expect("session");
    assert_eq!(result.session.get_active_tool_names(), vec!["end_turn".to_owned()]);
}

#[tokio::test]
async fn create_agent_session_propagates_path_resolution_errors() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");

    let cwd_error = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from("file://otherhost/project")),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime.clone()),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await;
    assert!(cwd_error.is_err(), "cwd resolve errors must propagate");

    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let agent_dir_error = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from("file://otherhost/agent")),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await;
    assert!(agent_dir_error.is_err(), "agent dir resolve errors must propagate");
}

#[tokio::test]
async fn sdk_provider_diagnostics_correlate_requests_and_preserve_caller_callbacks() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", false, false, false).await;
    let notifications = Arc::new(AtomicUsize::new(0));
    let notifications_for_callback = Arc::clone(&notifications);
    for _ in 0..2 {
        let notifications = Arc::clone(&notifications_for_callback);
        let mut options = SimpleStreamOptions::default();
        options.stream.on_diagnostic = Some(Arc::new(move |_, _| {
            notifications.fetch_add(1, Ordering::SeqCst);
            Ok(Box::pin(async { Ok(()) }))
        }));
        options.stream.request.headers = Some(
            [("Authorization".to_owned(), Some(DIAGNOSTICS_SENSITIVE.into()))]
                .into_iter()
                .collect(),
        );
        let stream = (fixture.session.agent().stream_fn())(
            fixture.model.clone(),
            Context {
                system_prompt: None,
                messages: vec![],
                tools: None,
            },
            options,
        )
        .await
        .expect("diagnostics stream");
        let message = stream.result().await.expect("provider error result");
        assert!(
            message
                .error_message
                .as_ref()
                .is_some_and(|text| encode_node_utf8(text).contains(DIAGNOSTICS_SENSITIVE))
        );
    }
    assert_eq!(notifications.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["logicalRequestNumber"], 1);
    assert_eq!(records[1]["logicalRequestNumber"], 2);
    assert_eq!(records[0]["phase"], "error");
    assert_eq!(records[0]["provider"], fixture.model.provider);
    assert_eq!(records[0]["model"], fixture.model.id);
    assert_eq!(records[0]["sessionId"], encode_node_utf8(&fixture.session_id));
    assert_eq!(records[0]["upstreamErrorCode"], "server_error");
}

#[tokio::test]
async fn sdk_provider_diagnostics_record_provider_retry_without_its_reason() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", true, false, false).await;
    let retries = Arc::new(AtomicUsize::new(0));
    let retries_for_callback = Arc::clone(&retries);
    let mut options = SimpleStreamOptions::default();
    options.stream.on_retry = Some(Arc::new(move |_, _| {
        retries_for_callback.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let stream = (fixture.session.agent().stream_fn())(
        fixture.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        options,
    )
    .await
    .expect("diagnostics stream");
    stream.result().await.expect("provider error result");
    assert_eq!(retries.load(Ordering::SeqCst), 1);
    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["phase"], "retry");
    assert_eq!(records[1]["retryLayer"], "provider");
    assert_eq!(records[1]["attempt"], 2);
    assert_eq!(records[1]["maxAttempts"], 3);
    assert_eq!(records[1]["delayMs"], 7);
    assert_eq!(records[1]["logicalRequestNumber"], 1);
}

#[tokio::test(start_paused = true)]
async fn sdk_provider_diagnostics_log_summary_retries_without_session_notices() {
    use pi_coding_agent::core::agent_session::{AgentSessionEvent, NavigateTreeOptions};

    let fixture = provider_diagnostics_fixture("openai-codex-responses", true, false, false).await;
    let session = &fixture.session;
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"keepRecentMessages": 1}
    }))
    .expect("test settings");
    session.settings_manager().apply_overrides(&settings);

    let notices = Arc::new(AtomicUsize::new(0));
    let notices_for_listener = Arc::clone(&notices);
    session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::ProviderStreamRetry(_)) {
            notices_for_listener.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let take_notice_count = || notices.swap(0, Ordering::SeqCst);
    for prompt in ["Identify the log files.", "List the errors found."] {
        session.prompt(prompt, PromptOptions::default()).await.expect("prompt");
    }
    let prompt_notices = take_notice_count();
    let first_message = session
        .session_manager()
        .get_branch(None)
        .into_iter()
        .find_map(|entry| entry.as_message().map(|message| message.id.clone()))
        .expect("first prompt entry");

    let provider_failure = JsString::from(format!(
        "An error occurred. You can retry your request. {DIAGNOSTICS_SENSITIVE}"
    ));
    let compact_error = session.compact(None).await.expect_err("compaction provider error");
    assert_eq!(
        compact_error.message(),
        &(JsString::from("Summarization failed: ") + &provider_failure)
    );
    let compaction_notices = take_notice_count();
    let branch_error = session
        .navigate_tree(
            &first_message,
            NavigateTreeOptions {
                summarize: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect_err("branch summary provider error");
    assert_eq!(branch_error.message(), &provider_failure);
    let branch_notices = take_notice_count();

    let diagnostics = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    let retry_requests: Vec<_> = diagnostics
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic record"))
        .filter(|record| record["retryLayer"] == "provider")
        .map(|record| record["logicalRequestNumber"].as_u64().expect("logical request number"))
        .collect();
    let request_count = fixture.calls.load(Ordering::SeqCst) as u64;
    assert_eq!(retry_requests, (1..=request_count).collect::<Vec<_>>());
    assert_eq!(
        [prompt_notices, compaction_notices, branch_notices],
        [2, 0, 0],
        "retry notices from ordinary prompts, manual compaction, and branch summarization"
    );
}

#[tokio::test]
async fn sdk_provider_diagnostics_record_session_retry_between_provider_errors() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", false, false, true).await;
    fixture
        .session
        .prompt(DIAGNOSTICS_SENSITIVE, PromptOptions::default())
        .await
        .expect("provider errors should remain in the session state");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
    let final_message = serde_json::to_value(fixture.session.messages())
        .expect("session messages")
        .as_array()
        .and_then(|messages| messages.last().cloned())
        .expect("final message");
    assert_eq!(final_message["stopReason"], "error");
    assert!(
        final_message["errorMessage"]
            .as_str()
            .is_some_and(|error| error.contains(DIAGNOSTICS_SENSITIVE)),
        "the final provider error stays unchanged in the session"
    );

    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    let phases: Vec<_> = records.iter().map(|record| record["phase"].clone()).collect();
    assert_eq!(phases, ["error", "retry", "error"]);
    let retry = &records[1];
    assert_eq!(retry["retryLayer"], "session");
    assert_eq!(retry["attempt"], 2);
    assert_eq!(retry["maxAttempts"], 2);
    assert_eq!(retry["delayMs"], 0);
    assert_eq!(retry["provider"], fixture.model.provider);
    assert_eq!(retry["model"], fixture.model.id);
    assert_eq!(retry["sessionId"], encode_node_utf8(&fixture.session_id));
    assert_eq!(
        records
            .iter()
            .map(|record| record["logicalRequestNumber"].clone())
            .collect::<Vec<_>>(),
        [1, 1, 2],
        "the session retry record belongs to the failed request and adds no request"
    );
}

#[tokio::test]
async fn sdk_provider_diagnostics_skip_other_apis_and_contain_write_failures() {
    let unsupported = provider_diagnostics_fixture("openai-completions", false, false, false).await;
    let stream = (unsupported.session.agent().stream_fn())(
        unsupported.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("unsupported diagnostics stream");
    stream.result().await.expect("provider error result");
    assert!(!unsupported.file.exists());
    drop(unsupported);

    let blocked = provider_diagnostics_fixture("openai-codex-responses", false, true, false).await;
    let stream = (blocked.session.agent().stream_fn())(
        blocked.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("blocked diagnostics stream");
    let message = stream.result().await.expect("provider error result");
    assert!(
        message
            .error_message
            .as_ref()
            .is_some_and(|text| encode_node_utf8(text).contains(DIAGNOSTICS_SENSITIVE))
    );
    assert!(!blocked.file.exists());
}
