use super::*;

#[tokio::test]
async fn clearing_the_goal_command_starts_the_active_mission_again() {
    let harness = harness(
        "mission-goal-clear-command",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let first = harness.stored_goal().expect("mission goal");
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    assert!(harness.run_named_command("goal", "clear").await);

    let restarted = harness.stored_goal().expect("mission copied back into the goal");
    assert_eq!(restarted.objective, "maintain the compiler");
    assert_eq!(restarted.mission, Some(true));
    assert_ne!(restarted.created_at, first.created_at);
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn supervisor_completion_keeps_a_mission_running_and_records_continuation() {
    let harness = harness(
        "mission-supervisor-complete",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "looks done".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let before = harness.stored_goal().expect("mission goal");
    harness.run_agent_start().await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    harness.run_agent_end(vec![assistant_message("done", "stop")]).await;

    let after = harness.stored_goal().expect("mission remains active");
    assert_eq!(after.created_at, before.created_at);
    assert_eq!(after.continuation_turns, Some(1.0));
    assert_eq!(after.completed_at, None);
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn mission_goals_reject_model_completion() {
    let harness = harness(
        "mission-completion",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let before = harness.stored_goal().expect("mission goal");

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "all tests pass"}))
        .await;

    assert_eq!(
        text_of(&result),
        "Mission goals are continuous; only the user stops a mission."
    );
    assert_eq!(harness.stored_goal(), Some(before));
}

#[tokio::test]
async fn goal_work_sends_one_pending_prompt_until_agent_start() {
    let harness = harness(
        "goal-work-deduplicates",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set First goal").await;
    harness.run_command("set Second goal").await;
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 1);

    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.run_command("pause").await;
    harness.run_command("resume").await;
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 2);
}

#[tokio::test]
async fn mission_history_restores_from_a_compacted_reopened_transcript() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
    std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
    let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
    manager.append_message(assistant_message("start", "stop")).unwrap();
    manager.persist_for_recovery().unwrap();
    let decision = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "continue".to_owned().into(),
        reason: "work remains".to_owned().into(),
    };
    let harness = harness_with_session(cwd.clone(), decision.clone(), manager).await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    lock_session_manager(&harness.session)
        .clear_session_goal_json()
        .unwrap();
    let kept_message = serde_json::from_value(serde_json::json!({
        "role": "user",
        "content": "kept after compaction",
        "timestamp": 2,
    }))
    .unwrap();
    let kept_id = lock_session_manager(&harness.session)
        .append_message(kept_message)
        .unwrap();
    lock_session_manager(&harness.session)
        .append_compaction(&"summary".into(), &kept_id, 100.0, Default::default())
        .unwrap();
    lock_session_manager(&harness.session).persist_for_recovery().unwrap();
    let session_file = lock_session_manager(&harness.session)
        .get_session_file()
        .cloned()
        .expect("persisted session path");
    let reopened = SessionManager::open(&session_file, Some(&session_dir), None).unwrap();
    let restarted = harness_with_session(cwd, decision, reopened).await;

    restarted.run_session_start().await;

    assert_eq!(
        restarted.stored_goal().expect("mission restored into goal").objective,
        "maintain the compiler"
    );
}

#[tokio::test]
async fn paused_and_cleared_missions_survive_a_compacted_reopen() {
    for action in ["pause", "clear"] {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path().to_str().unwrap().to_owned();
        let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
        std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
        let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
        manager.append_message(assistant_message("start", "stop")).unwrap();
        manager.persist_for_recovery().unwrap();
        let decision = GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        };
        let harness = harness_with_session(cwd.clone(), decision.clone(), manager).await;
        assert!(harness.run_named_command("mission", "set maintain the compiler").await);
        if action == "pause" {
            assert!(harness.run_named_command("mission", "pause").await);
        } else {
            assert!(harness.run_named_command("mission", "clear").await);
        }
        lock_session_manager(&harness.session)
            .clear_session_goal_json()
            .unwrap();
        let kept_message = serde_json::from_value(serde_json::json!({
            "role": "user",
            "content": "kept after compaction",
            "timestamp": 2,
        }))
        .unwrap();
        let kept_id = lock_session_manager(&harness.session)
            .append_message(kept_message)
            .unwrap();
        lock_session_manager(&harness.session)
            .append_compaction(&"summary".into(), &kept_id, 100.0, Default::default())
            .unwrap();
        lock_session_manager(&harness.session).persist_for_recovery().unwrap();
        let session_file = lock_session_manager(&harness.session)
            .get_session_file()
            .cloned()
            .expect("persisted session path");
        let reopened = SessionManager::open(&session_file, Some(&session_dir), None).unwrap();
        let restarted = harness_with_session(cwd, decision, reopened).await;

        restarted.run_session_start().await;

        assert_eq!(restarted.stored_goal(), None, "{action} mission must not restart");
        let mission_status = if action == "pause" {
            Some("mission paused: maintain the compiler")
        } else {
            None
        };
        assert!(
            restarted
                .records
                .lock()
                .unwrap()
                .statuses
                .contains(&("mission".into(), mission_status.map(Into::into)))
        );
    }
}

