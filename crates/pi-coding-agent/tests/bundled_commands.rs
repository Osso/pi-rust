//! Behavioral tests for the bundled `loop`, `codex-fast`, and `effort` extensions.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_js_compat::js_json::JsString;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use bundled::{Harness, HarnessOptions, test_model};
use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{
    CustomMessageContent, ExtensionEvent, MessageDelivery, NotifyType, SessionShutdownEvent, SessionStartEvent,
    SessionStartReason, SessionTreeEvent, ThinkingLevelSelectEvent,
};
use pi_coding_agent::core::extensions::{Extension, ExtensionRuntime, create_extension_runtime};
use pi_coding_agent::core::system_prompt::BuildSystemPromptOptions;
use pi_js_compat::js_json as json;

async fn load_exit(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:exit-command>", |pi| {
        pi_coding_agent::bundled_extensions::exit_command::exit_command_extension(pi).expect("exit command")
    })
    .await
}

async fn load_loop(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:loop>", |pi| {
        pi_coding_agent::bundled_extensions::r#loop::loop_extension(pi).expect("loop extension")
    })
    .await
}

async fn load_fast(
    runtime: &ExtensionRuntime,
    cwd: &str,
    authority: &pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority,
) -> Extension {
    let options = pi_coding_agent::bundled_extensions::codex_fast::CodexFastOptions {
        authority: authority.clone(),
    };
    support::extension(runtime, cwd, "<first-party:codex-fast>", move |pi| {
        pi_coding_agent::bundled_extensions::codex_fast::codex_fast_extension(pi, &options)
            .expect("codex-fast extension")
    })
    .await
}

async fn load_effort(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:effort>", |pi| {
        pi_coding_agent::bundled_extensions::effort::effort_extension(pi).expect("effort extension")
    })
    .await
}

async fn build_harness(extension: Extension, runtime: ExtensionRuntime, options: HarnessOptions) -> Harness {
    Harness::new(vec![extension], runtime, options).await
}

fn tool(extension: &Extension, name: &str) -> pi_coding_agent::core::extensions::types::ToolDefinition {
    extension.read().tools.get(name).expect("tool").definition.clone()
}

fn text(result: &pi_agent_core::AgentToolResult) -> JsString {
    let TextOrImageContent::Text(text) = &result.content[0] else {
        panic!("text result");
    };
    text.text.clone()
}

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

struct ViewedThinkingTarget {
    model: pi_ai::types::Model,
    level: std::sync::Mutex<ThinkingLevel>,
    registry: Arc<pi_coding_agent::core::model_registry::ModelRegistry>,
}

impl pi_coding_agent::core::extensions::types::SessionMutationTarget for ViewedThinkingTarget {
    fn model(&self) -> Option<pi_ai::types::Model> {
        Some(self.model.clone())
    }

    fn thinking_level(&self) -> ThinkingLevel {
        *self.level.lock().unwrap()
    }

    fn set_model(
        &self,
        _model: pi_ai::types::Model,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<bool, pi_coding_agent::core::extensions::types::HandlerError>,
    > {
        Box::pin(async { Ok(false) })
    }

    fn set_thinking_level(
        &self,
        level: ThinkingLevel,
    ) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
        *self.level.lock().unwrap() = level;
        Ok(())
    }
}

impl pi_coding_agent::core::extensions::types::ViewedSessionMutationTarget for ViewedThinkingTarget {
    fn cycle_model(
        &self,
        _direction: pi_coding_agent::core::agent_session::CycleDirection,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<
            Option<pi_coding_agent::core::agent_session::ModelCycleResult>,
            pi_coding_agent::core::extensions::types::HandlerError,
        >,
    > {
        Box::pin(async { Ok(None) })
    }

    fn cycle_thinking_level(
        &self,
    ) -> Result<Option<ThinkingLevel>, pi_coding_agent::core::extensions::types::HandlerError> {
        Ok(None)
    }

    fn set_model_with_thinking_level(
        &self,
        _model: pi_ai::types::Model,
        _thinking_level: Option<ThinkingLevel>,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<bool, pi_coding_agent::core::extensions::types::HandlerError>,
    > {
        Box::pin(async { Ok(false) })
    }

    fn model_registry(&self) -> Arc<pi_coding_agent::core::model_registry::ModelRegistry> {
        Arc::clone(&self.registry)
    }

    fn scoped_models(&self) -> Vec<pi_coding_agent::core::model_resolver::ScopedModel> {
        Vec::new()
    }
}

#[tokio::test(start_paused = true)]
async fn effort_uses_owner_thinking_level_when_command_targets_a_viewed_child() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime, options).await;
    let concrete_target = Arc::new(ViewedThinkingTarget {
        model: test_model(true),
        level: std::sync::Mutex::new(ThinkingLevel::High),
        registry: support::model_registry().await,
    });
    let target: Arc<dyn pi_coding_agent::core::extensions::types::ViewedSessionMutationTarget> =
        concrete_target.clone();
    let resolver: pi_coding_agent::core::extensions::types::ViewedSessionMutationTargetResolver = {
        let target = Arc::clone(&target);
        Arc::new(move || Ok(Some(Arc::clone(&target))))
    };
    let viewed_context = pi_coding_agent::core::extensions::ExtensionCommandContext {
        context: harness
            .command_context()
            .context
            .with_viewed_session_mutation_target(resolver),
    };
    let multi_agent = extension
        .read()
        .commands
        .get(&JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();
    let effort = extension
        .read()
        .commands
        .get(&JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    multi_agent("disabled".into(), viewed_context.clone())
        .await
        .expect("disable main delegation");
    harness.actions.entries.lock().unwrap().clear();
    effort("ultra".into(), viewed_context.clone())
        .await
        .expect("set viewed child's effort");

    assert_eq!(target.thinking_level(), ThinkingLevel::Ultra);
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Off);
    assert!(harness.actions.entries.lock().unwrap().is_empty());
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Effort: ultra"), Some(NotifyType::Info)))
    );

    *concrete_target.level.lock().unwrap() = ThinkingLevel::Ultra;
    *harness.thinking.lock().unwrap() = ThinkingLevel::High;
    multi_agent("disabled".into(), viewed_context)
        .await
        .expect("disable mode while viewing child");
    assert_eq!(target.thinking_level(), ThinkingLevel::Ultra);
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::High);
}
