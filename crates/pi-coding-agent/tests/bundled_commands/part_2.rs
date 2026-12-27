use super::*;

#[tokio::test(start_paused = true)]
async fn fast_shares_authority_and_blocks_child_setters() {
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let main_runtime = create_extension_runtime();
    let main = load_fast(&main_runtime, "/repo", &authority).await;
    let child_runtime = create_extension_runtime();
    let child = load_fast(&child_runtime, "/repo", &authority).await;
    let mut main_options = HarnessOptions::new("/repo");
    main_options.model = Some(test_model(true));
    let main = build_harness(main, main_runtime, main_options).await;
    let mut child_options = HarnessOptions::new("/repo");
    child_options.model = Some(test_model(true));
    child_options.multi_agent_agent_id = Some("child-agent".to_owned().into());
    let child = build_harness(child, child_runtime, child_options).await;

    let main_command = main.runner.get_command("fast").expect("fast command").handler.clone();
    let child_command = child.runner.get_command("fast").expect("fast command").handler.clone();

    main_command("on".to_owned().into(), main.command_context())
        .await
        .expect("main on");
    assert_eq!(
        child
            .runner
            .emit_before_provider_request(json!({"model": "test-model"}), test_model(true))
            .await,
        json!({"model": "test-model", "service_tier": "priority"})
    );

    for args in ["", " \t"] {
        child_command(args.into(), child.command_context())
            .await
            .expect("child query");
        assert_eq!(
            child.ui.last_notification(),
            Some(("Fast mode: on".into(), Some(NotifyType::Info)))
        );
        assert!(child.actions.entries.lock().unwrap().is_empty());
        assert!(child.ui.status_calls.lock().unwrap().is_empty());
        assert!(child.actions.messages.lock().unwrap().is_empty());
        assert!(child.actions.user_messages.lock().unwrap().is_empty());
    }
    assert_eq!(child.ui.editor_texts.lock().unwrap().as_slice(), ["", ""]);

    child_command("off".to_owned().into(), child.command_context())
        .await
        .expect("child off");
    assert_eq!(
        child.ui.last_notification(),
        Some((
            JsString::from("Fast mode is controlled by the main thread"),
            Some(NotifyType::Warning)
        ))
    );
    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Priority)
    );
}

#[tokio::test(start_paused = true)]
async fn fast_restores_the_branch_selected_by_session_tree() {
    let cwd = "/repo";
    let mut session =
        pi_coding_agent::core::session_manager::SessionManager::in_memory(Some(&JsString::from(cwd)), None)
            .expect("session");
    let ultra_branch = session
        .append_custom_entry(
            &JsString::from("codex-fast-mode"),
            Some(json!({"serviceTier": "ultrafast"})),
        )
        .expect("ultrafast entry");
    let off_branch = session
        .append_custom_entry(&JsString::from("codex-fast-mode"), Some(json!({"serviceTier": null})))
        .expect("off entry");
    let session_manager = Arc::new(std::sync::Mutex::new(session));
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, cwd, &authority).await;
    let mut options = HarnessOptions::new(cwd);
    options.model = Some(test_model(true));
    options.session_manager = Arc::clone(&session_manager);
    let harness = build_harness(extension, runtime, options).await;

    let mut start = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut start).await;
    assert_eq!(authority.service_tier(), None);

    session_manager
        .lock()
        .unwrap()
        .branch(&ultra_branch)
        .expect("select ultrafast branch");
    let mut tree = ExtensionEvent::SessionTree(SessionTreeEvent {
        new_leaf_id: Some(ultra_branch),
        old_leaf_id: Some(off_branch),
        summary_entry: None,
        from_extension: None,
    });
    harness.runner.emit(&mut tree).await;

    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Ultrafast)
    );
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!({"model": "test-model"}), test_model(true))
            .await,
        json!({"model": "test-model", "service_tier": "ultrafast"})
    );
}

