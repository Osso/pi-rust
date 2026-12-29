use super::*;

#[tokio::test]
async fn pool_members_use_the_sdk_auth_headers_and_session_path() {
    use pi_ai::request::SimpleStreamOptions;

    const API: &str = "sdk-pool-fixture-api";
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let registry = create_header_pool_registry(temp.path(), API);
    let captured: Arc<Mutex<Vec<CapturedPoolRequest>>> = Arc::new(Mutex::new(Vec::new()));
    register_header_pool_capture(&registry, API, &captured);
    let pool = registry.find("pool", "flash").unwrap();
    let session_manager = SessionManager::in_memory(Some(&cwd), None).unwrap();
    let session = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: Some(pool.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;

    let mut options = SimpleStreamOptions::default();
    options.stream.session_id = Some("pool-session".into());
    options.stream.request.headers = Some([("x-caller".to_owned(), Some("caller".into()))].into());
    options.stream.request.env = Some(
        [
            ("SHARED".to_owned(), "caller".into()),
            ("CALLER".to_owned(), "caller".into()),
        ]
        .into(),
    );
    let stream = (session.agent().stream_fn())(
        pool,
        pi_ai::types::Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        options,
    )
    .await
    .unwrap();
    let result = stream.result().await.unwrap();

    assert_eq!(result.provider, "pool-second");
    let calls = captured.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "pool-first");
    assert_eq!(calls[0].1.as_ref(), Some(&JsString::from("first-key")));
    assert_eq!(calls[1].0, "pool-second");
    assert_eq!(calls[1].1.as_ref(), Some(&JsString::from("second-key")));
    for call in calls.iter() {
        assert_eq!(
            call.2.as_ref().and_then(|headers| headers.get("x-caller")),
            Some(&Some("caller".into()))
        );
        assert!(call.2.as_ref().is_some_and(|headers| headers.contains_key("x-member")));
        assert_eq!(
            call.3.as_ref().and_then(|env| env.get("SHARED")),
            Some(&JsString::from("caller"))
        );
        assert!(call.3.as_ref().is_some_and(|env| env.contains_key("MEMBER")));
        assert_eq!(
            call.3.as_ref().and_then(|env| env.get("CALLER")),
            Some(&JsString::from("caller"))
        );
        assert_eq!(call.4.as_ref(), Some(&JsString::from("pool-session")));
    }
    drop(calls);
    session.dispose();
}

#[tokio::test]
async fn sdk_pool_uses_provider_retry_delay_cap_before_member_selection() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (_temp, _pool, session) = retry_cap_pool_session("sdk-pool-prompt-retry-cap-api", &calls).await;

    session.prompt("first request", PromptOptions::default()).await.unwrap();
    let first_prompt_calls = calls.lock().unwrap().clone();
    assert_eq!(first_prompt_calls.first().map(String::as_str), Some("pool-first"));
    assert_eq!(
        first_prompt_calls
            .iter()
            .filter(|provider| provider.as_str() == "pool-first")
            .count(),
        1
    );
    assert!(first_prompt_calls.iter().any(|provider| provider == "pool-second"));

    tokio::time::sleep(std::time::Duration::from_millis(70)).await;
    session
        .prompt("request after cooldown", PromptOptions::default())
        .await
        .unwrap();
    let calls_after_cooldown = calls.lock().unwrap();
    assert!(calls_after_cooldown.len() > first_prompt_calls.len());
    assert_eq!(
        calls_after_cooldown
            .iter()
            .filter(|provider| provider.as_str() == "pool-first")
            .count(),
        1
    );
    assert!(
        calls_after_cooldown[first_prompt_calls.len()..]
            .iter()
            .all(|provider| provider == "pool-second")
    );
    drop(calls_after_cooldown);
    session.dispose();
}

