use super::*;

#[path = "tool_release.rs"]
mod tool_release;

#[tokio::test]
async fn bound_runtime_actions_relocate_through_the_extension_context() {
    let Harness {
        runtime,
        logs: _,
        extension_context: _,
        faux: _,
        _temp,
        ..
    } = build_harness(false, false).await;

    let session = runtime.clone().session().clone();
    session
        .session_manager()
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("relocate me")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .expect("append user message");

    let first = _temp.path().join("first");
    std::fs::create_dir(&first).expect("first dir");
    let first = first.display().to_string();
    let session = runtime.clone().session().clone();
    let context = session.extension_runner().create_context();
    context
        .relocate(&JsString::from(&first))
        .expect("relocate handler is bound")
        .unwrap()
        .await
        .expect("relocate");
    assert_eq!(runtime.cwd(), first);

    let second = _temp.path().join("second");
    std::fs::create_dir(&second).expect("second dir");
    let second = second.display().to_string();
    let session = runtime.clone().session().clone();
    let context = session.extension_runner().create_context();
    context
        .relocate(&JsString::from(&second))
        .expect("relocate handler is rebound after replacement")
        .unwrap()
        .await
        .expect("relocate after replacement");
    assert_eq!(runtime.cwd(), second);

    let third = _temp.path().join("third");
    std::fs::create_dir(&third).expect("third dir");
    let third = third.display().to_string();
    let session = runtime.clone().session().clone();
    let runner = session.extension_runner();
    runner
        .create_context()
        .relocate_after_tool_result("call-1", &JsString::from(&third))
        .expect("schedule tool-result relocation")
        .unwrap();
    runner
        .deliver_tool_result_relocation("call-1")
        .await
        .expect("prepare tool-result relocation");
    assert!(runner.has_prepared_tool_result_relocation());
    runner
        .activate_tool_result_relocation()
        .await
        .expect("activate tool-result relocation");
    assert_eq!(runtime.cwd(), third);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn dispose_waits_for_storage_maintenance_after_teardown_fails() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let session_dir = JsString::from(temp.path().join("sessions").to_str().unwrap());
    let control_db = JsString::from(temp.path().join("control.db").to_str().unwrap());
    let mut session_manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
    session_manager
        .set_metadata_control_db_path(Some(&control_db), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let auth_storage = AuthStorage::in_memory(std::iter::empty::<(String, JsValue)>());
    let model_registry = ModelRegistry::in_memory(auth_storage.clone()).unwrap();
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let resource_loader: Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader> =
        Arc::new(StaticResourceLoader::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent: Agent::new(AgentOptions::default()).unwrap(),
        session_manager: Arc::new(Mutex::new(session_manager.clone())),
        settings_manager: Arc::clone(&settings_manager),
        cwd: cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::clone(&resource_loader),
        model_registry: model_registry.clone(),
        initial_active_tool_names: Some(Vec::new()),
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd.clone()),
        control_db_path: Some(control_db.clone()),
        base_tools: Vec::<Arc<dyn AgentTool>>::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        custom_tool_definitions: Vec::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: Some(false),
        supervisor_decision_requester: None,
        multi_agent_store: None,
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: true,
        keep_runtime_liveness: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .unwrap();
    let services = AgentSessionServices {
        cwd: cwd.clone(),
        agent_dir: cwd.clone(),
        auth_storage,
        model_registry,
        settings_manager,
        resource_loader,
        diagnostics: Vec::new(),
    };
    let held_connection = Arc::new(Mutex::new(None));
    let factory_lock = Arc::clone(&held_connection);
    let factory_session = session.clone();
    let factory_services = services.clone();
    let factory = archive_holding_runtime_factory(factory_lock, factory_session, factory_services);
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, session_manager, None, None)
        .await
        .unwrap();
    runtime.start_storage_maintenance();
    runtime.set_before_session_invalidate(Some(Arc::new(|| {
        Err(pi_ai::request::CallbackError::new("fixture teardown failure"))
    })));

    let disposal = runtime.dispose();
    tokio::pin!(disposal);
    let early_result = tokio::time::timeout(std::time::Duration::from_millis(100), &mut disposal).await;
    drop(held_connection.lock().unwrap().take().expect("archive lock is held"));
    let completed_before_release = early_result.is_ok();
    let result = match early_result {
        Ok(result) => result,
        Err(_) => tokio::time::timeout(std::time::Duration::from_secs(5), &mut disposal)
            .await
            .expect("disposal must finish after the archive can read the database"),
    };
    assert!(
        !completed_before_release,
        "dispose must wait for the storage maintenance even after teardown fails"
    );
    assert_eq!(
        encode_node_utf8(&result.unwrap_err().message),
        "fixture teardown failure"
    );
}

#[tokio::test]
async fn dispose_emits_session_shutdown_quit_before_invalidating_the_session() {
    let harness = build_harness(false, false).await;
    let invalidated = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&invalidated);
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    })));

    harness.runtime.dispose().await.expect("runtime disposal succeeds");

    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"shutdown:quit".to_owned()), "logs: {logs:?}");
    assert!(harness.shutdown_close_transcript_received.load(Ordering::SeqCst));
    assert!(invalidated.load(Ordering::SeqCst));
}