#[tokio::test(start_paused = true)]
async fn fast_restores_persisted_and_configured_modes() {
    let cwd = "/repo";
    let mut session =
        pi_coding_agent::core::session_manager::SessionManager::in_memory(Some(&JsString::from(cwd)), None)
            .expect("session");
    session
        .append_custom_entry(
            &JsString::from("codex-fast-mode"),
            Some(json!({"serviceTier": "ultrafast"})),
        )
        .expect("custom entry");
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, cwd, &authority).await;
    let mut options = HarnessOptions::new(cwd);
    options.model = Some(test_model(true));
    options.session_manager = Arc::new(std::sync::Mutex::new(session));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;

    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;
    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Ultrafast)
    );

    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, cwd, &authority).await;
    let mut options = HarnessOptions::new(cwd);
    options.model = Some(test_model(true));
    options.settings =
        Some(pi_js_compat::js_json::from_value(&json!({"defaultCodexFastMode": "priority"})).expect("settings"));
    let harness = build_harness(extension, runtime.clone(), options).await;
    harness.runner.emit(&mut event).await;
    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Priority)
    );
}

#[tokio::test(start_paused = true)]
async fn fast_restores_mode_from_a_compacted_ancestor() {
    let temp = tempfile::tempdir().expect("temporary session directory");
    let cwd = JsString::from(temp.path().to_str().expect("UTF-8 test path"));
    let entry_type = JsString::from("codex-fast-mode");
    let session =
        bundled::compacted_session_with_custom_entry(&cwd, &entry_type, Some(json!({"serviceTier": "ultrafast"})));
    let branch = session.lock().unwrap().get_branch(None);
    assert!(branch.iter().all(|entry| {
        !matches!(
            entry.known().as_deref(),
            Some(pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(custom))
                if custom.custom_type == "codex-fast-mode"
        )
    }));

    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, &cwd.to_utf8().expect("UTF-8 test path"), &authority).await;
    let mut model = test_model(true);
    model.id = "gpt-6-sol".to_owned();
    let mut options = HarnessOptions::new(&cwd.to_utf8().expect("UTF-8 test path"));
    options.model = Some(model.clone());
    options.session_manager = session;
    let harness = build_harness(extension, runtime, options).await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;

    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Ultrafast)
    );
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!({"model": "gpt-6-sol"}), model)
            .await,
        json!({"model": "gpt-6-sol", "service_tier": "ultrafast"})
    );
}

#[tokio::test(start_paused = true)]
async fn effort_registers_command_and_opens_selector() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("effort"))
            .expect("effort command")
            .description
            .clone(),
        Some(JsString::from("Set model effort level (depends on selected model)"))
    );
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    harness.ui.select_result(Some("high"));
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command(String::new().into(), harness.command_context())
        .await
        .expect("effort");

    let calls = harness.ui.select_calls.lock().unwrap();
    assert_eq!(calls[0].0, "Select effort");
    assert!(calls[0].1.contains(&JsString::from("off".to_owned())));
    assert!(calls[0].1.contains(&JsString::from("high".to_owned())));
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::High);
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Effort: high"), Some(NotifyType::Info)))
    );
    assert_eq!(harness.ui.editor_texts.lock().unwrap().as_slice(), [""]);
}

#[tokio::test(start_paused = true)]
async fn effort_only_offers_supported_levels() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    harness.ui.select_result(Some("off"));
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command(String::new().into(), harness.command_context())
        .await
        .expect("effort");

    assert_eq!(harness.ui.select_calls.lock().unwrap()[0].1, vec!["off".to_owned()]);
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Off);
}

#[tokio::test(start_paused = true)]
async fn effort_cancelled_selector_changes_nothing() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    harness.ui.select_result(None);
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command(String::new().into(), harness.command_context())
        .await
        .expect("effort");

    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Off);
    assert!(harness.ui.notifications().is_empty());
    assert_eq!(harness.ui.editor_texts.lock().unwrap().as_slice(), [""]);
}

