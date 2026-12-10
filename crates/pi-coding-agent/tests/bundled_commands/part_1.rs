use super::*;

#[tokio::test(start_paused = true)]
async fn exit_command_requests_one_graceful_shutdown() {
    let runtime = create_extension_runtime();
    let extension = load_exit(&runtime, "/repo").await;
    let shutdown_count = Arc::new(AtomicUsize::new(0));
    let shutdown_calls = Arc::clone(&shutdown_count);
    let mut context_actions = support::context_actions();
    context_actions.shutdown = Arc::new(move || {
        shutdown_calls.fetch_add(1, Ordering::SeqCst);
    });
    let mut harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    harness
        .runner
        .bind_core(support::actions(), context_actions, None)
        .unwrap();
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("exit"))
        .expect("exit command")
        .handler
        .clone();

    command("ignored args".into(), harness.command_context())
        .await
        .expect("graceful shutdown");

    assert_eq!(shutdown_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn loop_registers_command_and_tool() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let loop_tool = tool(&extension, "loop");
    assert_eq!(loop_tool.name, "loop");
    assert_eq!(loop_tool.label, "Loop");
    assert_eq!(loop_tool.approval_required, Some(true));
    assert_eq!(
        loop_tool.description,
        "Start, stop, or inspect a recurring prompt injected into this Pi session."
    );
    assert_eq!(
        loop_tool.prompt_guidelines,
        Some(vec![
            JsString::from(
                "Use loop only when the user wants recurring follow-up prompts injected into the current session."
            ),
            JsString::from("Prefer action=status before changing an existing loop when unsure."),
            JsString::from("Use action=stop when the recurring prompts are no longer needed."),
        ])
    );
    assert_eq!(
        pi_js_compat::js_json::JsValue::from(loop_tool.parameters),
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": {
                    "anyOf": [
                        {"type": "string", "const": "start"},
                        {"type": "string", "const": "stop"},
                        {"type": "string", "const": "status"}
                    ]
                },
                "intervalSeconds": {
                    "type": "number",
                    "description": "Interval in seconds. Required for action=start."
                },
                "prompt": {
                    "type": "string",
                    "description": "Prompt to inject on every interval. Required for action=start."
                }
            }
        })
    );
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("loop"))
            .expect("loop command")
            .description
            .clone(),
        Some(JsString::from(
            "Inject a recurring prompt (/loop <interval> <prompt> | /loop status | /loop stop)."
        ))
    );
}

#[tokio::test(start_paused = true)]
async fn loop_command_injects_prompt_at_interval() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();

    command("10s check progress".to_owned().into(), harness.command_context())
        .await
        .expect("loop command");
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Loop started every 10s"), Some(NotifyType::Info)))
    );
    assert_eq!(harness.ui.editor_texts.lock().unwrap().as_slice(), [""]);
    assert!(harness.actions.messages.lock().unwrap().is_empty());
    tokio::task::yield_now().await;

    tokio::time::advance(std::time::Duration::from_millis(9_999)).await;
    tokio::task::yield_now().await;
    assert!(harness.actions.messages.lock().unwrap().is_empty());

    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, CustomMessageContent::Text("check progress".into()));
    assert_eq!(messages[0].custom_type, "loop");
    assert!(messages[0].display);
    let session_id = harness.context().session_manager().unwrap().get_session_id();
    assert_eq!(
        messages[0].details,
        Some(json!({"generation": 1, "sessionId": session_id}))
    );
    let options = harness.actions.message_options.lock().unwrap();
    assert_eq!(
        options[0].as_ref().and_then(|options| options.deliver_as),
        Some(MessageDelivery::FollowUp)
    );
    assert_eq!(options[0].as_ref().and_then(|options| options.trigger_turn), Some(true));
}

#[tokio::test(start_paused = true)]
async fn loop_command_stops_active_loop() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();

    command("5s check progress".to_owned().into(), harness.command_context())
        .await
        .expect("start");
    command("stop".to_owned().into(), harness.command_context())
        .await
        .expect("stop");
    tokio::time::advance(std::time::Duration::from_millis(5_000)).await;
    tokio::task::yield_now().await;

    assert!(harness.actions.messages.lock().unwrap().is_empty());
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Loop stopped"), Some(NotifyType::Info)))
    );
}