/// Frozen SDK `streamFn` defaults a pool request's `maxRetryDelayMs` from settings, so callers that bypass
/// the Agent (manual compaction) also treat an over-cap member retry as exhausted.
#[tokio::test]
async fn sdk_stream_fn_applies_the_pool_retry_cap_without_caller_options() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let calls = Arc::new(Mutex::new(Vec::new()));
    let (_temp, pool, session) = retry_cap_pool_session("sdk-pool-stream-retry-cap-api", &calls).await;
    let stream_fn = session.agent().stream_fn();
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    for _ in 0..2 {
        let stream = stream_fn(pool.clone(), context.clone(), SimpleStreamOptions::default())
            .await
            .unwrap();
        stream.result().await.unwrap();
        // Past the 40 ms throttle cooldown; only the over-cap exhaustion cooldown still skips pool-first.
        tokio::time::sleep(std::time::Duration::from_millis(70)).await;
    }
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-second"]);
    session.dispose();
}

#[tokio::test]
async fn stream_function_forwards_websocket_connect_timeout_from_settings() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let captured = Arc::new(Mutex::new(None));
    let captured_options = Arc::clone(&captured);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |_context, options, _state, _model| {
            *captured_options.lock().unwrap() = options;
            Box::pin(async { Ok(faux_assistant_message("ok", FauxAssistantMessageOptions::default())) })
        },
    ))]);
    let mut settings = serde_json::Map::new();
    settings.insert("websocketConnectTimeoutMs".to_owned(), json!(1234));
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(
                settings
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Default::default(),
            ),
        ))),
        ..Default::default()
    })
    .await
    .expect("session");

    let stream = (result.session.agent().stream_fn())(
        model,
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("stream acquisition");
    stream.result().await.expect("stream result");
    assert_eq!(
        captured
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|options| options.stream.websocket_connect_timeout_ms),
        Some(1234.0)
    );
}

#[tokio::test]
async fn stream_function_fails_when_the_websocket_connect_timeout_setting_is_invalid() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let mut settings = serde_json::Map::new();
    settings.insert("websocketConnectTimeoutMs".to_owned(), json!("bad"));
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(
                settings
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Default::default(),
            ),
        ))),
        ..Default::default()
    })
    .await
    .expect("session");

    let stream = (result.session.agent().stream_fn())(
        model,
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await;
    let failure = stream.err().expect("invalid setting must reject acquisition");
    assert_eq!(failure.message(), "Invalid websocketConnectTimeoutMs setting: bad");
}

#[tokio::test]
async fn create_agent_session_forwards_observer_coordination_options() {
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
    let store = std::sync::Arc::new(pi_coding_agent::core::multi_agent_store::MultiAgentStore::new(
        pi_coding_agent::core::multi_agent_store::MultiAgentStoreOptions::default(),
    ));
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        multi_agent_store: Some(store),
        disable_runtime_coordination_inbound: true,
        keep_runtime_liveness: false,
        ..Default::default()
    })
    .await
    .expect("session");
    assert!(result.session.runtime_coordination_inbound_disabled());
}

#[tokio::test]
async fn create_agent_session_forwards_multi_agent_identity_to_extensions() {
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
        multi_agent_agent_id: Some(JsString::from("agent_child")),
        multi_agent_parent_session_id: Some(JsString::from("parent-session")),
        multi_agent_requires_agent_id: true,
        multi_agent_runtime_role: Some(pi_coding_agent::core::agent_session::MultiAgentRuntimeRole::Child),
        ..Default::default()
    })
    .await
    .expect("session");
    let context = result.session.extension_runner().create_context();
    assert_eq!(
        context.multi_agent_agent_id().expect("agent id"),
        Some(JsString::from("agent_child".to_owned()))
    );
    assert_eq!(
        context.multi_agent_parent_session_id().expect("parent session"),
        Some(JsString::from("parent-session".to_owned()))
    );
    assert!(context.multi_agent_requires_agent_id().expect("requires agent id"));
}