#[tokio::test(start_paused = true)]
async fn effort_rejects_unsupported_levels() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command("high".to_owned().into(), harness.command_context())
        .await
        .expect("effort");

    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Off);
    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from("Invalid effort \"high\". Available: off"),
            Some(NotifyType::Warning)
        ))
    );
}

#[tokio::test(start_paused = true)]
async fn effort_reports_missing_model() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command("high".to_owned().into(), harness.command_context())
        .await
        .expect("effort");

    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("No model selected"), Some(NotifyType::Warning)))
    );
}

#[tokio::test(start_paused = true)]
async fn effort_injects_proactive_policy_and_restores_disabled_mode() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;

    let result = harness
        .runner
        .emit_before_agent_start(
            &JsString::from("hi"),
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &JsString::from("base"),
            BuildSystemPromptOptions::default(),
        )
        .await
        .expect("before_agent_start result");
    assert!(
        result
            .system_prompt
            .expect("system prompt")
            .contains("Proactive multi-agent delegation is active.")
    );

    let multi_agent = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();
    multi_agent("disabled".to_owned().into(), harness.command_context())
        .await
        .expect("disabled");
    assert_eq!(
        harness.actions.entries.lock().unwrap().last().cloned(),
        Some((JsString::from("multi-agent-mode"), Some(json!({"mode": "disabled"}))))
    );

    let result = harness
        .runner
        .emit_before_agent_start(
            &JsString::from("hi"),
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &JsString::from("base\n\n<multi_agent_mode>Proactive multi-agent delegation is active.</multi_agent_mode>"),
            BuildSystemPromptOptions::default(),
        )
        .await
        .expect("before_agent_start result");
    let prompt = result.system_prompt.expect("system prompt");
    assert_eq!(prompt, "base");
}

#[tokio::test(start_paused = true)]
async fn effort_restores_mode_from_branch() {
    let cwd = "/repo";
    let mut session =
        pi_coding_agent::core::session_manager::SessionManager::in_memory(Some(&JsString::from(cwd)), None)
            .expect("session");
    session
        .append_custom_entry(&JsString::from("multi-agent-mode"), Some(json!({"mode": "disabled"})))
        .expect("entry");
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, cwd).await;
    let mut options = HarnessOptions::new(cwd);
    options.model = Some(test_model(true));
    options.session_manager = Arc::new(std::sync::Mutex::new(session));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;

    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;

    let result = harness
        .runner
        .emit_before_agent_start(
            &JsString::from("hi"),
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &JsString::from("base"),
            BuildSystemPromptOptions::default(),
        )
        .await
        .expect("before_agent_start result");
    assert_eq!(result.system_prompt.expect("system prompt"), "base");
}

#[tokio::test(start_paused = true)]
async fn effort_restores_compacted_disabled_mode_and_hides_subagent_tools() {
    let temp = tempfile::tempdir().expect("temporary session directory");
    let cwd = JsString::from(temp.path().to_str().expect("UTF-8 test path"));
    let entry_type = JsString::from("multi-agent-mode");
    let session = bundled::compacted_session_with_custom_entry(&cwd, &entry_type, Some(json!({"mode": "disabled"})));
    let branch = session.lock().unwrap().get_branch(None);
    assert!(branch.iter().all(|entry| {
        !matches!(
            entry.known().as_deref(),
            Some(pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(custom))
                if custom.custom_type == "multi-agent-mode"
        )
    }));

    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, &cwd.to_utf8().expect("UTF-8 test path")).await;
    let mut options = HarnessOptions::new(&cwd.to_utf8().expect("UTF-8 test path"));
    options.model = Some(test_model(true));
    options.thinking_level = ThinkingLevel::Ultra;
    options.session_manager = session;
    let harness = build_harness(extension, runtime, options).await;
    *harness.actions.active_tools.lock().unwrap() = vec![
        "spawn_agent".to_owned(),
        "rename_agent".to_owned(),
        "set_agent_model".to_owned(),
        "read".to_owned(),
    ];

    let mut start = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut start).await;
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Max);
    assert_eq!(harness.actions.active_tools.lock().unwrap().as_slice(), ["read"]);
    let prompt = harness
        .runner
        .emit_before_agent_start(
            &JsString::from("continue"),
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &JsString::from("base"),
            BuildSystemPromptOptions::default(),
        )
        .await
        .expect("before_agent_start result");
    assert_eq!(prompt.system_prompt.expect("system prompt"), "base");

    *harness.thinking.lock().unwrap() = ThinkingLevel::Ultra;
    *harness.actions.active_tools.lock().unwrap() = vec![
        "spawn_agent".to_owned(),
        "rename_agent".to_owned(),
        "set_agent_model".to_owned(),
        "read".to_owned(),
    ];
    let mut tree = ExtensionEvent::SessionTree(SessionTreeEvent {
        new_leaf_id: None,
        old_leaf_id: None,
        summary_entry: None,
        from_extension: None,
    });
    harness.runner.emit(&mut tree).await;
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Max);
    assert_eq!(harness.actions.active_tools.lock().unwrap().as_slice(), ["read"]);
}

