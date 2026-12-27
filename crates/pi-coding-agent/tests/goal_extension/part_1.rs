use super::*;

// ---------------------------------------------------------------------------
// Deterministic module cases
// ---------------------------------------------------------------------------

#[test]
fn parses_goal_args_like_the_command_parser() {
    assert_eq!(parse_goal_args(""), ParseGoalArgsResult::Parsed(ParsedGoalArgs::View));
    assert_eq!(
        parse_goal_args("set ship the thing"),
        ParseGoalArgsResult::Parsed(ParsedGoalArgs::Set {
            objective: "ship the thing".to_owned().into()
        })
    );
    assert_eq!(
        parse_goal_args("set"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    assert_eq!(
        parse_goal_args("pause"),
        ParseGoalArgsResult::Parsed(ParsedGoalArgs::Pause)
    );
    assert_eq!(
        parse_goal_args("pause now"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    assert_eq!(
        parse_goal_args("ship it"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    // Objectives are plain text: words that start with "--" are part of the objective
    // (user decision 2026-12-11).
    assert_eq!(
        parse_goal_args("set fix the --verbose flag --token-budget=5"),
        ParseGoalArgsResult::Parsed(ParsedGoalArgs::Set {
            objective: "fix the --verbose flag --token-budget=5".to_owned().into()
        })
    );
    assert_eq!(
        parse_goal_args("--replace"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
}

#[test]
fn parses_goal_json_and_drops_invalid_fields() {
    let goal = parse_goal(&json!({
        "objective": "  ship it  ",
        "branch": "main",
        "createdAt": "2026-01-01T00:00:00.000Z",
        "continuationTurns": 2,
        "pauseReason": "  blocked  ",
        "reviewEvidence": [
            {"kind": "user", "text": "hello"},
            {"kind": "end_turn", "reason": "  "},
            {"kind": "end_turn", "reason": "done"}
        ]
    }))
    .unwrap();
    assert_eq!(goal.objective, "ship it");
    assert_eq!(goal.continuation_turns, Some(2.0));
    assert_eq!(goal.pause_reason, Some(JsString::from("blocked")));
    assert_eq!(goal.review_evidence.unwrap().len(), 2);

    assert!(parse_goal(&json!({"branch": "main", "createdAt": "x"})).is_none());
    assert!(parse_goal(&json!({"objective": "x", "createdAt": "x"})).is_none());
    assert!(parse_goal_json(&JsString::from("not json")).is_none());
    assert!(parse_goal(&json!(["x"])).is_none());
}

#[test]
fn presents_goal_status_and_system_block() {
    let goal = Goal {
        objective: "ship it".to_owned().into(),
        branch: "main".to_owned().into(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
        completed_at: None,
        completion_reason: None,
        continuation_turns: Some(3.0),
        paused_at: None,
        pause_reason: None,
        review_evidence: None,
        mission: None,
        written_by_agent: None,
    };
    assert_eq!(goal_footer_status(&goal), "goal: ship it");
    assert_eq!(goal_startup_message(&goal), "Active goal: ship it");
    assert_eq!(goal_view_message(&goal), "Goal: ship it");
    assert_eq!(
        goal_system_block(&goal),
        "<goal>\nLong-running objective: ship it\n(set on main at 2026-01-01T00:00:00.000Z)\n\nKeep working toward this objective across turns until it is achieved.\nWhen it is achieved, call the manage_goal tool with action \"complete\".\nDo not call manage_goal with action set for this objective; it is already active.\nIf you cannot make further progress, say what is blocking it rather than stopping silently.\n</goal>"
    );
    let mission = Goal {
        mission: Some(true),
        ..goal.clone()
    };
    let mission_block = goal_system_block(&mission);
    assert!(mission_block.contains("It is never complete; only the user stops it."));
    assert!(mission_block.contains("Keep choosing and doing the next useful work toward it across turns."));
    assert!(!mission_block.contains("action \"complete\""));
    let paused = Goal {
        paused_at: Some("2026-01-02T00:00:00.000Z".to_owned().into()),
        pause_reason: None,
        ..goal
    };
    assert_eq!(goal_footer_status(&paused), "goal paused: No pause reason recorded");
    assert_eq!(goal_view_message(&paused), "Goal paused: No pause reason recorded");
}

#[test]
fn classifies_the_last_assistant_turn() {
    let event = AgentEndEvent {
        messages: vec![assistant_message("still working", "stop")],
        session_continuation: None,
    };
    assert!(!did_last_assistant_abort(&event));
    assert!(!did_last_assistant_return_empty(&event));
    assert_eq!(
        find_last_assistant_message(&event).unwrap().stop_reason,
        pi_ai::types::StopReason::Stop
    );

    let aborted = AgentEndEvent {
        messages: vec![assistant_message("", "aborted")],
        session_continuation: None,
    };
    assert!(did_last_assistant_abort(&aborted));
    assert!(!did_last_assistant_return_empty(&aborted));

    let empty = AgentEndEvent {
        messages: vec![assistant_message("   ", "stop")],
        session_continuation: None,
    };
    assert!(did_last_assistant_return_empty(&empty));
}

// ---------------------------------------------------------------------------
// Extension behavior
// ---------------------------------------------------------------------------

#[tokio::test]
async fn server_restart_renders_one_notice_line() {
    use pi_coding_agent::core::extensions::types::EntryRenderOptions;
    use pi_coding_agent::utils::ansi::strip_ansi;
    use std::rc::Rc;
    let harness = harness(
        "restart",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    let renderer = harness.runner.get_entry_renderer("server_restart").unwrap();
    let options = EntryRenderOptions {
        expanded: false,
        session_id: "test".into(),
        request_render: Rc::new(|| Ok(false)),
        register_cleanup: Rc::new(|_| {}),
    };
    for (reason, expected) in [
        ("server", "Pi server restarted this session"),
        ("crash", "Pi server restarted this session after a worker crash"),
    ] {
        let entry = json::from_value(&json!({"type":"custom", "id":"restart", "parentId":null, "timestamp":"2026-12-18T00:00:00.000Z", "customType":"server_restart", "data":{"reason":reason}})).unwrap();
        let component = renderer(&entry, &options, &crate::goal_rendering::theme()).unwrap();
        let lines = component.borrow_mut().render(100);
        assert_eq!(lines.len(), 1);
        assert_eq!(strip_ansi(&lines[0]).trim(), expected);
    }
}

#[tokio::test]
async fn cross_session_send_checks_missing_goal_without_scheduling_review() {
    use pi_coding_agent::core::extensions::types::ToolName;
    let harness = harness(
        "handoff",
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "user decision".into(),
        },
    )
    .await;
    let receipt = TextOrImageContent::Text(TextContent::new("Sent message to session peer."));
    let mut send = ToolResultEvent {
        tool_name: ToolName::parse("send_agent_message"),
        tool_call_id: "dispatch".into(),
        input: json!({"toAgentId":"main", "toSessionId":"peer", "body":"Verify the deployment"})
            .as_object()
            .unwrap()
            .clone(),
        content: vec![receipt.clone()],
        is_error: false,
        usage: None,
        details: Some(json!({"message":{"toAgentId":"main","body":"Verify the deployment"}})),
    };
    let result = harness
        .runner
        .emit_tool_result(send.clone())
        .await
        .expect("missing goal checkpoint");
    assert_eq!(result.details, send.details);
    assert_eq!(result.is_error, Some(false));
    let content = result.content.unwrap();
    assert_eq!(content[0], receipt);
    let TextOrImageContent::Text(checkpoint) = &content[1] else {
        panic!("expected text")
    };
    let guidance = checkpoint.text.to_utf8_lossy();
    assert!(guidance.contains("manage_goal"));
    assert!(guidance.contains("before continuing or ending"));
    assert!(guidance.contains("only dispatch or a report"));
    assert!(harness.review_payloads.lock().unwrap().is_empty());
    send.is_error = true;
    assert!(harness.runner.emit_tool_result(send.clone()).await.is_none());
    send.is_error = false;
    let mut child = send.clone();
    child.input = json!({"toAgentId":"agent_1", "body":"Report"})
        .as_object()
        .unwrap()
        .clone();
    assert!(harness.runner.emit_tool_result(child).await.is_none());
    harness.run_command("set Verify deployment").await;
    assert!(harness.runner.emit_tool_result(send.clone()).await.is_none());
    harness.run_command("pause").await;
    assert!(harness.runner.emit_tool_result(send).await.is_none());
}

#[tokio::test]
async fn registers_manage_goal_and_goal_command_without_budget_fields() {
    let harness = harness(
        "register",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    let tools = harness.runner.get_all_registered_tools();
    let names: Vec<_> = tools.iter().map(|tool| tool.definition.name.as_str()).collect();
    assert_eq!(names, vec!["manage_goal"]);
    let parameters = &tools[0].definition.parameters;
    assert!(parameters["properties"].get("action").is_some());
    assert!(parameters["properties"].get("objective").is_some());
    assert!(parameters["properties"].get("reason").is_some());
    assert!(parameters["properties"].get("completionReport").is_some());
    assert!(parameters["properties"].get("tokenBudget").is_none());
    assert!(parameters["properties"].get("wallClockMinutes").is_none());
    let command = harness.runner.get_command("goal").unwrap();
    assert!(command.description.unwrap().starts_with("Set, view, pause"));
    let _ = &harness.cwd;
}

#[tokio::test]
async fn reload_releases_self_capturing_extensions_and_goal_schedulers() {
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};

    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(
            ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(
                serde_json::Map::new(),
            ))
            .unwrap(),
        ),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        extension_factories: vec![
            InlineExtension::Factory {
                extension_path: Some("<inline:registration-cycle>".into()),
                factory: Arc::new(|pi| {
                    let api = pi.clone();
                    let registration = pi.register_command(
                        "cycle-probe",
                        None,
                        None,
                        Arc::new(move |_, _| {
                            let api = api.clone();
                            Box::pin(async move { api.runtime.assert_active().map_err(HandlerError::new) })
                        }),
                    );
                    Box::pin(async move { registration.map_err(HandlerError::new) })
                }),
            },
            InlineExtension::Factory {
                extension_path: Some("<inline:goal-cycle>".into()),
                factory: goal_extension_factory(GoalExtensionOptions::default()),
            },
        ],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;

    let loaded = session.resource_loader().get_extensions();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    let [registration, goal] = loaded.extensions.as_slice() else {
        panic!("expected both extension registrations");
    };
    let old_registration = registration.downgrade();
    let old_goal = goal.downgrade();
    drop(loaded);
    assert!(old_registration.upgrade().is_some());
    assert!(old_goal.upgrade().is_some());

    session.reload(None).await.unwrap();

    assert!(
        old_registration.upgrade().is_none(),
        "old self-capturing registration leaked"
    );
    assert!(old_goal.upgrade().is_none(), "old goal scheduler graph leaked");
    let runner = session.extension_runner();
    assert!(runner.get_command("goal").is_some());
    let command = runner.get_command("cycle-probe").unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    session.dispose();
}

#[tokio::test]
async fn goal_continuation_prompt_uses_follow_up_delivery() {
    assert_eq!(
        GENERIC_GOAL_CONTINUATION,
        "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
    );
    let harness = harness(
        "goal-follow-up-delivery",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    harness.run_command("set Ship it").await;

    assert_eq!(
        harness.records.lock().unwrap().user_message_deliveries,
        [Some(UserMessageDelivery::FollowUp)]
    );
}

#[tokio::test]
async fn sets_goal_from_command_and_continues_when_idle() {
    let harness = harness(
        "command-set",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let goal = harness.stored_goal().expect("goal stored");
    assert_eq!(goal.objective, "Ship it");
    assert_eq!(goal.branch, "(no branch)");
    assert_eq!(goal.continuation_turns, Some(0.0));
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.user_messages,
        vec![UserMessageContent::Text(
            "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
                .to_owned()
                .into()
        )]
    );
    assert_eq!(
        records.statuses.last().unwrap(),
        &("goal".into(), Some("goal: Ship it".into()))
    );
    assert_eq!(
        records.notifications.last().unwrap(),
        &("Goal set — starting work".into(), Some(NotifyType::Info))
    );
}

#[tokio::test]
async fn mission_command_persists_a_continuous_goal_and_starts_work_once() {
    let harness = harness(
        "mission-command",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    assert!(
        harness.run_named_command("mission", "set maintain the compiler").await,
        "mission command is registered"
    );
    let goal = harness.stored_goal().expect("mission copied into goal state");
    let goal_value = pi_js_compat::js_json::to_value(&goal).unwrap();
    assert_eq!(goal_value.get("mission"), Some(&Value::Bool(true)));
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.entries,
        vec![("mission".into(), Some(json!({"objective": "maintain the compiler"})))]
    );
    assert_eq!(
        records.user_messages,
        vec![UserMessageContent::Text(
            "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
                .to_owned()
                .into()
        )]
    );
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
    assert!(
        records
            .statuses
            .contains(&("mission".into(), Some("mission: maintain the compiler".into())))
    );
    assert_eq!(
        records.notifications.last().unwrap(),
        &("Mission set: maintain the compiler".into(), Some(NotifyType::Info))
    );
}

#[tokio::test]
async fn mission_improve_starts_a_continuous_mission_with_set_payload() {
    let harness = harness(
        "mission-improve",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", " \t improve \n").await);
    let goal = harness.stored_goal().expect("improve creates a mission goal");
    assert_eq!(goal.objective, IMPROVEMENT_OBJECTIVE);
    assert_eq!(goal.mission, Some(true));
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(
            records.entries,
            [("mission".into(), Some(json!({"objective": IMPROVEMENT_OBJECTIVE})))]
        );
        assert_eq!(
            records.notifications,
            [(
                format!("Mission set: {IMPROVEMENT_OBJECTIVE}").into(),
                Some(NotifyType::Info)
            )]
        );
        assert!(records.statuses.contains(&(
            "mission".into(),
            Some(format!("mission: {IMPROVEMENT_OBJECTIVE}").into())
        )));
        assert_eq!(
            records.user_messages,
            [UserMessageContent::Text(GENERIC_GOAL_CONTINUATION.into())]
        );
        assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
        assert!(records.messages.is_empty());
    }
    let command = harness.runner.get_command("mission").unwrap();
    assert_eq!(
        command.description.unwrap(),
        "Set, view, pause, resume, or clear the user-owned continuous mission (/mission set <objective> | /mission improve | /mission | /mission pause | /mission resume | /mission clear)"
    );
    let combined = harness
        .runner
        .emit_before_agent_start(
            &"prompt".into(),
            None,
            InputSource::Interactive,
            &"base prompt".into(),
            pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
        )
        .await
        .expect("goal context message");
    assert_eq!(combined.system_prompt, None);
    let prompt = serde_json::to_string(&combined.messages.unwrap()[0].content).unwrap();
    assert!(prompt.contains(IMPROVEMENT_OBJECTIVE));
    assert!(prompt.contains("It is never complete; only the user stops it."));
    assert!(harness.run_named_command("mission", "clear").await);
    assert!(harness.stored_goal().is_none());
}

#[tokio::test]
async fn mission_improve_rejects_extra_arguments_without_changing_mission() {
    let harness = harness(
        "mission-improve-arguments",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    let usage = (
        "Use /mission set <objective> to set a mission".into(),
        Some(NotifyType::Error),
    );
    assert!(harness.run_named_command("mission", "improve extra").await);
    assert!(harness.stored_goal().is_none());
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(records.notifications.as_slice(), std::slice::from_ref(&usage));
        assert!(records.entries.is_empty());
        assert!(records.user_messages.is_empty());
    }
    assert!(
        harness
            .run_named_command("mission", " set  maintain\t the\n compiler ")
            .await
    );
    let existing = harness.stored_goal().expect("set creates a mission goal");
    assert_eq!(existing.objective, "maintain the compiler");
    harness.run_agent_start().await;
    assert!(harness.run_named_command("mission", "improve extra").await);
    assert!(harness.run_named_command("mission", "set").await);
    assert_eq!(harness.stored_goal(), Some(existing));
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(
            records.entries,
            [("mission".into(), Some(json!({"objective": "maintain the compiler"})))]
        );
        assert_eq!(&records.notifications[2..], &[usage.clone(), usage]);
        assert_eq!(records.user_messages.len(), 1);
        assert!(records.messages.is_empty());
    }
    assert!(harness.run_named_command("goal", "clear").await);
    assert_eq!(harness.stored_goal().unwrap().objective, "maintain the compiler");
}

#[tokio::test]
async fn mission_improve_replaces_a_mission_but_preserves_a_working_goal() {
    let harness = harness(
        "mission-improve-replacement",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert!(harness.run_named_command("mission", "improve").await);
    assert_eq!(harness.stored_goal().unwrap().objective, IMPROVEMENT_OBJECTIVE);
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 1);
    harness.run_command("set Ship the parser").await;
    let working = harness.stored_goal().unwrap();
    assert_eq!(working.objective, "Ship the parser");
    assert!(harness.run_named_command("mission", "improve").await);
    assert_eq!(harness.stored_goal(), Some(working));
    assert_eq!(
        harness.records.lock().unwrap().entries.last().unwrap(),
        &("mission".into(), Some(json!({"objective": IMPROVEMENT_OBJECTIVE})))
    );
    assert!(harness.run_named_command("goal", "clear").await);
    assert_eq!(harness.stored_goal().unwrap().objective, IMPROVEMENT_OBJECTIVE);
}

#[tokio::test]
async fn session_start_restores_the_latest_mission_history_entry() {
    let harness = harness(
        "mission-restore",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    lock_session_manager(&harness.session)
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "older objective"})))
        .unwrap();
    lock_session_manager(&harness.session)
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "maintain the compiler"})))
        .unwrap();

    harness.run_session_start().await;

    assert_eq!(
        harness.stored_goal().expect("mission restored into goal").objective,
        "maintain the compiler"
    );
    assert!(
        harness
            .records
            .lock()
            .unwrap()
            .statuses
            .contains(&("mission".into(), Some("mission: maintain the compiler".into())))
    );
}

#[tokio::test]
async fn mission_pause_resume_and_clear_keep_the_goal_and_status_in_sync() {
    let harness = harness(
        "mission-lifecycle",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert!(harness.run_named_command("mission", "pause").await);
    let paused = harness.stored_goal().expect("paused mission goal");
    assert_eq!(paused.pause_reason, Some("Mission paused by user.".into()));
    assert!(paused.paused_at.is_some());
    assert!(harness.run_named_command("mission", "resume").await);
    let resumed = harness.stored_goal().expect("resumed mission goal");
    assert_eq!(resumed.objective, "maintain the compiler");
    assert!(resumed.paused_at.is_none());
    assert!(harness.run_named_command("mission", "clear").await);
    assert!(harness.stored_goal().is_none());

    let records = harness.records.lock().unwrap();
    assert_eq!(records.entries.len(), 4);
    assert_eq!(records.entries[0].0, "mission");
    assert_eq!(
        records.entries[0].1.as_ref().unwrap()["objective"],
        Value::String("maintain the compiler".into())
    );
    assert!(records.entries[1].1.as_ref().unwrap().get("pausedAt").is_some());
    assert_eq!(records.entries[3].1, Some(json!({})));
    assert_eq!(records.user_messages.len(), 1);
    assert!(
        records
            .statuses
            .contains(&("mission".into(), Some("mission paused: maintain the compiler".into())))
    );
    assert!(records.statuses.contains(&("mission".into(), None)));
}

/// `/mission set` amends the mission: the user-paused mission goal takes the new objective,
/// keeps its history, resumes, and starts one run (user decision 2026-12-07).
#[tokio::test]
async fn mission_set_amends_and_resumes_a_user_paused_mission_goal() {
    let harness = harness(
        "mission-amend-paused",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.run_command("pause").await;
    let paused = harness.stored_goal().expect("paused mission goal");
    assert!(paused.paused_at.is_some());
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }
    // A replacement goal would get a later millisecond `created_at`.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    assert!(
        harness
            .run_named_command("mission", "set maintain the compiler and its docs")
            .await
    );

    let amended = harness.stored_goal().expect("amended mission goal");
    assert_eq!(amended.objective, "maintain the compiler and its docs");
    assert_eq!(amended.paused_at, None);
    assert_eq!(amended.pause_reason, None);
    assert_eq!(amended.created_at, paused.created_at);
    assert_eq!(amended.continuation_turns, paused.continuation_turns);
    assert_eq!(amended.mission, Some(true));
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}