#[tokio::test]
async fn session_role_controls_spawn_agent_delegation_prompt() {
    use pi_coding_agent::core::agent_session::MultiAgentRuntimeRole;
    use pi_coding_agent::core::extensions::types::ToolDefinition;
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    for (agent_id, requires_id) in [(None, false), (Some("child"), false), (None, true)] {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_str().unwrap();
        let faux = faux();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir(&agent_dir).unwrap();
        let manager = SessionManager::in_memory(Some(&cwd.into()), None).unwrap();
        let spawn_tool = ToolDefinition {
            name: "spawn_agent".into(),
            label: "Spawn Agent".into(),
            description: "Spawn a fixture agent".into(),
            parameters: json!({"type":"object","properties":{}}),
            prompt_snippet: None,
            prompt_guidelines: None,
            approval_required: None,
            approval_kind: None,
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute: Arc::new(|_, _, _, _, _| {
                Box::pin(async { Ok(pi_coding_agent::core::tools::result::text_result("ok", JsValue::Null)) })
            }),
            render_call: None,
            render_result: None,
        };
        let child = agent_id.is_some() || requires_id;
        let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
            cwd: Some(cwd.into()),
            agent_dir: Some(agent_dir.to_str().unwrap().into()),
            model_registry: Some(faux_runtime(&faux).await),
            model: faux.get_model(None),
            resource_loader: Some(StaticResourceLoader::new()),
            session_manager: Some(manager),
            custom_tool_definitions: vec![spawn_tool],
            tools: Some(vec!["spawn_agent".into()]),
            multi_agent_agent_id: agent_id.map(JsString::from),
            multi_agent_requires_agent_id: requires_id,
            multi_agent_runtime_role: child.then_some(MultiAgentRuntimeRole::Child),
            multi_agent_store: child.then(|| Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(result.session.get_active_tool_names(), ["spawn_agent", "end_turn"]);
        let prompt = result.session.system_prompt();
        for agent in [
            "explore",
            "implement",
            "foreman",
            "verifier",
            "documentation-update",
            "reviewer",
        ] {
            assert_eq!(prompt.contains(format!("agentType \"{agent}\"")), !child);
        }
        assert_eq!(prompt.contains("still use a verifier"), !child);
        result.session.dispose();
    }
}

#[tokio::test]
async fn create_agent_session_wires_extension_provider_hooks() {
    use pi_coding_agent::core::extensions::{
        AfterProviderResponseEvent, BoxFuture, ContextEvent, ContextEventResult, ExtensionContext, HandlerError,
        LoadExtensionsResult,
    };

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_context = Arc::new(Mutex::new(Vec::<String>::new()));

    let context_recorder = Arc::clone(&seen_context);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |context, _options, _state, _model| {
            let recorder = Arc::clone(&context_recorder);
            Box::pin(async move {
                let serialized = serde_json::to_string(&context.messages).expect("context serializes");
                recorder.lock().unwrap().push(serialized);
                Ok(faux_assistant_message("hooked", FauxAssistantMessageOptions::default()))
            })
        },
    ))]);

    let extension_runtime = extensions_support::runtime();
    let extension_cwd = temp.path().display().to_string();
    let extension = {
        let logs = Arc::clone(&logs);
        extensions_support::extension(&extension_runtime, &extension_cwd, "<inline:hooks>", move |api| {
            let response_logs = Arc::clone(&logs);
            api.on_after_provider_response(move |event: AfterProviderResponseEvent, _context: ExtensionContext| {
                let logs = Arc::clone(&response_logs);
                Box::pin(async move {
                    logs.lock().unwrap().push(format!("response:{}", event.status));
                    Ok(None)
                }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
            })
            .expect("response handler");

            let context_logs = Arc::clone(&logs);
            api.on_context(move |event: ContextEvent, _context: ExtensionContext| {
                let logs = Arc::clone(&context_logs);
                Box::pin(async move {
                    logs.lock().unwrap().push(format!("context:{}", event.messages.len()));
                    let mut messages = event.messages;
                    messages.push(extensions_support::custom_message_with("custom", "hook", "injected", 7));
                    Ok(Some(ContextEventResult {
                        messages: Some(messages),
                    }))
                }) as BoxFuture<'static, Result<Option<ContextEventResult>, HandlerError>>
            })
            .expect("context handler");
        })
        .await
    };

    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    });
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
        resource_loader: Some(loader),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session");

    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    let logs = logs.lock().unwrap().clone();
    assert!(
        logs.iter().any(|entry| entry == "response:200"),
        "after_provider_response must observe the provider status: {logs:?}"
    );
    assert!(
        logs.iter().any(|entry| entry == "context:1"),
        "transformContext must see the user message: {logs:?}"
    );
    let contexts = seen_context.lock().unwrap().clone();
    assert!(
        contexts.iter().any(|context| context.contains("injected")),
        "the context patch must reach the provider request: {contexts:?}"
    );
}