#[tokio::test]
async fn close_transcript_stops_inbound_work_and_session_persistence() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist session");
    let session_file = session
        .session_manager()
        .get_session_file()
        .expect("session file")
        .to_utf8()
        .expect("UTF-8 session path");

    assert!(!session.runtime_coordination_inbound_disabled());
    assert!(session.session_manager().is_persisted());
    session.close_transcript().await;

    assert!(session.runtime_coordination_inbound_disabled());
    assert!(!session.session_manager().is_persisted());
    assert!(std::path::Path::new(&session_file).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn import_through_a_symlinked_session_dir_preserves_the_source_file() {
    let harness = build_harness(false, false).await;
    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions");
    std::fs::create_dir_all(&source_sessions).expect("source sessions");
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions.display().to_string())),
        None,
    )
    .expect("source manager");
    source_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("symlinked import")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_001.0,
        }))
        .expect("append");
    source_manager.persist_for_recovery().expect("persist");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    let session_dir = harness.runtime.session().session_manager().get_session_dir().to_owned();
    std::fs::remove_dir_all(encode_node_utf8(&session_dir)).expect("remove harness session dir");
    std::os::unix::fs::symlink(&source_sessions, encode_node_utf8(&session_dir)).expect("symlink session dir");

    let result = harness
        .runtime
        .import_from_jsonl(&source_file, Some(&JsString::from(&source_cwd)))
        .await
        .expect("import");
    assert!(!result.cancelled);
    let content = std::fs::read_to_string(encode_node_utf8(&source_file)).expect("source file readable");
    assert!(content.contains("symlinked import"), "content: {content}");
}

#[tokio::test]
async fn late_tools_refresh_the_real_session_without_reactivating_disabled_tools() {
    use pi_coding_agent::core::agent_session::ExtensionBindings;
    use pi_coding_agent::core::extensions::{SessionStartEvent, SessionStartReason};
    let harness = build_harness_with_dynamic_tools(false, false, true).await;
    let session = harness.runtime.session();
    session
        .bind_extensions(ExtensionBindings::default())
        .await
        .expect("bind extensions");
    let runner = session.extension_runner();
    runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "echo_session"));
    assert!(session.get_active_tool_names().contains(&"echo_session".into()));
    let add = runner.get_prompt_command("add-echo-tool").unwrap();
    (add.handler)("NEW_TOOL".into(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "new_tool"));
    let tool = session
        .agent()
        .tools()
        .into_iter()
        .find(|tool| tool.name() == "new_tool")
        .unwrap();
    let result = tool
        .execute(
            "call-late".into(),
            JsValue::from(json!({"message":"from session"})),
            None,
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"content":[{"type":"text","text":"[new_tool] from session"}],"details":{"tool":"new_tool","prefix":"[new_tool] "}})
    );
    let register = runner.get_prompt_command("register-hello").unwrap();
    (register.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_active_tool_names().contains(&"hello".into()));
    session
        .prompt("/late-session-command", PromptOptions::default())
        .await
        .unwrap();
    assert!(harness.logs.lock().unwrap().contains(&"late command executed".into()));
    session.set_active_tools_by_name(&[]).unwrap();
    (register.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "hello"));
    assert!(!session.get_active_tool_names().contains(&"hello".into()));
    (add.handler)("another_new".into(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_active_tool_names().contains(&"another_new".into()));
    assert!(!session.get_active_tool_names().contains(&"new_tool".into()));
}

/// TS `_buildRuntime({ includeAllExtensionTools: true })` at construction
/// (agent-session.ts:1028-1031, 5535-5538) activates every tool registered by a
/// loaded extension alongside the default built-ins.
#[tokio::test]
async fn construction_activates_tools_registered_at_extension_load() {
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().display().to_string();
    let extension_runtime = create_extension_runtime();
    let extension = load_extension(
        &extension_runtime,
        &cwd,
        &temp.path().join("hello.ts").display().to_string(),
        |api| hello_example::hello_extension(api).expect("register hello"),
    )
    .await;
    let result = create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.as_str().into()),
        agent_dir: Some(cwd.as_str().into()),
        model_registry: Some(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap()),
        resource_loader: Some(Arc::new(StaticResourceLoader {
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime: extension_runtime,
            }),
            ..StaticResourceLoader::default()
        })),
        ..Default::default()
    })
    .await
    .expect("session");
    let active = result.session.get_active_tool_names();
    assert!(active.contains(&"hello".into()), "{active:?}");
    assert!(active.contains(&"read".into()), "{active:?}");
}

/// Node keeps running until a queued settings write finishes, so a write queued before shutdown
/// reaches storage once runtime disposal returns (one-shot modes exit right after it).
#[tokio::test]
async fn dispose_settles_queued_settings_writes_before_returning() {
    let harness = build_harness(false, false).await;
    let stored = Arc::new(Mutex::new(None));
    let settings = harness.runtime.services().settings_manager;
    *settings.lock().unwrap() = SettingsManager::from_storage(
        Box::new(RecordingSettingsStorage(Arc::clone(&stored))),
        SettingsManagerCreateOptions::default(),
    );
    // A raw lock queues the write without scheduling the background drain.
    settings.lock().unwrap().set_theme(&"light".into());

    harness.runtime.dispose().await.unwrap();

    let stored = stored.lock().unwrap().clone().expect("global settings written");
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["theme"], "light");
}

