use super::*;

#[tokio::test(start_paused = true)]
async fn a_failed_completion_review_is_not_shown_as_a_rejected_report() {
    let harness = harness(
        "completion-review-error",
        GoalSupervisorResponse::Error {
            display_id: None,
            reason: "Supervisor startup failed: no supervisor configured".into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    harness.run_agent_start().await;
    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "Parser shipped and tested."}))
        .await;

    assert_eq!(
        text_of(&result),
        "Goal review failed: Supervisor startup failed: no supervisor configured"
    );
    {
        let records = harness.records.lock().unwrap();
        let (_, status) = records
            .entries
            .iter()
            .rev()
            .find(|(kind, _)| kind == "supervisor-status")
            .expect("completion review status");
        assert_eq!(
            status.as_ref().unwrap()["message"],
            json!(
                "Goal review failed: Supervisor startup failed: no supervisor configured\n\nSubmitted report:\nParser shipped and tested."
            )
        );
    }

    harness.idle.store(true, Ordering::SeqCst);
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(5 * 60)).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    let reviews = harness.review_payloads.lock().unwrap();
    assert_eq!(reviews.len(), 2, "the failed review is tried again");
    assert_eq!(reviews[1].1["completionReport"], json!("Parser shipped and tested."));
}

/// Completes the goal and runs `during_review` while its completion review is in progress.
async fn complete_with_interruption(harness: &Harness, during_review: impl Future<Output = ()>) -> JsString {
    let gate = harness.review_gate.lock().await;
    let interruption = async {
        while harness.review_payloads.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        during_review.await;
        drop(gate);
    };
    let complete = harness.run_tool(json!({"action": "complete", "completionReport": "Parser shipped."}));
    let (result, ()) = tokio::join!(complete, interruption);
    text_of(&result)
}

#[tokio::test]
async fn a_completion_interrupted_by_input_says_to_complete_again() {
    let harness = harness(
        "completion-review-input",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    let text = complete_with_interruption(&harness, async {
        harness.run_input("Also check the docs").await;
    })
    .await;
    assert_eq!(
        text,
        "Completion not recorded: new input arrived or the review was canceled before it finished. The goal did not change and is still active. Handle any new input, then call manage_goal with action complete again if the goal is still achieved."
    );
    assert!(harness.stored_goal().unwrap().completed_at.is_none());

    let retried = harness
        .run_tool(json!({"action": "complete", "completionReport": "Parser and docs shipped."}))
        .await;
    assert_eq!(text_of(&retried), "Goal marked complete: Parser and docs shipped.");
}

#[tokio::test]
async fn a_completion_of_a_goal_replaced_during_review_says_the_goal_changed() {
    let harness = harness(
        "completion-review-replaced",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    let text = complete_with_interruption(&harness, async {
        harness.run_command("set Ship the lexer").await;
    })
    .await;
    assert_eq!(
        text,
        "Completion not recorded: the goal changed during the review. Call manage_goal with action status to see the current goal."
    );
    let goal = harness.stored_goal().unwrap();
    assert_eq!(goal.objective, "Ship the lexer");
    assert!(goal.completed_at.is_none());
}

#[tokio::test]
async fn completion_pause_does_not_suppress_review_for_a_replacement_goal() {
    let harness = harness(
        "completion-pause-replacement",
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "The user must approve deployment.".into(),
        },
    )
    .await;
    harness.run_command("set Deploy the release").await;
    harness.run_agent_start().await;
    harness
        .run_tool(json!({"action": "complete", "completionReport": "Ready to deploy."}))
        .await;
    harness.run_command("set Run the standalone tests").await;
    harness.idle.store(true, Ordering::SeqCst);

    harness
        .run_agent_end(vec![assistant_message("tests finished", "stop")])
        .await;

    let payloads = harness.review_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2);
    assert_eq!(payloads[0].0, "goal_completion_review");
    assert_eq!(payloads[0].1["objective"], json!("Deploy the release"));
    assert_eq!(payloads[1].0, "goal_idle_review");
    assert_eq!(payloads[1].1["objective"], json!("Run the standalone tests"));
}

