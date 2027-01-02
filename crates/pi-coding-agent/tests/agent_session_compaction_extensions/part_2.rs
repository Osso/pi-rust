use super::*;

#[tokio::test]
async fn manual_compaction_preflight_cancel_reports_cancelled() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        Some(Arc::new(|_: &SessionBeforeCompactEvent| {
            Some(SessionBeforeCompactResult { cancel: Some(true) })
        })),
        None,
    )
    .await;

    let error = env.session.compact(None).await.expect_err("cancelled");
    assert_eq!(error.message(), "Compaction cancelled");
    let events = env.events.lock().expect("events");
    assert!(events.iter().any(|event| matches!(
        event,
        AgentSessionEvent::CompactionEnd(end) if end.aborted && end.result.is_none() && end.error_message.is_none()
    )));
    assert!(
        !lock_session_manager(&env.session.session_manager_handle())
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
}

#[tokio::test]
async fn disabled_builtin_compaction_uses_an_extension_result() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result(
                    "disabled local compaction summary",
                    &event.preparation,
                )),
            })
        })),
    )
    .await;

    let result = env.session.compact(None).await.expect("compact");
    assert_eq!(result.summary, "disabled local compaction summary");
}

#[tokio::test]
async fn disabled_builtin_compaction_without_extension_result_fails_explicitly() {
    let env = env_with(json!({"enabled": false, "keepRecentMessages": 1}), None, None).await;

    let error = env.session.compact(None).await.expect_err("disabled");
    assert_eq!(error.message(), DISABLED_MESSAGE);
}

#[tokio::test]
async fn local_compaction_marks_the_entry_as_not_from_a_hook() {
    let env = env_with(json!({"keepRecentMessages": 1}), None, None).await;
    env.faux.set_responses(vec![
        faux_assistant_message("local summary", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("local summary", FauxAssistantMessageOptions::default()).into(),
    ]);

    let result = env.session.compact(None).await.expect("compact");
    assert!(
        result.summary.ends_with("local summary"),
        "unexpected summary: {:?}",
        result.summary
    );
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) =
        compaction_entry(&env.session)
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.from_hook, Some(false));
}

#[tokio::test]
async fn auto_compaction_runs_extension_handlers_when_builtin_is_disabled() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 99_900}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("auto extension summary", &event.preparation)),
            })
        })),
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("go", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(env.captured.lock().expect("captured").compaction.len(), 1);
    let entry = compaction_entry(&env.session);
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) = entry
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "auto extension summary");
    assert_eq!(entry.from_hook, Some(true));
}

#[tokio::test]
async fn auto_compaction_reports_the_disabled_message_when_no_extension_result_exists() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 99_900}),
        None,
        None,
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("go", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("prompt");

    let events = env.events.lock().expect("events");
    let end = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentSessionEvent::CompactionEnd(end) if end.reason == "threshold" => Some(end),
            _ => None,
        })
        .expect("compaction_end");
    let expected = format!("Auto-compaction failed: {DISABLED_MESSAGE}");
    assert_eq!(
        end.error_message.as_ref(),
        Some(JsString::from(expected.as_str())).as_ref()
    );
}

#[tokio::test]
async fn background_compaction_cache_uses_the_compaction_hook() {
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            assert_eq!(event.reason, CompactionReason::Threshold);
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("background extension summary", &event.preparation)),
            })
        })),
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 80000.0);
    env.session
        .prompt("first", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("first prompt");

    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(env.captured.lock().expect("captured").compaction.len(), 1);

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    env.session
        .prompt("second", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("second prompt");

    let captured = env.captured.lock().expect("captured");
    assert_eq!(captured.compaction.len(), 1, "the cache must not regenerate");
    assert_eq!(
        captured.before.len(),
        1,
        "ready-cache installation runs foreground preflight once"
    );
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) =
        compaction_entry(&env.session)
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "background extension summary");
    assert_eq!(entry.from_hook, Some(true));
}