#[tokio::test(start_paused = true)]
async fn loop_tool_starts_and_stops_loop() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let loop_tool = tool(&extension, "loop");
    let ctx = harness.context();

    let start = (loop_tool.execute)(
        "loop-call".to_owned(),
        json!({"action": "start", "intervalSeconds": 3, "prompt": "continue"}),
        None,
        None,
        Some(ctx.clone()),
    )
    .await
    .expect("start");
    assert!(text(&start).contains("Loop started"));
    assert_eq!(
        start.details,
        Some(json!({"action": "start", "active": true, "intervalMs": 3000, "prompt": "continue"}))
    );

    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(3_000)).await;
    tokio::task::yield_now().await;
    assert_eq!(harness.actions.messages.lock().unwrap().len(), 1);

    let stop = (loop_tool.execute)("loop-call".to_owned(), json!({"action": "stop"}), None, None, Some(ctx))
        .await
        .expect("stop");
    assert_eq!(stop.details, Some(json!({"action": "stop", "active": false})));
    tokio::time::advance(std::time::Duration::from_millis(3_000)).await;
    tokio::task::yield_now().await;
    assert_eq!(harness.actions.messages.lock().unwrap().len(), 1);
}

/// A rejected start keeps the current loop, and its details say so (QA round 104).
#[tokio::test(start_paused = true)]
async fn rejected_loop_start_reports_the_loop_that_stays_active() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let loop_tool = tool(&extension, "loop");
    let ctx = harness.context();
    (loop_tool.execute)(
        "loop-call".to_owned(),
        json!({"action": "start", "intervalSeconds": 3, "prompt": "keep"}),
        None,
        None,
        Some(ctx.clone()),
    )
    .await
    .expect("start");

    for params in [
        json!({"action": "start", "intervalSeconds": 0, "prompt": "replace"}),
        json!({"action": "start", "intervalSeconds": 5}),
    ] {
        let rejected = (loop_tool.execute)("loop-call".to_owned(), params, None, None, Some(ctx.clone()))
            .await
            .expect("rejected start");
        assert_eq!(
            rejected.details,
            Some(json!({"action": "start", "active": true, "intervalMs": 3000, "prompt": "keep"}))
        );
    }

    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(3_000)).await;
    tokio::task::yield_now().await;
    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, CustomMessageContent::Text("keep".into()));
}

#[tokio::test(start_paused = true)]
async fn loop_shutdown_clears_timer() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();

    command("2s keep going".to_owned().into(), harness.command_context())
        .await
        .expect("start");
    let mut event = ExtensionEvent::SessionShutdown(SessionShutdownEvent {
        reason: pi_coding_agent::core::extensions::types::SessionShutdownReason::Quit,
        target_session_file: None,
        close_transcript: None,
    });
    harness.runner.emit(&mut event).await;
    tokio::time::advance(std::time::Duration::from_millis(2_000)).await;
    tokio::task::yield_now().await;

    assert!(harness.actions.messages.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn loop_command_preserves_prompt_spacing_and_newlines() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();
    let prompt = JsString::from("\n    Check exact  spacing\n  ");

    command(JsString::from("1s ") + &prompt, harness.command_context())
        .await
        .expect("start loop");
    tokio::time::advance(std::time::Duration::from_millis(1_000)).await;
    tokio::task::yield_now().await;

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, CustomMessageContent::Text(prompt));
}

#[tokio::test(start_paused = true)]
async fn loop_tool_preserves_prompt_spacing_and_newlines() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let loop_tool = tool(&extension, "loop");
    let prompt = JsString::from("  print(\"ready\")\n");
    let result = (loop_tool.execute)(
        "loop-call".to_owned(),
        json!({"action": "start", "intervalSeconds": 1, "prompt": prompt.clone()}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("start loop");
    assert_eq!(
        result.details.as_ref().expect("details")["prompt"].as_string(),
        Some(&prompt)
    );

    tokio::time::advance(std::time::Duration::from_millis(1_000)).await;
    tokio::task::yield_now().await;

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, CustomMessageContent::Text(prompt));
}