#[tokio::test]
async fn review_evidence_accumulates_and_is_sent_to_completion_review() {
    let harness = harness(
        "evidence",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    *harness.listed_agents.lock().unwrap() = vec![json!({
        "id": "agent_7",
        "displayName": "fix-footer",
        "agentType": "implement",
        "lifecycle": "running"
    })];
    harness.run_command("set Ship it").await;
    harness.run_input("hello").await;
    harness.run_end_turn("step done", false).await;
    harness.run_end_turn("failed", true).await;

    let goal = harness.stored_goal().unwrap();
    let evidence = goal.review_evidence.unwrap();
    assert_eq!(evidence.len(), 2);
    assert_eq!(
        evidence[0],
        pi_coding_agent::bundled_extensions::goal::goal_types::GoalReviewEvidenceEvent::User {
            text: "hello".to_owned().into()
        }
    );
    assert_eq!(
        evidence[1],
        pi_coding_agent::bundled_extensions::goal::goal_types::GoalReviewEvidenceEvent::EndTurn {
            reason: "step done".to_owned().into()
        }
    );

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "done"}))
        .await;
    assert_eq!(text_of(&result), "Goal marked complete: done");
    let payloads = harness.review_payloads.lock().unwrap();
    let (kind, payload) = payloads.last().unwrap();
    assert_eq!(kind, "goal_completion_review");
    assert_eq!(payload["objective"], pi_js_compat::js_json!("Ship it"));
    assert_eq!(payload["completionReport"], pi_js_compat::js_json!("done"));
    assert_eq!(
        payload["conversationEvents"][0]["text"],
        pi_js_compat::js_json!("hello")
    );
    assert_eq!(
        payload["conversationEvents"][1]["reason"],
        pi_js_compat::js_json!("step done")
    );
    let keys: Vec<String> = payload
        .as_object()
        .unwrap()
        .keys()
        .map(pi_js_compat::js_json::JsString::to_utf8_lossy)
        .collect();
    assert_eq!(
        keys[keys.len() - 3..],
        ["userMessages", "activeAgents", "conversationEvents"],
        "frozen spread order"
    );
    drop(payloads);

    let goal = harness.stored_goal().unwrap();
    assert!(goal.review_evidence.is_none());
}

#[tokio::test]
async fn status_and_clear_report_and_remove_the_goal() {
    let harness = harness(
        "status-clear",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.run_command("").await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Goal: Ship it".into(), Some(NotifyType::Info))
    );
    harness.run_command("clear").await;
    assert!(harness.stored_goal().is_none());
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Goal cleared".into(), Some(NotifyType::Info))
    );
    harness.run_command("clear").await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("No active goal".into(), Some(NotifyType::Info))
    );
}

#[tokio::test]
async fn session_start_restores_running_goal_and_requests_continuation() {
    let harness = harness(
        "session-start",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Active goal: Ship it".into(), Some(NotifyType::Info))
    );
    let _ = (&harness.idle, &harness.pending, &harness.active_agents);
}

#[tokio::test]
async fn goal_reviews_include_active_agents_and_report_listing_errors() {
    let harness = harness(
        "active-agent-evidence",
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "checked".into(),
        },
    )
    .await;
    *harness.listed_agents.lock().unwrap() = vec![
        json!({
            "id": "agent_7",
            "displayName": "fix-footer",
            "agentType": "implement",
            "lifecycle": "running"
        }),
        json!({
            "id": "agent_3",
            "displayName": "old-probe",
            "agentType": "implement",
            "lifecycle": "completed"
        }),
    ];
    harness.run_command("set wait for footer fix").await;
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;

    let active_agents = harness.review_payloads.lock().unwrap().last().unwrap().1["activeAgents"].clone();
    assert_eq!(
        active_agents,
        json!([{
            "id": "agent_7",
            "name": "fix-footer",
            "type": "implement",
            "lifecycle": "running"
        }])
    );

    *harness.list_agents_error.lock().unwrap() = Some("store locked".to_owned());
    harness.run_command("resume").await;
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;

    let payloads = harness.review_payloads.lock().unwrap();
    let failed_payload = &payloads.last().unwrap().1;
    assert_eq!(failed_payload["activeAgentsError"], json!("store locked"));
    assert!(failed_payload.get("activeAgents").is_none());
}