#[tokio::test]
async fn restored_mission_does_not_replace_a_running_working_goal() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
    std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
    let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
    manager.append_message(assistant_message("start", "stop")).unwrap();
    let control_db = JsString::from(directory.path().join("control.sqlite").display().to_string());
    manager
        .set_metadata_control_db_path(
            Some(&control_db),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions::default(),
        )
        .unwrap();
    manager
        .set_session_goal_json(
            &r#"{"objective":"Ship the parser","branch":"main","createdAt":"2026-11-24T00:00:00.000Z","continuationTurns":0}"#.into(),
        )
        .unwrap();
    manager
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "maintain the compiler"})))
        .unwrap();
    manager.persist_for_recovery().unwrap();
    let decision = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "continue".to_owned().into(),
        reason: "work remains".to_owned().into(),
    };
    let mut reopened = SessionManager::open(
        &manager.get_session_file().cloned().expect("session path"),
        Some(&session_dir),
        None,
    )
    .unwrap();
    reopened
        .set_metadata_control_db_path(
            Some(&control_db),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions::default(),
        )
        .unwrap();
    let restarted = harness_with_session(cwd, decision, reopened).await;

    restarted.run_session_start().await;

    let goal = restarted.stored_goal().expect("working goal remains active");
    assert_eq!(goal.objective, "Ship the parser");
    assert_eq!(goal.mission, None);
}

#[tokio::test(start_paused = true)]
async fn completion_wait_keeps_report_visible_and_prevents_idle_review_replacement() {
    let harness = harness(
        "completion-wait-agent-end",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "deployment is still rolling out".into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    harness.run_agent_start().await;
    harness
        .run_tool(json!({"action": "complete", "completionReport": "Parser shipped and tested."}))
        .await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 1);
    {
        let records = harness.records.lock().unwrap();
        let (_, status) = records
            .entries
            .iter()
            .rev()
            .find(|(kind, _)| kind == "supervisor-status")
            .expect("completion wait status");
        let status = status.as_ref().unwrap();
        assert_eq!(
            status["message"],
            pi_js_compat::js_json!(
                "Waiting: deployment is still rolling out\n\nSubmitted report:\nParser shipped and tested."
            )
        );
        assert!(status["reviewAt"].is_string());
    }

    harness.idle.store(true, Ordering::SeqCst);
    harness
        .run_agent_end(vec![assistant_message("done for now", "stop")])
        .await;

    assert_eq!(
        harness.review_payloads.lock().unwrap().len(),
        1,
        "agent_end must leave the scheduled completion review in place"
    );

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Wait {
        display_id: None,
        reason: "the smoke test is still running".into(),
    };
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(55 * 60)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
    let records = harness.records.lock().unwrap();
    let (_, status) = records
        .entries
        .iter()
        .rev()
        .find(|(kind, _)| kind == "supervisor-status")
        .expect("renewed completion wait status");
    let status = status.as_ref().unwrap();
    assert_eq!(
        status["message"],
        json!("Waiting: the smoke test is still running\n\nSubmitted report:\nParser shipped and tested.")
    );
    assert!(status["reviewAt"].is_string());
}