#[tokio::test]
async fn editing_summary_during_background_generation_prevents_stale_installation() {
    let signal_aborted = Arc::new(Mutex::new(Vec::new()));
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some({
            let signal_aborted = Arc::clone(&signal_aborted);
            Arc::new(move |event: &CompactionEvent| {
                signal_aborted.lock().expect("signals").push(
                    event
                        .signal
                        .as_ref()
                        .is_some_and(pi_js_compat::abort::AbortSignal::aborted),
                );
                Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(extension_result("Merged: Destination is Paris.", &event.preparation)),
                })
            })
        }),
    )
    .await;
    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_release = Arc::new(tokio::sync::Notify::new());
    {
        let mut captured = env.captured.lock().expect("captured");
        captured.compaction_started = Some(Arc::clone(&compaction_started));
        captured.compaction_release = Some(Arc::clone(&compaction_release));
    }
    let compaction_id = {
        let mut manager = env.session.session_manager();
        let first_kept_entry_id = manager.get_leaf_id().cloned().expect("session leaf");
        manager
            .append_compaction(
                &JsString::from("Destination is Paris."),
                &first_kept_entry_id,
                12_345.0,
                Default::default(),
            )
            .expect("original compaction")
    };

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 80_000.0);
    env.session
        .prompt("first", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("first prompt");
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("background summary generation started");

    env.session
        .update_compaction_summary(&compaction_id, &JsString::from("Destination is Oslo."))
        .expect("edit compaction summary");
    let expected_messages = lock_session_manager(&env.session.session_manager_handle())
        .build_session_context()
        .messages;
    assert_eq!(env.session.messages(), expected_messages);
    compaction_release.notify_one();
    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    assert_eq!(*signal_aborted.lock().expect("signals"), vec![true]);
    let compaction = compaction_entry(&env.session)
        .as_compaction()
        .map(std::borrow::Cow::into_owned)
        .expect("edited compaction");
    assert_eq!(compaction.summary, "Destination is Oslo.");
    let branch = env.session.session_manager().get_branch(None);
    let summaries = branch
        .iter()
        .filter_map(|entry| entry.as_compaction().map(|entry| entry.summary.clone()))
        .collect::<Vec<_>>();
    assert_eq!(summaries, ["Destination is Oslo."]);
    let active_messages = serde_json::to_value(env.session.messages()).expect("active session messages");
    assert!(active_messages.to_string().contains("Destination is Oslo."));
    assert!(!active_messages.to_string().contains("Paris"));
    env.session.dispose();
}

#[tokio::test]
async fn background_compaction_uses_configured_start_tokens() {
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0, "backgroundStartTokens": 50_000}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            assert_eq!(event.reason, CompactionReason::Threshold);
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("configured threshold summary", &event.preparation)),
            })
        })),
    )
    .await;
    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 60_000.0);

    env.session
        .prompt(
            "configured threshold",
            pi_coding_agent::core::agent_session::PromptOptions::default(),
        )
        .await
        .expect("prompt");
    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let captured = env.captured.lock().expect("captured");
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    assert_eq!(captured.compaction.len(), 1);
}

#[tokio::test]
async fn background_start_abort_skips_compaction_hook_and_still_emits_end() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_| {
            Some(CompactionEventResult {
                cancel: Some(true),
                compaction: None,
            })
        })),
    )
    .await;
    let gate = Arc::new(tokio::sync::Notify::new());
    env.captured.lock().unwrap().background_start_gate = Some(Arc::clone(&gate));
    append_usage_anchor(&env.session, HIGH_CONTEXT_USAGE_TOKENS);
    env.faux.set_responses(vec![background_tool_use_response().into()]);

    env.session.prompt("first", Default::default()).await.expect("prompt");
    assert_eq!(env.captured.lock().unwrap().background, ["background_compaction_start"]);
    env.session.abort_compaction();
    gate.notify_one();
    wait_for_background_compaction_end(&env.captured).await;

    let captured = env.captured.lock().unwrap();
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    assert!(
        captured.compaction.is_empty(),
        "aborted start must skip the compaction hook"
    );
}

#[tokio::test]
async fn cancelled_background_compaction_still_emits_the_final_end_event() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_| {
            Some(CompactionEventResult {
                cancel: Some(true),
                compaction: None,
            })
        })),
    )
    .await;
    append_usage_anchor(&env.session, 80000.0);
    env.faux.set_responses(vec![background_tool_use_response().into()]);
    env.session.prompt("first", Default::default()).await.expect("prompt");
    for _ in 0..100 {
        if env.captured.lock().unwrap().background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let captured = env.captured.lock().unwrap();
    assert_eq!(captured.compaction.len(), 1, "one background compaction handler");
    assert!(
        captured.before.is_empty(),
        "background generation must skip foreground preflight"
    );
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"],
        "preflight count={}, reasons={:?}",
        captured.before.len(),
        captured.compaction.iter().map(|event| event.reason).collect::<Vec<_>>()
    );
    assert!(
        !env.session
            .session_manager()
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
}