#[tokio::test]
async fn custom_provider_response_preserves_header_order_through_sdk_and_json() {
    use pi_coding_agent::core::extensions::LoadExtensionsResult;

    let temp = tempfile::tempdir().unwrap();
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let mut model = faux.get_model(None).unwrap();
    model.provider = "ordered-custom".to_owned();
    let expected_model = format!("{}:{}", model.provider, model.id);
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let before_request_models = Arc::new(Mutex::new(Vec::<String>::new()));
    let extension_runtime = extensions_support::runtime();
    let extension_cwd = temp.path().display().to_string();
    let extension = ordered_header_extension(
        &extension_runtime,
        &extension_cwd,
        &model,
        &observed,
        &before_request_models,
    )
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    });
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut manager = SessionManager::create(
        &JsString::from(&extension_cwd),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .unwrap();
    manager
        .set_metadata_control_db_path(
            Some(&JsString::from(&temp.path().join("control.db").display().to_string())),
            Default::default(),
        )
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(extension_cwd.clone())),
        agent_dir: Some(JsString::from(extension_cwd)),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(loader),
        session_manager: Some(manager),
        ..Default::default()
    })
    .await
    .unwrap();
    result.session.prompt("hi", PromptOptions::default()).await.unwrap();
    let received_models = before_request_models.lock().unwrap().clone();
    assert!(
        !received_models.is_empty(),
        "SDK must emit before_provider_request through onPayload",
    );
    assert!(
        received_models.iter().all(|model| model == &expected_model),
        "onPayload must forward the provider model to before_provider_request: {received_models:?}",
    );
    let observed = observed.lock().unwrap();
    assert!(!observed.is_empty());
    // JSON.stringify({"z-first": ..., "a-second": ...}) in pinned TS preserves this order.
    assert_eq!(
        observed[0],
        r#"{"z-first":"last alphabetically","a-second":"first alphabetically"}"#
    );
    assert!(observed[1].contains(&format!(r#""headers":{}"#, observed[0])));
}

/// Frozen `options.agentDir ? resolvePath(...) : getDefaultAgentDir()`: an empty string is the default.
#[test]
fn empty_agent_dir_option_uses_the_default_agent_directory() {
    let agent = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let output = env_probe::run_probe(
        "empty_agent_dir_probe_child",
        &[
            ("PI_CODING_AGENT_DIR", agent.path().as_os_str().to_owned()),
            ("PI_SDK_PROBE_CWD", project.path().as_os_str().to_owned()),
            ("PI_CODING_AGENT_STATE_DIR", agent.path().join("state").into_os_string()),
            ("HOME", agent.path().as_os_str().to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let session_dir = stdout
        .lines()
        .find_map(|line| line.split_once("SESSION_DIR=").map(|(_, dir)| dir))
        .expect("probe prints the session dir");
    assert!(
        session_dir.starts_with(&agent.path().join("sessions").display().to_string()),
        "{session_dir}"
    );
}