#[tokio::test(start_paused = true)]
async fn loop_rejects_intervals_above_node_timer_limit() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();

    command("720h review".into(), harness.command_context())
        .await
        .expect("invalid interval command");
    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from(
                "Usage: /loop <interval> <prompt> | /loop status | /loop stop (interval from 1s to 24.8 days)"
            ),
            Some(NotifyType::Error)
        ))
    );
    let result = (tool(&extension, "loop").execute)(
        "loop-call".to_owned(),
        json!({"action": "start", "intervalSeconds": 2_592_000, "prompt": "review"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("invalid interval tool result");
    assert_eq!(
        text(&result),
        "intervalSeconds must be from 1 to 2147483.647 (about 24.8 days)."
    );
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert!(harness.actions.messages.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn loop_command_reports_usage_and_missing_prompt() {
    let runtime = create_extension_runtime();
    let extension = load_loop(&runtime, "/repo").await;
    let harness = build_harness(extension.clone(), runtime.clone(), HarnessOptions::new("/repo")).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("loop"))
        .expect("loop command")
        .handler
        .clone();

    command("bogus".to_owned().into(), harness.command_context())
        .await
        .expect("usage");
    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from(
                "Usage: /loop <interval> <prompt> | /loop status | /loop stop (interval from 1s to 24.8 days)"
            ),
            Some(NotifyType::Error)
        ))
    );

    command("5s".to_owned().into(), harness.command_context())
        .await
        .expect("missing prompt");
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Loop prompt is required."), Some(NotifyType::Error)))
    );
}

#[tokio::test(start_paused = true)]
async fn fast_queries_current_mode_without_side_effects() {
    use pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier;
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, "/repo", &authority).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("fast"))
        .expect("fast command")
        .handler
        .clone();

    for (setter, tier, notification) in [
        ("off", None, "Fast mode: off"),
        ("on", Some(FastServiceTier::Priority), "Fast mode: on"),
        ("ultra", Some(FastServiceTier::Ultrafast), "Fast mode: ultra"),
    ] {
        *harness.model.lock().unwrap() = Some(test_model(true));
        command(setter.into(), harness.command_context())
            .await
            .expect("set mode");
        let entries = harness.actions.entries.lock().unwrap().clone();
        let statuses = harness.ui.status_calls.lock().unwrap().clone();
        let editor_count = harness.ui.editor_texts.lock().unwrap().len();
        for (args, model) in [("", Some(test_model(true))), (" \t\n", None)] {
            *harness.model.lock().unwrap() = model;
            command(args.into(), harness.command_context())
                .await
                .expect("query mode");
            assert_eq!(
                harness.ui.last_notification(),
                Some((notification.into(), Some(NotifyType::Info)))
            );
            assert_eq!(authority.service_tier(), tier);
            assert_eq!(*harness.actions.entries.lock().unwrap(), entries);
            assert_eq!(*harness.ui.status_calls.lock().unwrap(), statuses);
            assert!(harness.actions.messages.lock().unwrap().is_empty());
            assert!(harness.actions.user_messages.lock().unwrap().is_empty());
        }
        assert_eq!(&harness.ui.editor_texts.lock().unwrap()[editor_count..], ["", ""]);
    }
}