#[tokio::test]
async fn detach_callback_rejection_reaches_session_and_blocks_either_restart_branch() {
    use pi_coding_agent::core::tool_detach_registry::ToolDetachHandle;
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError};
    struct RejectDetach(CallbackError);
    impl ToolDetachHandle for RejectDetach {
        fn detach(&self) -> Result<bool, CallbackError> {
            Err(self.0.clone())
        }
    }
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    let context = session.extension_runner().create_context();
    let registry = context.tool_detach_registry().unwrap().unwrap();
    let reason = CallbackError::from_rejection(AbortReason::Value(
        pi_js_compat::js_json!({"failed": "detach", "retry": false}),
    ));
    let _subscription = registry.register(Arc::new(RejectDetach(reason.clone())));
    assert_eq!(session.detach_running_tool().unwrap_err(), reason);
    assert_eq!(session.detach_bash_tool().unwrap_err(), reason);
    assert_eq!(session.detach_all_running_tools().unwrap_err(), reason);

    let invalidated = Arc::new(AtomicBool::new(false));
    let capture = invalidated.clone();
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        capture.store(true, Ordering::SeqCst);
        Ok(())
    })));
    let restarted = Arc::new(AtomicBool::new(false));
    let capture = restarted.clone();
    harness.runtime.set_process_restarter(Arc::new(move |_| {
        capture.store(true, Ordering::SeqCst);
        Box::pin(async { Err(CallbackError::new("unexpected restarter")) })
    }));
    assert!(session.session_manager().is_persisted());
    let initial_file = session.session_file();
    for process in [true, false] {
        assert_eq!(harness.runtime.restart(None, process).await.unwrap_err(), reason);
        assert!(!invalidated.load(Ordering::SeqCst));
        assert!(!restarted.load(Ordering::SeqCst));
        assert_eq!(harness.runtime.session().session_file(), initial_file);
        assert!(context.cwd().is_ok());
    }
}

#[tokio::test]
async fn before_invalidate_error_skips_dispose_and_releases_gate_for_next_transition() {
    let raw = JsString::from_utf16(vec![104, 111, 111, 107, 32, 0xd800]);
    let harness = build_harness(false, false).await;
    let outgoing = harness.runtime.session();
    let id = outgoing.session_manager().get_session_id().clone();
    let context = outgoing.extension_runner().create_context();
    let fail = AtomicBool::new(true);
    let rejection = raw.clone();
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        if fail.swap(false, Ordering::SeqCst) {
            Err(pi_ai::request::CallbackError::new(rejection.clone()))
        } else {
            Ok(())
        }
    })));
    let error = harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect_err("hook rejection");
    assert_eq!(error.message, raw);
    assert_eq!(harness.runtime.session().session_manager().get_session_id(), &id);
    assert!(context.cwd().is_ok(), "outgoing session must remain live");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        harness.runtime.new_session(NewSessionOptions::default()),
    )
    .await
    .expect("permit released")
    .unwrap();
    assert_ne!(harness.runtime.session().session_manager().get_session_id(), &id);
    assert!(context.cwd().is_err(), "successful transition disposes old context");
}

#[tokio::test]
async fn empty_cleanup_teardown_preserves_hook_order_and_prevents_disposal_on_failure() {
    for unlink_fails in [false, true] {
        let harness = build_harness(false, false).await;
        let session = harness.runtime.session();
        let (file, db) = {
            let mut manager = session.session_manager();
            manager.persist_for_recovery().unwrap();
            (
                manager.get_session_file().unwrap().clone(),
                manager.get_metadata_control_db_path().unwrap().clone(),
            )
        };
        let context = session.extension_runner().create_context();
        let hook_file = file.clone();
        let hook_db = db.clone();
        let called = Arc::new(AtomicBool::new(false));
        let capture = called.clone();
        harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
            assert!(exists_sync(&hook_file), "cleanup must follow the hook");
            assert!(read_session_metadata(&hook_db, &hook_file).unwrap().is_some());
            capture.store(true, Ordering::SeqCst);
            if unlink_fails {
                let path = encode_node_utf8(&hook_file);
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            }
            Ok(())
        })));
        let result = harness.runtime.dispose().await;
        assert!(called.load(Ordering::SeqCst));
        assert!(read_session_metadata(&db, &file).unwrap().is_none());
        if unlink_fails {
            assert!(result.is_err());
            assert!(context.cwd().is_ok(), "cleanup failure must prevent disposal");
            std::fs::remove_dir(encode_node_utf8(&file)).unwrap();
            harness.runtime.set_before_session_invalidate(None);
            harness.runtime.dispose().await.unwrap();
        } else {
            result.unwrap();
            assert!(!exists_sync(&file));
        }
        assert!(context.cwd().is_err());
    }
}