#[tokio::test]
async fn empty_wait_after_continuation_schedules_review_without_another_supervisor_call() {
    let harness = harness(
        "empty-wait",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "unfinished".into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    *harness.active_agents.lock().unwrap() = 0.0;
    harness.run_agent_end(vec![assistant_message("working", "stop")]).await;
    let reviews = harness.review_payloads.lock().unwrap().len();
    let tool = |name: &str, content: Value| {
        pi_js_compat::js_json::from_value(&json!({
            "role":"toolResult", "toolCallId": name, "toolName": name, "content": content,
            "details": {}, "isError": false, "timestamp": 2
        }))
        .unwrap()
    };
    let prompt = pi_js_compat::js_json::from_value(
        &json!({"role":"custom","customType":"supervisor","content":"continue","timestamp":1}),
    )
    .unwrap();
    harness
        .run_agent_end(vec![
            prompt,
            tool("wait_agent", json!([])),
            assistant_message("waiting", "stop"),
            tool("end_turn", json!([])),
        ])
        .await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), reviews);
    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(1.0));
    assert!(harness.records.lock().unwrap().entries.iter().any(|(kind,data)| kind == "supervisor-status" && data.as_ref().is_some_and(|v| v["reviewAt"].is_string())));
    harness
        .run_agent_end(vec![
            tool("wait_agent", json!([{"type":"text","text":"message"}])),
            assistant_message("received", "stop"),
        ])
        .await;
    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(2.0));
}

#[tokio::test]
async fn idle_review_with_wait_schedules_a_fifty_five_minute_review_status() {
    let harness = harness(
        "wait",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "agents running".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    *harness.active_agents.lock().unwrap() = 0.0;
    harness
        .run_agent_end(vec![assistant_message("still working", "stop")])
        .await;
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.call_tools,
        vec![
            ("list_agents".to_owned(), json!({"parentId": "main"})),
            ("list_agents".to_owned(), json!({"parentId": "main"})),
        ]
    );
    let statuses: Vec<_> = records
        .entries
        .iter()
        .filter(|(custom_type, _)| custom_type == "supervisor-status")
        .collect();
    assert!(!statuses.is_empty());
    let (_, data) = statuses.last().unwrap();
    assert_eq!(
        data.as_ref().unwrap()["message"],
        pi_js_compat::js_json!("Waiting: agents running")
    );
    assert!(data.as_ref().unwrap()["reviewAt"].is_string());
}

#[tokio::test]
async fn emits_abort_and_error_skips_without_reviewing() {
    let harness = harness(
        "abort",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    let before = harness.review_payloads.lock().unwrap().len();
    harness.run_agent_end(vec![assistant_message("", "aborted")]).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), before);
    let records = harness.records.lock().unwrap();
    assert!(records.entries.iter().any(|(custom_type, data)| {
        custom_type == "supervisor-status"
            && data.as_ref().unwrap()["message"]
                == pi_js_compat::js_json!("Goal continuation skipped: the model turn was aborted.")
    }));
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_waits_for_reported_delay_then_continues() {
    let harness = retry_harness("provider-retry-delay").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", Some(240_000.0))])
        .await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider limited or unavailable; retrying in 4m 0s",
    );
    advance_retry_seconds(239).await;
    assert_retry_count(&harness, 0);
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 1);
    assert_eq!(
        harness.records.lock().unwrap().user_messages[0],
        UserMessageContent::Text(GENERIC_GOAL_CONTINUATION.into())
    );
    assert!(harness.review_payloads.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_doubles_to_cap_across_continuation_turns() {
    let harness = retry_harness("provider-retry-backoff").await;
    for (index, delay) in [30, 60, 120, 240, 480, 960, 1800, 1800].into_iter().enumerate() {
        harness
            .run_agent_end(vec![provider_error("503 overloaded_error", None)])
            .await;
        advance_retry_seconds(delay - 1).await;
        assert_retry_count(&harness, index);
        advance_retry_seconds(1).await;
        assert_retry_count(&harness, index + 1);
        harness
            .runner
            .emit_input(&GENERIC_GOAL_CONTINUATION.into(), None, InputSource::Extension, None)
            .await;
        harness
            .runner
            .emit_before_agent_start(
                &GENERIC_GOAL_CONTINUATION.into(),
                None,
                InputSource::Interactive,
                &"system".into(),
                pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
            )
            .await;
        harness.run_agent_start().await;
        harness.idle.store(true, Ordering::SeqCst);
    }
    harness.run_agent_end(vec![assistant_message("worked", "stop")]).await;
    // A successful turn clears the backoff without replacing the active goal.
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.records.lock().unwrap().user_messages.clear();
    harness
        .run_agent_end(vec![provider_error("503 overloaded_error", None)])
        .await;
    advance_retry_seconds(29).await;
    assert_retry_count(&harness, 0);
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 1);
}