#[tokio::test(start_paused = true)]
async fn fast_persists_explicit_on_and_off() {
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, "/repo", &authority).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(false));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("fast"))
        .expect("fast command")
        .handler
        .clone();

    command("on".to_owned().into(), harness.command_context())
        .await
        .expect("on");
    command("off".to_owned().into(), harness.command_context())
        .await
        .expect("off");

    assert_eq!(
        harness.actions.entries.lock().unwrap().as_slice(),
        [
            (
                JsString::from("codex-fast-mode"),
                Some(json!({"serviceTier": "priority"}))
            ),
            (JsString::from("codex-fast-mode"), Some(json!({"serviceTier": null}))),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn fast_ultra_adds_service_tier_until_disabled() {
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, "/repo", &authority).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("fast"))
        .expect("fast command")
        .handler
        .clone();

    command("ultra".to_owned().into(), harness.command_context())
        .await
        .expect("ultra");
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Fast mode: ultra"), Some(NotifyType::Info)))
    );
    assert_eq!(harness.ui.status("codex-fast"), Some(JsString::from("fast ultra")));

    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!({"model": "test-model"}), test_model(true))
            .await,
        json!({"model": "test-model", "service_tier": "ultrafast"})
    );

    command("off".to_owned().into(), harness.command_context())
        .await
        .expect("off");
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!({"model": "test-model"}), test_model(true))
            .await,
        json!({"model": "test-model"})
    );
}

#[tokio::test(start_paused = true)]
async fn fast_rejects_unsupported_providers() {
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, "/repo", &authority).await;
    let mut options = HarnessOptions::new("/repo");
    let mut model = test_model(false);
    model.provider = "anthropic".to_owned();
    model.api = "anthropic-messages".to_owned();
    options.model = Some(model);
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("fast"))
        .expect("fast command")
        .handler
        .clone();

    command("on".to_owned().into(), harness.command_context())
        .await
        .expect("on");

    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from("Fast mode requires a Codex provider"),
            Some(NotifyType::Warning)
        ))
    );
    assert_eq!(harness.ui.status("codex-fast"), None);
}

#[tokio::test(start_paused = true)]
async fn fast_supports_custom_responses_relays_but_not_other_providers_or_apis() {
    for (provider, api, supported) in [
        ("proxy", "openai-completions", false),
        ("proxy", "openai-responses", true),
        ("openai", "openai-responses", false),
    ] {
        let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
        let runtime = create_extension_runtime();
        let extension = load_fast(&runtime, "/repo", &authority).await;
        let mut model = test_model(false);
        model.provider = provider.to_owned();
        model.api = api.to_owned();
        model.id = "gpt-6.2-sol".to_owned();
        let mut options = HarnessOptions::new("/repo");
        options.model = Some(model.clone());
        let harness = build_harness(extension.clone(), runtime, options).await;
        let command = extension
            .read()
            .commands
            .get(&JsString::from("fast"))
            .expect("fast command")
            .handler
            .clone();

        command("on".into(), harness.command_context())
            .await
            .expect("enable fast mode");
        if supported {
            assert_eq!(
                harness.ui.last_notification(),
                Some((JsString::from("Fast mode: on"), Some(NotifyType::Info)))
            );
            assert_eq!(
                harness
                    .runner
                    .emit_before_provider_request(json!({"model": "gpt-6.2-sol"}), model)
                    .await,
                json!({"model": "gpt-6.2-sol", "service_tier": "priority"})
            );
        } else {
            assert_eq!(
                harness.ui.last_notification(),
                Some((
                    JsString::from("Fast mode requires a Codex provider"),
                    Some(NotifyType::Warning)
                ))
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fast_skips_non_object_payload_without_losing_mode() {
    let authority = pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new();
    let runtime = create_extension_runtime();
    let extension = load_fast(&runtime, "/repo", &authority).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime.clone(), options).await;
    let command = extension
        .read()
        .commands
        .get(&pi_js_compat::js_json::JsString::from("fast"))
        .expect("fast command")
        .handler
        .clone();
    command("on".to_owned().into(), harness.command_context())
        .await
        .expect("on");

    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(json!("unexpected"), test_model(true))
            .await,
        json!("unexpected")
    );
    assert_eq!(
        harness.ui.last_notification(),
        Some((
            JsString::from("Fast mode skipped: provider payload is not an object"),
            Some(NotifyType::Warning)
        ))
    );
    assert_eq!(
        authority.service_tier(),
        Some(pi_coding_agent::bundled_extensions::codex_fast::FastServiceTier::Priority)
    );
}