#[tokio::test(start_paused = true)]
async fn effort_ultra_activates_proactive_and_maps_thinking() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    options.thinking_level = ThinkingLevel::High;
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    command("ultra".to_owned().into(), harness.command_context())
        .await
        .expect("ultra");

    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Ultra);
    assert_eq!(
        harness.actions.entries.lock().unwrap().last().cloned(),
        Some((JsString::from("multi-agent-mode"), Some(json!({"mode": "proactive"}))))
    );
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Effort: ultra (max + active)"), Some(NotifyType::Info)))
    );
}

#[tokio::test(start_paused = true)]
async fn effort_disabled_from_ultra_keeps_max_reasoning() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    options.thinking_level = ThinkingLevel::Ultra;
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let multi_agent = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();

    multi_agent("disabled".to_owned().into(), harness.command_context())
        .await
        .expect("disabled");

    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Max);
}

#[tokio::test(start_paused = true)]
async fn effort_thinking_level_ultra_reactivates_proactive() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let multi_agent = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();
    multi_agent("disabled".to_owned().into(), harness.command_context())
        .await
        .expect("disabled");
    harness.actions.entries.lock().unwrap().clear();

    let mut event = ExtensionEvent::ThinkingLevelSelect(ThinkingLevelSelectEvent {
        level: ThinkingLevel::Ultra,
        previous_level: ThinkingLevel::Max,
    });
    harness.runner.emit(&mut event).await;

    assert_eq!(
        harness.actions.entries.lock().unwrap().last().cloned(),
        Some((JsString::from("multi-agent-mode"), Some(json!({"mode": "proactive"}))))
    );
}

#[tokio::test(start_paused = true)]
async fn effort_child_runtime_cannot_change_mode_or_receive_policy() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    options.multi_agent_agent_id = Some("child-agent".to_owned().into());
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let multi_agent = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();

    multi_agent("disabled".to_owned().into(), harness.command_context())
        .await
        .expect("disabled");

    assert!(harness.actions.entries.lock().unwrap().is_empty());
    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from("Multi-agent mode is controlled by the main thread"),
            Some(NotifyType::Warning)
        ))
    );

    assert!(
        harness
            .runner
            .emit_before_agent_start(
                &JsString::from("hi"),
                None,
                pi_coding_agent::core::extensions::types::InputSource::Interactive,
                &JsString::from("base"),
                BuildSystemPromptOptions::default()
            )
            .await
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn effort_status_dims_only_the_prefix() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let theme = pi_coding_agent::modes::interactive::theme::current_theme();

    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::New,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;

    assert_eq!(
        harness.ui.status("multi-agent-mode"),
        Some(JsString::join(
            [
                theme.fg(
                    pi_coding_agent::modes::interactive::theme::ThemeColor::Dim,
                    "multi-agent: "
                ),
                JsString::from("active")
            ],
            ""
        ))
    );
}