#[tokio::test]
async fn manage_goal_clear_and_pause_return_to_running_mission() {
    let cleared = harness(
        "mission-after-tool-clear",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(cleared.run_named_command("mission", "set maintain the compiler").await);
    cleared.run_tool(json!({"action": "clear"})).await;
    assert_eq!(cleared.stored_goal().unwrap().objective, "maintain the compiler");
    assert_eq!(cleared.stored_goal().unwrap().mission, Some(true));

    let paused = harness(
        "mission-after-tool-pause",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(paused.run_named_command("mission", "set maintain the compiler").await);
    paused
        .run_tool(json!({"action": "pause", "reason": "Need the user to decide."}))
        .await;
    let goal = paused.stored_goal().expect("mission remains active");
    assert_eq!(goal.objective, "maintain the compiler");
    assert_eq!(goal.mission, Some(true));
    assert!(goal.paused_at.is_none());
}

#[tokio::test]
async fn completed_user_goal_starts_the_mission_during_agent_end() {
    let harness = harness(
        "mission-handoff",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert_eq!(harness.stored_goal().unwrap().objective, "Ship the parser");
    harness.run_agent_start().await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    harness.run_agent_end(vec![assistant_message("done", "stop")]).await;

    let goal = harness.stored_goal().expect("mission replaced completed goal");
    assert_eq!(goal.objective, "maintain the compiler");
    assert_eq!(
        pi_js_compat::js_json::to_value(&goal).unwrap().get("mission"),
        Some(&Value::Bool(true))
    );
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn manage_goal_set_preserves_trimmed_objective_without_supervisor_review() {
    let harness = harness(
        "set-verbatim",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    harness.run_command("set Ship A").await;
    let objective = "Ship A; Ship A;  Ship B\nDo not deploy.";
    let result = harness
        .run_tool(json!({"action": "set", "objective": format!("  {objective}  ")}))
        .await;

    assert!(harness.review_payloads.lock().unwrap().is_empty());
    assert_eq!(text_of(&result), JsString::from(format!("Goal set: {objective}")));
    assert_eq!(harness.stored_goal().unwrap().objective, objective);
}

#[tokio::test]
async fn rejects_bare_and_reserved_objectives() {
    let harness = harness(
        "reject",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("Ship it").await;
    assert!(harness.stored_goal().is_none());
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &(
            "Use /goal set <objective> to set a goal".into(),
            Some(NotifyType::Error)
        )
    );

    let result = harness.run_tool(json!({"action": "set", "objective": "pause"})).await;
    assert_eq!(text_of(&result), "Objective cannot be a goal control command: pause");
    assert!(harness.stored_goal().is_none());
}

#[tokio::test]
async fn rejects_objectives_longer_than_ten_thousand_utf16_units() {
    let harness = harness(
        "long",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    let accepted = "x".repeat(10_000);
    harness.run_command(&format!("set {accepted}")).await;
    assert_eq!(harness.stored_goal().unwrap().objective.len(), 10_000);

    let rejected = "y".repeat(10_001);
    harness.run_command(&format!("set {rejected}")).await;
    let records = harness.records.lock().unwrap();
    assert!(
        records
            .notifications
            .iter()
            .any(|(message, _)| message == "Objective too long (10001 > 10000 UTF-16 units)")
    );
}

/// A goal change must not change the system prompt (the provider prompt cache depends on it), so
/// the goal reaches the model as a context message, sent only when the context lacks it.
#[tokio::test]
async fn sends_the_running_objective_as_a_context_message_once() {
    let harness = harness(
        "inject",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    let before_agent_start = || async {
        harness
            .runner
            .emit_before_agent_start(
                &JsString::from("prompt"),
                None,
                InputSource::Interactive,
                &JsString::from("base prompt"),
                pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
            )
            .await
            .map(|result| {
                assert_eq!(result.system_prompt, None, "the system prompt never changes");
                result.messages.unwrap_or_default()
            })
            .unwrap_or_default()
    };
    let deliver = |messages: &[pi_coding_agent::core::extensions::types::CustomMessagePayload]| {
        for message in messages {
            lock_session_manager(&harness.session)
                .append_custom_message_entry(
                    &message.custom_type,
                    message.content.clone(),
                    message.display,
                    message.details.clone(),
                )
                .unwrap();
        }
    };
    assert!(before_agent_start().await.is_empty(), "no goal, no message");

    harness.run_command("set Ship it").await;
    let messages = before_agent_start().await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, JsString::from("goal_context"));
    let text = serde_json::to_string(&messages[0].content).unwrap();
    assert!(text.contains("<goal>\\nLong-running objective: Ship it"), "{text}");
    assert!(!text.contains("budget"));
    deliver(&messages);
    assert!(
        before_agent_start().await.is_empty(),
        "the context already states the goal"
    );

    harness.run_command("clear").await;
    let messages = before_agent_start().await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, JsString::from("goal_ended"));
    deliver(&messages);
    assert!(before_agent_start().await.is_empty(), "the end is stated once");
}

#[tokio::test]
async fn continues_after_agent_end_with_supervisor_instructions() {
    let harness = harness(
        "agent-end",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "Continue working toward this objective until it is achieved: Ship it"
                .to_owned()
                .into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.records.lock().unwrap().messages.clear();
    harness
        .run_agent_end(vec![assistant_message("still working", "stop")])
        .await;

    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(1.0));
    let records = harness.records.lock().unwrap();
    assert_eq!(records.messages.len(), 1);
    assert_eq!(records.messages[0].custom_type, "supervisor");
    assert_eq!(
        records.messages[0].content,
        pi_coding_agent::core::extensions::types::CustomMessageContent::Text(
            "<supervisor-instruction>\nContinue working toward this objective until it is achieved: Ship it\n</supervisor-instruction>".to_owned().into()
        )
    );
}

#[tokio::test]
async fn pause_requires_reason_and_resume_clears_paused_state() {
    let harness = harness(
        "pause",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let result = harness.run_tool(json!({"action": "pause"})).await;
    assert_eq!(text_of(&result), "Reason is required to pause a goal.");
    assert!(harness.stored_goal().unwrap().paused_at.is_none());

    let result = harness.run_tool(json!({"action": "pause", "reason": "blocked"})).await;
    assert_eq!(text_of(&result), "Goal paused: blocked");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.paused_at.is_some());
    assert_eq!(goal.pause_reason.clone(), Some(JsString::from("blocked")));

    let result = harness.run_tool(json!({"action": "resume"})).await;
    assert_eq!(text_of(&result), "Goal resumed: Ship it");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.paused_at.is_none());
    assert!(goal.pause_reason.is_none());
}

#[tokio::test]
async fn completion_requires_a_report_and_marks_the_goal_complete() {
    let harness = harness(
        "complete",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let result = harness.run_tool(json!({"action": "complete"})).await;
    assert_eq!(text_of(&result), "Completion report is required.");
    assert!(harness.stored_goal().unwrap().completed_at.is_none());

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "tests pass"}))
        .await;
    assert_eq!(text_of(&result), "Goal marked complete: tests pass");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.completed_at.is_some());
    assert_eq!(goal.completion_reason, Some(JsString::from("tests pass")));
}

#[tokio::test(start_paused = true)]
async fn completion_pause_clears_prior_wait_and_suppresses_stale_review() {
    let harness = harness(
        "completion-pause-clears-wait",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "child still running".into(),
        },
    )
    .await;
    harness.run_command("set Verify the release").await;
    harness.records.lock().unwrap().user_messages.clear();
    let first = harness
        .run_tool(json!({"action": "complete", "completionReport": "Tests passed."}))
        .await;
    assert_eq!(text_of(&first), "Goal remains active: child still running");

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Pause {
        display_id: None,
        reason: "The user must approve deployment.".into(),
    };
    let paused = harness
        .run_tool(json!({"action": "complete", "completionReport": "Approval is pending."}))
        .await;
    assert_eq!(
        text_of(&paused),
        "Goal remains active: The user must approve deployment."
    );
    assert_eq!(paused.details, Some(json!({"completionPaused": true})));

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "Continue.".into(),
        reason: "stale completion wait".into(),
    };
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);

    tokio::time::advance(std::time::Duration::from_secs(55 * 60)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
    assert!(harness.records.lock().unwrap().user_messages.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_idle_review_that_failed_is_tried_again_after_five_minutes() {
    let harness = harness(
        "failed-idle-review",
        GoalSupervisorResponse::Error {
            display_id: None,
            reason: "Supervisor request timed out".into(),
        },
    )
    .await;
    harness.run_command("set Verify the release").await;
    *harness.active_agents.lock().unwrap() = 0.0;
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness
        .run_agent_end(vec![assistant_message("done for now", "stop")])
        .await;
    let advance = |seconds| async move {
        tokio::time::advance(std::time::Duration::from_secs(seconds)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    };
    advance(1).await;
    advance(290).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 1);
    advance(20).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn scheduled_wait_does_not_retry_wait_or_failed_review() {
    use pi_coding_agent::core::extensions::types::{
        BoxFuture, WorkerTransport, bind_worker_pipe, restore_worker_resume_schedule,
    };

    struct WaitingDaemon;
    impl WorkerTransport for WaitingDaemon {
        fn request<'a>(&'a self, method: &'a str, _payload: Value) -> BoxFuture<'a, Result<Value, JsString>> {
            assert_eq!(method, "get_scheduled_resume", "waiting must not change the schedule");
            Box::pin(async { Ok(json!({"at":"2099-04-01T10:00:00.000Z","prompt":"Check the deployment."})) })
        }

        fn subscribe(&self, channel: JsString) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
            panic!("unexpected subscription: {channel:?}")
        }

        fn unregister(&self, channel: &JsString) {
            panic!("unexpected subscription removal: {channel:?}")
        }
    }

    bind_worker_pipe(Arc::new(WaitingDaemon), false, false).unwrap();
    let harness = harness(
        "scheduled-wait",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "Deployment needs the approved window".into(),
        },
    )
    .await;
    harness.run_command("set Verify the deployment").await;
    harness.records.lock().unwrap().user_messages.clear();
    let id = lock_session_manager(&harness.session).get_session_id().clone();
    restore_worker_resume_schedule(id.clone());
    for (expected_reviews, status) in [
        (1, "Waiting: Deployment needs the approved window"),
        (2, "Goal review failed: Supervisor host unreachable"),
    ] {
        harness.run_input("Check the deployment status").await;
        harness
            .run_agent_end(vec![assistant_message("Waiting for the window.", "stop")])
            .await;
        assert_retry_status(&harness, status);
        advance_retry_seconds(56 * 60).await;
        let reviews = harness.review_payloads.lock().unwrap();
        assert_eq!(reviews.len(), expected_reviews);
        assert_eq!(
            reviews.last().unwrap().1["scheduledWait"]["prompt"],
            json!("Check the deployment.")
        );
        assert_retry_count(&harness, 0);
        assert!(pi_coding_agent::core::extensions::types::worker_resume_scheduled(&id));
        *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Error {
            display_id: None,
            reason: "Supervisor host unreachable".into(),
        };
    }

    harness.no_supervisor.store(true, Ordering::SeqCst);
    harness.run_input("Try again without a Supervisor").await;
    harness
        .run_agent_end(vec![assistant_message("The deadline still blocks it.", "stop")])
        .await;
    advance_retry_seconds(56 * 60).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
    assert_retry_count(&harness, 0);
    assert!(pi_coding_agent::core::extensions::types::worker_resume_scheduled(&id));
}

/// The objective is repeated on later turns, so a limit that the agent added itself must not look
/// like the user's.
#[tokio::test]
async fn the_goal_context_says_when_the_agent_wrote_the_objective() {
    let harness = harness(
        "goal-author",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    let goal_context = || async {
        let result = harness
            .runner
            .emit_before_agent_start(
                &JsString::from("prompt"),
                None,
                InputSource::Interactive,
                &JsString::from("base prompt"),
                pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
            )
            .await
            .expect("goal context");
        serde_json::to_string(&result.messages.expect("goal message")[0].content).unwrap()
    };
    let note = "A limit or exclusion that you added yourself is not a user decision";

    harness.run_command("set Ship it").await;
    let from_user = goal_context().await;
    assert!(
        from_user.contains("Ship it") && !from_user.contains(note),
        "{from_user}"
    );

    harness
        .run_tool(json!({"action": "set", "objective": "Ship it. Excluded: tests"}))
        .await;
    let from_agent = goal_context().await;
    assert!(
        from_agent.contains("Excluded: tests") && from_agent.contains(note),
        "{from_agent}"
    );
}