#[tokio::test]
async fn idle_dispatch_rechecks_model_after_hook_before_provider_request() {
    let env = env_with_pool(
        json!({"enabled": true, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_: &CompactionEvent| None)),
        Some(json!({"overflow": ["faux/faux-1"]})),
    )
    .await;
    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_release = Arc::new(tokio::sync::Notify::new());
    {
        let mut captured = env.captured.lock().expect("captured");
        captured.compaction_started = Some(Arc::clone(&compaction_started));
        captured.compaction_release = Some(Arc::clone(&compaction_release));
    }
    append_usage_anchor(&env.session, 150_000.0);

    let session = env.session.clone();
    let task = tokio::spawn(async move { session.compact_before_stop(None).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("idle compaction hook started");
    let pool = env
        .session
        .model_registry()
        .find("pool", "overflow")
        .expect("configured pool");
    env.session.set_model(pool).await.expect("switch model");
    compaction_release.notify_one();
    task.await.expect("idle compaction task").expect("idle compaction");

    assert_eq!(env.faux.state().lock().expect("provider state").call_count, 0);
    let events = env.events.lock().expect("events");
    let end = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentSessionEvent::CompactionEnd(end) if end.reason == "idle" => Some(end),
            _ => None,
        })
        .expect("idle compaction end");
    assert!(end.aborted && end.result.is_none() && end.error_message.is_none());
    drop(events);
    assert!(
        !env.session
            .session_manager()
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
    env.session.dispose();
}

#[tokio::test]
async fn background_dispatch_rechecks_model_after_hook_before_provider_request() {
    let env = env_with_pool(
        json!({"enabled": true, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_: &CompactionEvent| None)),
        Some(json!({"overflow": ["faux/faux-1"]})),
    )
    .await;
    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_release = Arc::new(tokio::sync::Notify::new());
    {
        let mut captured = env.captured.lock().expect("captured");
        captured.compaction_started = Some(Arc::clone(&compaction_started));
        captured.compaction_release = Some(Arc::clone(&compaction_release));
    }
    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 80_000.0);
    env.session
        .prompt("first", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("first prompt");
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("background summary hook started");
    assert_eq!(env.faux.state().lock().expect("provider state").call_count, 1);
    let pool = env
        .session
        .model_registry()
        .find("pool", "overflow")
        .expect("configured pool");
    env.session.set_model(pool).await.expect("switch model");
    compaction_release.notify_one();
    wait_for_background_compaction_end(&env.captured).await;

    assert_eq!(
        env.faux.state().lock().expect("provider state").call_count,
        1,
        "the stale background summary must not reach the provider"
    );
    assert!(
        !env.session
            .session_manager()
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
    env.session.dispose();
}

/// The reasons of all ended compactions of one prompt and one manual compaction, each with
/// `is_compacting()` as a listener of `compaction_end` reads it.
async fn compacting_state_at_compaction_ends(enabled: bool, cancel: bool) -> Vec<(String, bool)> {
    let env = env_with(
        json!({"enabled": enabled, "keepRecentMessages": 1, "reserveTokens": 99_900}),
        Some(Arc::new(move |_: &SessionBeforeCompactEvent| {
            cancel.then_some(SessionBeforeCompactResult { cancel: Some(true) })
        })),
        Some(Arc::new(move |event: &CompactionEvent| {
            enabled.then(|| CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("summary", &event.preparation)),
            })
        })),
    )
    .await;
    env.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    let ends = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&ends);
    let session = env.session.clone();
    env.session.subscribe(Arc::new(move |event: &AgentSessionEvent| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            sink.lock().unwrap().push((end.reason.clone(), session.is_compacting()));
        }
    }));

    env.session.prompt("go", Default::default()).await.expect("prompt");
    // Its result does not matter: a refused compaction also ends with the event.
    let _ = env.session.compact(None).await;
    env.session.dispose();
    std::mem::take(&mut *ends.lock().unwrap())
}

#[tokio::test]
async fn a_client_that_reads_the_state_on_compaction_end_sees_no_running_compaction() {
    for (enabled, cancel) in [(true, false), (false, false), (true, true)] {
        let ends = compacting_state_at_compaction_ends(enabled, cancel).await;
        for reason in ["threshold", "manual"] {
            assert!(
                ends.iter().any(|(ended, _)| ended == reason),
                "{enabled} {cancel} {ends:?}"
            );
        }
        assert!(
            ends.iter().all(|(_, compacting)| !compacting),
            "{enabled} {cancel} {ends:?}"
        );
    }
}