#[tokio::test]
async fn session_goal_reports_permanent_provider_error_when_retry_disabled() {
    use pi_ai::providers::faux::{
        FauxAssistantMessageOptions, RegisterFauxProviderOptions, faux_assistant_message, faux_provider,
    };
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::bundled_extensions::goal::goal_state::{create_goal, save_goal};
    use pi_coding_agent::core::agent_session::PromptOptions;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::KnownSessionEntry;
    use pi_coding_agent::core::settings_manager::SettingsManager;
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let cwd: JsString = directory.path().to_str().unwrap().into();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let registry = ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory([(
        "faux",
        serde_json::json!({"type":"api_key","key":"test-key"}),
    )]))
    .unwrap();
    crate::shared_scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    let settings = SettingsManager::in_memory(
        serde_json::from_value(serde_json::json!({"retry":{"enabled":false}})).unwrap(),
        Default::default(),
    );
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: faux.get_model(None),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: Some("<inline:goal-error-status>".into()),
            factory: goal_extension_factory(GoalExtensionOptions::default()),
        }],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.bind_extensions(Default::default()).await.unwrap();
    let context = session.extension_runner().create_context();
    save_goal(
        &context.session_manager().unwrap(),
        &create_goal("Ship it".into(), &cwd),
    )
    .unwrap();
    let error = "400: invalid request";
    faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Error),
                error_message: Some(error.into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    session
        .prompt("Work on the goal", PromptOptions::default())
        .await
        .unwrap();
    let messages = session.messages();
    let Some(pi_agent_core::agent::AgentMessage::Assistant(reply)) = messages.last() else {
        panic!("expected the provider error assistant message");
    };
    assert_eq!(reply.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(reply.error_message.as_ref(), Some(&error.into()));
    let expected = json!("Goal continuation skipped: the model turn ended with an error.");
    let has_skip_status = || {
        session.session_manager().get_entries().iter().any(|entry| {
            let known = entry.known();
            let Some(KnownSessionEntry::Custom(custom)) = known.as_deref() else {
                return false;
            };
            custom.custom_type == "supervisor-status"
                && custom.data.as_ref().is_some_and(|data| data["message"] == expected)
        })
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        while !has_skip_status() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("goal skip status appears after permanent provider error with retry disabled");
    session.dispose();
}

/// The review lists the child agents with this tool, also between two turns of the model.
fn list_agents_extension() -> pi_coding_agent::core::extensions::ExtensionFactory {
    Arc::new(|api| {
        api.register_tool(pi_coding_agent::core::extensions::types::ToolDefinition {
            name: "list_agents".into(),
            label: "List agents".into(),
            description: "List agents".into(),
            prompt_snippet: None,
            prompt_guidelines: None,
            approval_required: None,
            approval_kind: None,
            parameters: serde_json::json!({"type":"object","properties":{"parentId":{"type":"string"}}}),
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute: Arc::new(|_, _, _, _, _| {
                let mut result = AgentToolResult::text("[]");
                result.details = Some(json!({"agents": []}));
                Box::pin(async move { Ok(result) })
            }),
            render_call: None,
            render_result: None,
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    })
}

/// Answers `continue` to the first reviews, then pauses. Records each payload.
fn continue_until_review(
    last: usize,
    payloads: &Arc<Mutex<Vec<pi_js_compat::js_json::JsObject>>>,
) -> GoalSupervisorReview {
    let payloads = Arc::clone(payloads);
    Arc::new(move |input| {
        let mut payloads = payloads.lock().unwrap();
        payloads.push(input.payload.clone());
        let decision = if payloads.len() < last {
            GoalSupervisorResponse::Continue {
                display_id: None,
                instructions: GENERIC_GOAL_CONTINUATION.into(),
                reason: "work remains".into(),
            }
        } else {
            GoalSupervisorResponse::Pause {
                display_id: None,
                reason: "test ends".into(),
            }
        };
        Box::pin(async move { Ok(decision) })
    })
}

fn supervisor_messages(session: &pi_coding_agent::core::agent_session::AgentSession) -> Vec<String> {
    let messages = session.messages();
    let supervisor = messages.iter().filter_map(|message| match message {
        pi_agent_core::agent::AgentMessage::Custom(custom) if custom["customType"] == json!("supervisor") => {
            Some(custom["content"].as_string()?.to_utf8_lossy())
        }
        _ => None,
    });
    supervisor.collect()
}

/// Vermintide Reference, 2026-12-22: 54 identical continues in seven minutes, then a pause.
/// Pi Rust, 2026-12-31: the `list_agents` call of the review itself counted as work.
#[tokio::test]
async fn a_continue_that_produced_no_work_is_not_repeated() {
    use pi_ai::providers::faux::{
        FauxAssistantMessageOptions, RegisterFauxProviderOptions, faux_assistant_message, faux_provider, faux_text,
        faux_tool_call,
    };
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::bundled_extensions::goal::goal_state::{create_goal, save_goal};
    use pi_coding_agent::core::agent_session::PromptOptions;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let cwd: JsString = directory.path().to_str().unwrap().into();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let registry = ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory([(
        "faux",
        serde_json::json!({"type":"api_key","key":"test-key"}),
    )]))
    .unwrap();
    crate::shared_scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    let payloads = Arc::new(Mutex::new(Vec::new()));
    let goal = goal_extension_factory(GoalExtensionOptions {
        review_goal: Some(continue_until_review(5, &payloads)),
    });
    let inline = |path: &str, factory| InlineExtension::Factory {
        extension_path: Some(path.into()),
        factory,
    };
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: faux.get_model(None),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        extension_factories: vec![
            inline("<inline:goal>", goal),
            inline("<inline:agents>", list_agents_extension()),
        ],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.bind_extensions(Default::default()).await.unwrap();
    let context = session.extension_runner().create_context();
    save_goal(
        &context.session_manager().unwrap(),
        &create_goal("Ship it".into(), &cwd),
    )
    .unwrap();

    let call = |name: &str, arguments: Value| faux_tool_call(name, arguments.as_object().unwrap().clone(), None);
    let reply = |content| faux_assistant_message(content, FauxAssistantMessageOptions::default()).into();
    let end_turn = || call("end_turn", json!({"reason": "Everything waits."}));
    faux.set_responses(vec![
        reply(vec![faux_text("Everything waits."), end_turn()]),
        reply(vec![end_turn()]),
        reply(vec![end_turn()]),
        reply(vec![call("ls", json!({"path": "."}))]),
        reply(vec![end_turn()]),
        reply(vec![end_turn()]),
    ]);
    session
        .prompt("Work on the goal", PromptOptions::default())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while payloads.lock().unwrap().len() < 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("five reviews");

    let sent = supervisor_messages(&session);
    let expected = [
        GENERIC_GOAL_CONTINUATION,
        "1 time(s)",
        "2 time(s)",
        GENERIC_GOAL_CONTINUATION,
    ];
    assert_eq!(sent.len(), expected.len(), "{sent:#?}");
    for (sent_text, expected) in sent.iter().zip(expected) {
        assert!(sent_text.contains(expected), "{expected}: {sent:#?}");
    }
    let idle_turns: Vec<_> = payloads
        .lock()
        .unwrap()
        .iter()
        .map(|payload| payload.get("unansweredContinue").map(|sent| sent["idleTurns"].clone()))
        .collect();
    assert_eq!(idle_turns, [None, Some(json!(1)), Some(json!(2)), None, Some(json!(1))]);
    session.dispose();
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_permanent_error_still_skips() {
    for error in ["401 invalid_api_key", "402 insufficient_quota: your balance is empty"] {
        let harness = retry_harness("provider-retry-permanent").await;
        harness.run_agent_end(vec![provider_error(error, None)]).await;
        advance_retry_seconds(1).await;
        assert_retry_status(
            &harness,
            "Goal continuation skipped: the model turn ended with an error.",
        );
        advance_retry_seconds(1800).await;
        assert_retry_count(&harness, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn goal_waits_for_the_stated_reset_of_a_usage_limit() {
    let harness = retry_harness("provider-retry-usage-limit").await;
    harness
        .run_agent_end(vec![provider_error(
            "You have hit your ChatGPT usage limit (pro plan). Try again in ~95 min.",
            None,
        )])
        .await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider limited or unavailable; retrying in 95m 0s",
    );
    advance_retry_seconds(95 * 60 - 1).await;
    assert_retry_count(&harness, 0);
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 1);
}

#[tokio::test(start_paused = true)]
async fn goal_continues_after_a_lost_provider_connection() {
    let harness = retry_harness("provider-retry-connection").await;
    harness
        .run_agent_end(vec![provider_error(
            "Connection error.: connect ECONNREFUSED 192.0.2.1:8317",
            None,
        )])
        .await;
    advance_retry_seconds(1).await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider limited or unavailable; retrying in 0m 30s",
    );
    assert_retry_count(&harness, 0);
    advance_retry_seconds(31).await;
    assert_retry_count(&harness, 1);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_user_input_cancels_wait() {
    let harness = retry_harness("provider-retry-input").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", None)])
        .await;
    advance_retry_seconds(1).await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider limited or unavailable; retrying in 0m 30s",
    );
    harness.run_input("Change of plan").await;
    advance_retry_seconds(60).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_cooldown_text_and_escape() {
    let harness = retry_harness("provider-retry-cooldown").await;
    harness
        .run_agent_end(vec![provider_error(
            "auth_unavailable: no account available (reset after 5m)",
            None,
        )])
        .await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider limited or unavailable; retrying in 5m 0s",
    );
    advance_retry_seconds(299).await;
    assert_retry_count(&harness, 0);
    let cancel = harness
        .retry_cancellation
        .lock()
        .unwrap()
        .take()
        .expect("Escape cancellation registered");
    cancel();
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_pending_messages_cancel_wait() {
    let harness = retry_harness("provider-retry-pending").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", None)])
        .await;
    advance_retry_seconds(1).await;
    harness.pending.store(true, Ordering::SeqCst);
    advance_retry_seconds(29).await;
    harness.pending.store(false, Ordering::SeqCst);
    advance_retry_seconds(1800).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test]
async fn does_not_continue_when_session_continuation_is_set() {
    let harness = harness(
        "continuation",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.records.lock().unwrap().messages.clear();
    let mut event = ExtensionEvent::AgentEnd(AgentEndEvent {
        messages: vec![assistant_message("still working", "stop")],
        session_continuation: Some(
            pi_coding_agent::core::extensions::types::AgentEndSessionContinuation::CwdRelocation,
        ),
    });
    harness.runner.emit(&mut event).await;
    assert!(harness.records.lock().unwrap().messages.is_empty());
    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(0.0));
}

#[tokio::test]
async fn goal_commands_propagate_notification_errors() {
    for args in ["", "pause", "resume", "clear", "set Ship it", "--invalid"] {
        let harness = harness(
            "command-errors",
            GoalSupervisorResponse::Complete {
                reason: "ok".into(),
                display_id: None,
            },
        )
        .await;
        harness.records.lock().unwrap().fail_notification = true;
        let command = harness.runner.get_command("goal").unwrap();
        let error = (command.handler)(args.into(), harness.runner.create_command_context())
            .await
            .expect_err(args);
        assert_eq!(error.message, "notification failed");
    }
}

/// Incident 2026-12-30: a plain reply ended the turn, so the review saw only the objective and always continued.
#[tokio::test(start_paused = true)]
async fn idle_reviews_get_the_final_reply_of_the_ended_turn() {
    let harness = harness(
        "final-reply",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "the host is offline".into(),
        },
    )
    .await;
    harness.run_command("set Deploy to aso").await;
    harness.idle.store(true, Ordering::SeqCst);
    let turn = vec![
        assistant_message("I check the host.", "toolUse"),
        assistant_message("Host aso is offline. Nothing else is left.", "stop"),
    ];
    harness.run_agent_end(turn).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 1);
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(55 * 60)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let payloads = harness.review_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2, "the wait ends with a second review");
    for (kind, payload) in payloads.iter() {
        assert_eq!(kind, "goal_idle_review");
        assert_eq!(
            payload["finalReply"],
            json!("Host aso is offline. Nothing else is left.")
        );
    }
}
