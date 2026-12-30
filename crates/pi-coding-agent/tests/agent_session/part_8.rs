use super::*;

/// Frozen `reason ? ... : ""`: an empty reviewer reason adds no `Reason:` line.
#[tokio::test]
async fn an_empty_ask_reason_adds_no_reason_line_to_the_approval_title() {
    use pi_coding_agent::core::extensions::types::{
        ApprovalReviewerResult, ExtensionContext, HandlerError, ToolCallEvent,
    };
    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let path = temp.path().join("reviewer.ts").display().to_string();
    let runtime = extension_support::runtime();
    let reviewer = extension_support::extension(&runtime, &cwd, &path, |api| {
        api.register_approval_reviewer(Arc::new(|_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ApprovalReviewerResult::Ask {
                    reason: Some(JsString::default()),
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ApprovalReviewerResult>, HandlerError>,
                >
        }))
        .unwrap();
    })
    .await;
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![reviewer],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Allow once"));
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui.clone() as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    let titles = ui.titles.lock().unwrap().clone();
    assert_eq!(titles, [JsString::from("Approve echo?\n{\n  \"text\": \"hello\"\n}")]);
    assert_eq!(*executed.lock().unwrap(), ["hello"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let other_path = temp.path().join("other.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let other_calls = Arc::clone(&calls);
    let delegation_path = authority_path.clone();
    let other = tool_approval_delegating_extension(&runtime, &cwd, &other_path, delegation_path, other_calls).await;
    let first_calls = Arc::clone(&calls);
    let second_calls = Arc::clone(&calls);
    let first_observed_inputs = Arc::clone(&observed_inputs);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&first_calls);
            let observed_inputs = Arc::clone(&first_observed_inputs);
            Box::pin(async move {
                calls.lock().unwrap().push("first".to_owned());
                observed_inputs
                    .lock()
                    .unwrap()
                    .push(event.input.get("text").cloned().unwrap_or(JsValue::Null));
                let mut input = event.input;
                input.insert(JsString::from("text"), JsValue::String("rewritten".into()));
                Ok(Some(ToolCallEventResult {
                    input: Some(input),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.on_tool_call(move |event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&second_calls);
            Box::pin(async move {
                calls.lock().unwrap().push("second".to_owned());
                assert_eq!(
                    event.input.get("text").and_then(JsValue::as_string),
                    Some(&JsString::from("rewritten"))
                );
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("never")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("never-ask-deny")));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![other, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(*calls.lock().unwrap(), ["first", "second"]);
    assert_eq!(*observed_inputs.lock().unwrap(), [JsValue::String("gated".into())]);
    assert_eq!(*executed.lock().unwrap(), ["rewritten"]);
    fixture.session.dispose();
}

fn register_authority_tool_call(api: &pi_coding_agent::core::extensions::ExtensionApi, throws: bool) {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
        Box::pin(async move {
            if throws {
                return Err(HandlerError::new("authority failed"));
            }
            Ok(Some(ToolCallEventResult {
                block: Some(false),
                ..Default::default()
            }))
        })
            as pi_coding_agent::core::extensions::BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>>
    })
    .unwrap();
}

async fn authority_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    authority_path: &str,
    scenario: &str,
) -> pi_coding_agent::core::extensions::Extension {
    let target_path = authority_path.to_owned();
    let target_registers = scenario == "conflicting-registrations";
    let target_has_handler = scenario != "empty";
    let target_throws = scenario == "throw";
    extension_support::extension(runtime, cwd, authority_path, move |api| {
        if target_registers {
            api.delegate_tool_approvals_to(target_path).unwrap();
        }
        if target_has_handler {
            register_authority_tool_call(api, target_throws);
        }
    })
    .await
}

#[tokio::test]
async fn tool_approval_authority_fails_closed_under_auto_approve() {
    for scenario in [
        "missing",
        "empty",
        "conflicting-paths",
        "conflicting-registrations",
        "throw",
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().to_str().unwrap().to_owned();
        let delegator_path = temp.path().join("delegator.ts").display().to_string();
        let authority_path = temp.path().join("authority.ts").display().to_string();
        let conflict_path = temp.path().join("conflict.ts").display().to_string();
        let runtime = extension_support::runtime();
        let registered_target = authority_path.clone();
        let conflicting_target = conflict_path;
        let conflict_paths = scenario == "conflicting-paths";
        let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
            api.delegate_tool_approvals_to(registered_target).unwrap();
            if conflict_paths {
                api.delegate_tool_approvals_to(conflicting_target).unwrap();
            }
        })
        .await;
        let mut extensions = vec![delegator];
        if scenario != "missing" {
            let authority = authority_extension(&runtime, &cwd, &authority_path, scenario).await;
            extensions.push(authority);
        }
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
        settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
        let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture = fixture_with_tool_approval_extensions(
            settings,
            FixtureOverrides {
                cwd: Some(cwd.into()),
                extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                    extensions,
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            },
            Arc::clone(&executed),
        )
        .await;
        set_tool_approval_responses(&fixture, "original");

        fixture
            .session
            .prompt("run", PromptOptions::default())
            .await
            .expect("prompt");

        let error = latest_tool_approval_error(&fixture.session);
        let expected = match scenario {
            "conflicting-paths" | "conflicting-registrations" => {
                "Invalid or conflicting tool approval authority registrations"
            }
            "throw" => "authority failed",
            _ => "Tool approval authority has no loaded tool_call handlers:",
        };
        assert!(error.contains(expected), "scenario={scenario}, error={error}");
        assert!(executed.lock().unwrap().is_empty(), "scenario={scenario}");
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn tool_approval_authority_denies_auto_approve_and_stops_later_handlers() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let delegator_path = temp.path().join("delegator.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let delegated_path = authority_path.clone();
    let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
        api.delegate_tool_approvals_to(delegated_path).unwrap();
    })
    .await;
    let later_called = Arc::new(AtomicBool::new(false));
    let later_called_by_handler = Arc::clone(&later_called);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ToolCallEventResult {
                    block: Some(true),
                    reason: Some("authority denied".into()),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let later_called = Arc::clone(&later_called_by_handler);
            Box::pin(async move {
                later_called.store(true, Ordering::SeqCst);
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![delegator, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    assert!(!later_called.load(Ordering::SeqCst));
    assert!(latest_tool_approval_error(&fixture.session).contains("authority denied"));
    fixture.session.dispose();
}

#[tokio::test]
async fn blocking_tool_gate_prevents_delegated_authority_dispatch() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let delegator_path = temp.path().join("delegator.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let delegated_path = authority_path.clone();
    let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
        api.delegate_tool_approvals_to(delegated_path).unwrap();
        api.register_tool_gate(Arc::new(|_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ToolCallEventResult {
                    block: Some(true),
                    reason: Some("gate denied".into()),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        }))
        .unwrap();
    })
    .await;
    let authority_called = Arc::new(AtomicBool::new(false));
    let authority_called_by_handler = Arc::clone(&authority_called);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let authority_called = Arc::clone(&authority_called_by_handler);
            Box::pin(async move {
                authority_called.store(true, Ordering::SeqCst);
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![delegator, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    assert!(!authority_called.load(Ordering::SeqCst));
    assert!(latest_tool_approval_error(&fixture.session).contains("gate denied"));
    fixture.session.dispose();
}

#[tokio::test]
async fn no_approval_authority_preserves_never_and_auto_approve_policies() {
    for (policy, preset, expected_text) in [
        ("never", "never-ask-deny", None),
        ("auto-approve", "auto-approve", Some("original")),
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().to_str().unwrap().to_owned();
        let runtime = extension_support::runtime();
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!(policy)));
        settings.insert(JsString::from("approvalPreset"), JsValue::from(json!(preset)));
        let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture = fixture_with_tool_approval_extensions(
            settings,
            FixtureOverrides {
                cwd: Some(cwd.into()),
                extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                    extensions: Vec::new(),
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            },
            Arc::clone(&executed),
        )
        .await;
        set_tool_approval_responses(&fixture, "original");

        fixture
            .session
            .prompt("run", PromptOptions::default())
            .await
            .expect("prompt");

        assert_eq!(
            *executed.lock().unwrap(),
            expected_text.into_iter().map(JsString::from).collect::<Vec<_>>(),
            "policy={policy}"
        );
        fixture.session.dispose();
    }
}

/// A settings file that names only `approvalPreset` (no `approvalPolicy`) applies that preset's
/// policy: `never-ask-deny` blocks the call instead of letting it run unreviewed.
#[tokio::test]
async fn approval_preset_without_a_policy_applies_the_preset_policy() {
    for (preset, expected_text) in [("never-ask-deny", None), ("auto-approve", Some("original"))] {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().to_str().unwrap().to_owned();
        let runtime = extension_support::runtime();
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(JsString::from("approvalPreset"), JsValue::from(json!(preset)));
        let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture = fixture_with_tool_approval_extensions(
            settings,
            FixtureOverrides {
                cwd: Some(cwd.into()),
                extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                    extensions: Vec::new(),
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            },
            Arc::clone(&executed),
        )
        .await;
        set_tool_approval_responses(&fixture, "original");

        fixture
            .session
            .prompt("run", PromptOptions::default())
            .await
            .expect("prompt");

        assert_eq!(
            *executed.lock().unwrap(),
            expected_text.into_iter().map(JsString::from).collect::<Vec<_>>(),
            "preset={preset}"
        );
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_restarts_for_each_model_request() {
    let first_started = Arc::new(tokio::sync::Notify::new());
    let second_started = Arc::new(tokio::sync::Notify::new());
    let respond_after = |response: pi_ai::types::AssistantMessage, started: Arc<tokio::sync::Notify>| {
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let response = response.clone();
            let started = Arc::clone(&started);
            Box::pin(async move {
                started.notify_one();
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                Ok(response)
            })
        }))
    };
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            no_supervisor: Some(true),
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    store_goal(&fixture, r#"{"objective":"finish"}"#);
    fixture.faux.set_responses(vec![
        respond_after(
            faux_assistant_message(
                "First response without an end_turn call",
                FauxAssistantMessageOptions::default(),
            ),
            Arc::clone(&first_started),
        ),
        respond_after(retry_completion_response(), Arc::clone(&second_started)),
        retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let handle = tokio::spawn(async move { session.prompt("Finish the work", PromptOptions::default()).await });

    first_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(600)).await;
    tokio::task::yield_now().await;
    second_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(600)).await;

    handle
        .await
        .expect("prompt task")
        .expect("the second model request gets a fresh thinking deadline");
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_caps_main_session_thinking_but_not_tools() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = fixture_with_multi_agent(
        Default::default(),
        vec![Arc::new(GatedTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })],
        Some(vec!["slow".to_owned()]),
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        tool_call_response("slow", json!({}), "call-1"),
        pending_response(),
        pending_response(),
    ]);
    let session = fixture.session.clone();
    let mut handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert!(!handle.is_finished(), "tool execution must not be capped");

    release.notify_one();
    drive_until_finished(&mut handle).await;
    let error = handle
        .await
        .expect("prompt task")
        .expect_err("thinking deadline must abort the run");
    assert_eq!(error.message(), "Main session thinking phase exceeded 20 minutes");
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_reports_the_child_subject() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-21T00:00:00.000Z".into()))),
    }));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent: Some((store, "child-agent".to_owned())),
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![pending_response(), pending_response()]);
    let session = fixture.session.clone();
    let mut handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    drive_until_finished(&mut handle).await;
    let error = handle
        .await
        .expect("prompt task")
        .expect_err("thinking deadline must abort the run");
    assert_eq!(error.message(), "Child agent thinking phase exceeded 20 minutes");
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_skips_observer_sessions() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent_runtime_role: Some(MultiAgentRuntimeRole::Observer),
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![pending_response()]);
    let session = fixture.session.clone();
    let handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    for _ in 0..10 {
        tokio::time::advance(std::time::Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
    }
    assert!(!handle.is_finished(), "observer thinking must not be capped");
    fixture.session.abort().await.expect("abort");
    handle
        .await
        .expect("prompt task")
        .expect("observer run settles without a thinking timeout");
    let aborted = fixture
        .session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| message.as_assistant().cloned())
        .expect("assistant message");
    assert_eq!(aborted.stop_reason, pi_ai::types::StopReason::Aborted);
}
