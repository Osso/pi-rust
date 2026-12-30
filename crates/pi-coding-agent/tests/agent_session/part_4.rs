use super::*;

#[cfg(target_os = "linux")]
#[tokio::test]
async fn context_usage_reads_the_anchor_without_copying_history() {
    if crate::peak_memory::run_isolated() {
        return;
    }
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        for _ in 0..8 {
            append_context_user(&mut manager, JsString::from_utf16(vec![120; 1024 * 1024]));
        }
        append_context_assistant(&mut manager, "usage anchor", 25_000.0);
        append_context_user(&mut manager, "next");
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);
    let measure = crate::peak_memory::measure_growth_kib();
    let stats = fixture.session.get_session_stats();
    let growth = measure();
    assert_eq!(stats.total_messages, 10);
    assert_eq!(stats.context_usage.unwrap().tokens, 25_001.0);
    eprintln!("session statistics peak growth: {growth} KiB");
    assert!(growth < 8192, "session statistics copied history: {growth} KiB");
    let measure = crate::peak_memory::measure_growth_kib();
    let usage = fixture.session.get_context_usage().unwrap();
    let growth = measure();
    assert_eq!(usage.tokens, 25_001.0);
    eprintln!("context usage peak growth: {growth} KiB");
    assert!(growth < 8192, "context lookup copied history: {growth} KiB");
    let measure = crate::peak_memory::measure_growth_kib();
    let reply = fixture.session.get_last_assistant_text();
    let growth = measure();
    assert_eq!(reply, Some("usage anchor".into()));
    eprintln!("last reply peak growth: {growth} KiB");
    assert!(growth < 8192, "last reply lookup copied history: {growth} KiB");
    fixture.session.dispose();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn context_usage_does_not_decode_large_imported_user_payloads() {
    use pi_coding_agent::core::agent_session::estimate_branch_context_tokens;
    use pi_coding_agent::core::session_manager::SessionEntry;
    if crate::peak_memory::run_isolated() {
        return;
    }
    let mut entry: SessionEntry = serde_json::from_value(json!({
        "id": "a", "type": "message", "timestamp": "2026-12-12T00:00:00Z",
        "message": {"role":"user", "timestamp": 1, "content":""}
    }))
    .unwrap();
    let SessionEntry::Unknown(fields) = &mut entry else {
        unreachable!()
    };
    fields.get_mut("message").unwrap().as_object_mut().unwrap().insert(
        "content".into(),
        JsValue::String(JsString::from_utf16(vec![120; 8 * 1024 * 1024])),
    );
    let messages = [AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(JsString::from_utf16(vec![120; 8 * 1024 * 1024])),
        timestamp: 1.0,
        provider_native: None,
        input_source: None,
    })];
    let compaction: SessionEntry = serde_json::from_value(json!({
        "type": "compaction", "id":"summary", "firstKeptEntryId":"a", "summary":"saved", "tokensBefore":123
    }))
    .unwrap();
    let branch = [compaction, entry];
    let measure = crate::peak_memory::measure_growth_kib();
    assert_eq!(estimate_branch_context_tokens(&branch[1..], &messages), 2_097_152.0);
    assert_eq!(estimate_branch_context_tokens(&branch, &messages), 2_097_152.0);
    let growth = measure();
    eprintln!("imported context peak growth: {growth} KiB");
    assert!(growth < 8192, "projected an unrelated message body: {growth} KiB");
}

#[tokio::test]
async fn context_usage_after_compaction_estimates_messages_until_fresh_usage() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "response before compaction", 180_000.0);
        let kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "latest pre-compaction response", 195_000.0);
        manager
            .append_compaction(&"summary".into(), &kept_user, 195_000.0, Default::default())
            .expect("compaction entry");
        append_context_user(&mut manager, "x".repeat(6_000));
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    let expected = fixture
        .session
        .messages()
        .iter()
        .map(pi_agent_core::harness::compaction::estimate_tokens)
        .sum::<f64>();
    let usage = fixture.session.get_context_usage().expect("context usage");

    assert_eq!(usage.tokens, expected);
    assert!(
        usage.tokens < 10_000.0,
        "stale pre-compaction usage was reused: {}",
        usage.tokens
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn context_usage_uses_post_compaction_usage_and_skips_zero_usage_tail() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "response before compaction", 180_000.0);
        let kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "latest pre-compaction response", 195_000.0);
        manager
            .append_compaction(&"summary".into(), &kept_user, 195_000.0, Default::default())
            .expect("compaction entry");
        append_context_user(&mut manager, "third");
        append_context_assistant(&mut manager, "post-compaction response", 25_000.0);
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    assert_eq!(
        fixture.session.get_context_usage().expect("context usage").tokens,
        25_000.0
    );
    {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "continue");
        append_context_assistant(&mut manager, "zero-usage response", 0.0);
        let messages = manager.build_session_context().messages;
        drop(manager);
        fixture.session.agent().set_messages(messages);
    }
    let usage = fixture.session.get_context_usage().expect("context usage");
    assert!(
        usage.tokens > 25_000.0,
        "post-compaction usage anchor was lost: {}",
        usage.tokens
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn context_usage_ignores_preceding_compaction_and_failed_post_compaction_replies() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "first response", 180_000.0);
        let first_kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "second response", 195_000.0);
        manager
            .append_compaction(&"first summary".into(), &first_kept_user, 195_000.0, Default::default())
            .expect("first compaction entry");

        let latest_kept_user = append_context_user(&mut manager, "third");
        append_context_assistant(&mut manager, "response before latest compaction", 25_000.0);
        manager
            .append_compaction(
                &"latest summary".into(),
                &latest_kept_user,
                25_000.0,
                Default::default(),
            )
            .expect("latest compaction entry");
        append_context_user(&mut manager, "after latest compaction");
        for (text, stop_reason) in [
            ("aborted response", pi_ai::types::StopReason::Aborted),
            ("errored response", pi_ai::types::StopReason::Error),
        ] {
            let mut assistant = faux_assistant_message(text, Default::default());
            assistant.stop_reason = stop_reason;
            assistant.usage.input = 40_000.0;
            assistant.usage.total_tokens = 40_000.0;
            manager
                .append_message(AgentMessage::Assistant(Box::new(assistant)))
                .expect("failed assistant message");
        }
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    let expected = fixture
        .session
        .messages()
        .iter()
        .map(pi_agent_core::harness::compaction::estimate_tokens)
        .sum::<f64>();
    let usage = fixture.session.get_context_usage().expect("context usage");

    assert_eq!(usage.tokens, expected);
    assert!(usage.tokens < 10_000.0, "stale usage was reused: {}", usage.tokens);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_rejects_during_manual_compaction() {
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeCompactResult};

    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_released = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&compaction_started);
    let released = Arc::clone(&compaction_released);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let started = Arc::clone(&started);
        let released = Arc::clone(&released);
        let registration = api.on_session_before_compact(move |_event, _context| {
            let started = Arc::clone(&started);
            let released = Arc::clone(&released);
            Box::pin(async move {
                started.notify_one();
                released.notified().await;
                Ok(None)
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeCompactResult>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"enabled":true,"keepRecentMessages":1}}),
    )
    .await;
    let (navigation_target, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    fixture.faux.set_responses(vec![
        faux_assistant_message("history summary", Default::default()).into(),
        faux_assistant_message("turn prefix summary", Default::default()).into(),
    ]);

    let session = fixture.session.clone();
    let compaction = tokio::spawn(async move { session.compact(None).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("manual compaction reaches preflight");

    let error = fixture
        .session
        .navigate_tree(&navigation_target, NavigateTreeOptions::default())
        .await
        .expect_err("navigation must not change the active branch during compaction");
    assert_eq!(
        error.message(),
        "Wait for the current compaction or tree navigation to finish before navigating the session tree."
    );
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));

    compaction_released.notify_one();
    compaction.await.expect("compaction task").expect("compaction succeeds");
    let entries = fixture.session.session_manager().get_entries();
    let compaction_entry = entries.last().expect("saved compaction");
    assert_eq!(compaction_entry.entry_type(), "compaction");
    assert_eq!(compaction_entry.parent_id(), Some(&original_leaf));
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_rejects_overlap_and_holds_the_turn_start_lock_for_prompts() {
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult};

    let navigation_started = Arc::new(tokio::sync::Notify::new());
    let navigation_released = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&navigation_started);
    let released = Arc::clone(&navigation_released);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let started = Arc::clone(&started);
        let released = Arc::clone(&released);
        let registration = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let released = Arc::clone(&released);
            Box::pin(async move {
                started.notify_one();
                released.notified().await;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (second_target, first_target, original_leaf) = append_tree_navigation_history(&fixture.session);
    let session = fixture.session.clone();
    let target = first_target.clone();
    let first_navigation =
        tokio::spawn(async move { session.navigate_tree(&target, NavigateTreeOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), navigation_started.notified())
        .await
        .expect("first navigation reaches its extension hook");

    let error = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        fixture
            .session
            .navigate_tree(&second_target, NavigateTreeOptions::default()),
    )
    .await
    .expect("overlapping navigation must be rejected promptly")
    .expect_err("overlapping navigation must be rejected");
    assert_eq!(
        error.message(),
        "Wait for the current compaction or tree navigation to finish before navigating the session tree."
    );
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));

    fixture
        .faux
        .set_responses(vec![completed_text_response("after navigation")]);
    let prompt_started = Arc::new(tokio::sync::Notify::new());
    let prompt_started_capture = Arc::clone(&prompt_started);
    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move {
        prompt_session
            .prompt(
                "prompt during navigation",
                PromptOptions {
                    preflight_result: Some(Arc::new(move |accepted| {
                        if accepted {
                            prompt_started_capture.notify_one();
                        }
                    })),
                    ..Default::default()
                },
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), prompt_started.notified())
            .await
            .is_err(),
        "prompt preflight must wait for the selected leaf"
    );

    navigation_released.notify_one();
    first_navigation
        .await
        .expect("navigation task")
        .expect("first navigation succeeds");
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt_started.notified())
        .await
        .expect("prompt starts after the leaf is installed");
    prompt.await.expect("prompt task").expect("prompt succeeds");

    let branch = fixture.session.session_manager().get_branch(None);
    let branch_ids = branch
        .iter()
        .filter_map(|entry| entry.id().cloned())
        .collect::<Vec<_>>();
    assert!(branch_ids.contains(&first_target));
    assert!(!branch_ids.contains(&original_leaf));
    fixture.session.dispose();
}

/// Frozen clears the branch-summary controller before `session_tree`, so a handler can navigate again.
#[tokio::test]
async fn session_tree_handler_can_start_another_navigation() {
    use pi_coding_agent::core::extensions::types::HandlerError;

    let session_slot: Arc<std::sync::OnceLock<(AgentSession, JsString)>> = Arc::new(std::sync::OnceLock::new());
    let nested: Arc<std::sync::Mutex<Vec<Result<(), String>>>> = Arc::default();
    let slot = Arc::clone(&session_slot);
    let results = Arc::clone(&nested);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let slot = Arc::clone(&slot);
        let results = Arc::clone(&results);
        let registration = api.on_session_tree(move |_event, _context| {
            let slot = Arc::clone(&slot);
            let results = Arc::clone(&results);
            Box::pin(async move {
                if !results.lock().unwrap().is_empty() {
                    return Ok(None);
                }
                results.lock().unwrap().push(Ok(()));
                let (session, target) = slot.get().expect("session registered").clone();
                let outcome = session
                    .navigate_tree(&target, NavigateTreeOptions::default())
                    .await
                    .map(|_| ())
                    .map_err(|error| error.message().to_utf8_lossy());
                results.lock().unwrap()[0] = outcome;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (_first_user, first_target, original_leaf) = append_tree_navigation_history(&fixture.session);
    let _ = session_slot.set((fixture.session.clone(), original_leaf.clone()));

    fixture
        .session
        .navigate_tree(&first_target, NavigateTreeOptions::default())
        .await
        .expect("first navigation");

    assert_eq!(*nested.lock().unwrap(), vec![Ok(())]);
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_moves_leaf_and_returns_editor_text() {
    let fixture = fixture().await;
    // Frozen agent-loop.ts:308 continues until end_turn; keep this fixture to one complete turn.
    fixture.faux.set_responses(vec![completed_text_response("hello")]);
    fixture
        .session
        .prompt("first", PromptOptions::default())
        .await
        .expect("prompt");
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(
        entries.len(),
        5,
        "restriction context + prompt basis + user + assistant + end_turn result"
    );
    assert_eq!(entries[0].parent_id(), None);
    for (index, role) in [(2, "user"), (3, "assistant"), (4, "toolResult")] {
        let known = entries[index].known().expect("known message");
        let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(message) = known.as_ref() else {
            panic!("expected message at index {index}");
        };
        assert_eq!(message.message.role(), role);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }
    assert_restriction_context(&entries[0], "first");
    assert_prompt_basis(&entries[1]);
    let user_entry = entries[2].known().expect("known user entry");
    let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(user) = user_entry.as_ref() else {
        panic!("expected user message after prompt basis");
    };
    assert_eq!(user.message.role(), "user");
    assert_eq!(entries[2].parent_id(), entries[1].id());
    let user_entry_id = entries[2].id().expect("user entry id").to_owned();
    let result = fixture
        .session
        .navigate_tree(&user_entry_id, NavigateTreeOptions::default())
        .await
        .expect("navigate");
    assert!(!result.cancelled);
    assert_eq!(result.editor_text.as_ref(), Some(&JsString::from("first")));
    // Frozen :6129-6132 branches to the user's parent, which is the prompt basis.
    assert_eq!(fixture.session.session_manager().get_leaf_id(), entries[1].id());
    assert!(fixture.session.messages().is_empty());
}

#[tokio::test]
async fn session_stats_follow_tree_navigation_without_erasing_saved_history() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let session = &fixture.session;
    let (root, long_reply, follow_up, long_leaf, short_leaf, file) = {
        let mut manager = session.session_manager();
        let root = append_context_user(&mut manager, "initial question");
        let long_reply = append_context_assistant(&mut manager, "longer reply", 17.0);
        let follow_up = append_context_user(&mut manager, "follow-up question");
        let long_leaf = append_context_assistant(&mut manager, "follow-up reply", 9.0);
        manager.branch(&root).expect("branch at initial question");
        let short_leaf = append_context_assistant(&mut manager, "alternate reply", 5.0);
        let file = manager.get_session_file().cloned().expect("saved session file");
        (root, long_reply, follow_up, long_leaf, short_leaf, file)
    };

    for (branch, leaf, users, assistants, messages, tokens) in [
        ("long branch", &long_leaf, 2, 2, 4, 26.0),
        ("short branch", &short_leaf, 1, 1, 2, 5.0),
    ] {
        session.navigate_tree(leaf, Default::default()).await.expect("navigate");
        let stats = session.get_session_stats();
        assert_eq!(stats.user_messages, users, "{branch}");
        assert_eq!(stats.assistant_messages, assistants, "{branch}");
        assert_eq!(stats.total_messages, messages, "{branch}");
        assert_eq!(stats.tokens.input, tokens, "{branch}");
        assert_eq!(stats.tokens.total, tokens, "{branch}");
    }

    let saved = SessionManager::open(&file, None, None).expect("reopen saved history");
    let saved_branch_ids = |leaf| {
        saved
            .get_branch(Some(leaf))
            .iter()
            .filter_map(|entry| entry.id().cloned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        saved_branch_ids(&long_leaf),
        vec![root.clone(), long_reply, follow_up, long_leaf.clone()]
    );
    assert_eq!(saved_branch_ids(&short_leaf), vec![root, short_leaf.clone()]);
}

#[tokio::test]
async fn navigate_tree_summarizes_the_abandoned_branch_and_attaches_the_summary() {
    use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry};

    let fixture = fixture().await;
    // Frozen agent-loop.ts:308 continues until end_turn; give each prompt its own completed turn.
    fixture
        .faux
        .set_responses(vec![completed_text_response("hello"), completed_text_response("hi")]);
    fixture
        .session
        .prompt("first", PromptOptions::default())
        .await
        .expect("first prompt");
    fixture
        .session
        .prompt("second", PromptOptions::default())
        .await
        .expect("second prompt");
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(
        entries.len(),
        9,
        "two restriction contexts, one prompt basis and two user/assistant/end_turn triples"
    );
    assert_eq!(entries[0].parent_id(), None);
    assert_restriction_context(&entries[0], "first");
    assert_prompt_basis(&entries[1]);
    assert_restriction_context(&entries[5], "second");
    for (index, role) in [
        (2, "user"),
        (3, "assistant"),
        (4, "toolResult"),
        (6, "user"),
        (7, "assistant"),
        (8, "toolResult"),
    ] {
        let known = entries[index].known().expect("known message");
        let KnownSessionEntry::Message(message) = known.as_ref() else {
            panic!("expected message at index {index}");
        };
        assert_eq!(message.message.role(), role);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }
    let first_user_entry = entries[2].id().expect("first user entry").to_owned();
    let abandoned_leaf_id = fixture
        .session
        .session_manager()
        .get_leaf_id()
        .expect("abandoned branch leaf")
        .to_owned();

    fixture.faux.set_responses(vec![
        faux_assistant_message("BRANCH SUMMARY", FauxAssistantMessageOptions::default()).into(),
    ]);
    let result = fixture
        .session
        .navigate_tree(
            &first_user_entry,
            NavigateTreeOptions {
                summarize: Some(true),
                label: Some(JsString::from("abandoned")),
                ..Default::default()
            },
        )
        .await
        .expect("navigate with summary");
    assert!(!result.cancelled);
    assert_eq!(result.editor_text.as_ref(), Some(&JsString::from("first")));
    let summary_entry = result.summary_entry.expect("branch summary entry");
    let SessionEntry::Known(KnownSessionEntry::BranchSummary(summary)) = &summary_entry else {
        panic!("expected a branch summary entry");
    };
    assert!(summary.summary.contains("BRANCH SUMMARY"));
    // Frozen :6129-6132,6154-6158 attaches the summary at the target user's parent.
    assert_eq!(summary.parent_id.as_ref(), entries[1].id());
    // Frozen `branchWithSummary` records the pre-navigation leaf in `fromId`.
    assert_eq!(summary.from_id, abandoned_leaf_id);
    assert_eq!(summary.from_hook, Some(false));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_label(&summary.id), Some(&JsString::from("abandoned")));
    let leaf = manager.get_leaf_entry().expect("label entry leaf");
    assert_eq!(leaf.entry_type(), "label");
    assert_eq!(leaf.id(), manager.get_leaf_id());
    assert_eq!(
        fixture.session.messages().len(),
        1,
        "context is the summary at the root"
    );
}

#[tokio::test]
async fn publishes_multi_agent_activity_across_agent_and_tool_events() {
    use pi_coding_agent::core::multi_agent_store::{AgentCurrentActivity, MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-21T00:00:00.000Z".into()))),
    }));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    let activities = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&activities);
    let _subscription = store.subscribe_agent_updates(move |_previous, current| {
        recorded.lock().unwrap().push(current.current_activity.clone());
        Ok(())
    });

    let fixture = fixture_with_multi_agent(
        Default::default(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            multi_agent: Some((Arc::clone(&store), "child-agent".to_owned())),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("working"),
                pi_ai::providers::faux::faux_tool_call(
                    "echo",
                    (json!({"text": "hi", "query": " inspect\n  files "})
                        .as_object()
                        .cloned()
                        .expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-1".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    let activities = activities.lock().unwrap().clone();
    assert!(
        activities.iter().any(|activity| matches!(activity,
            Some(AgentCurrentActivity::Tool { detail: Some(detail), .. }) if detail == "inspect files"
        )),
        "tool arguments must be summarized in published activity: {activities:?}"
    );
    assert!(
        matches!(activities.first(), Some(Some(AgentCurrentActivity::Thinking { .. }))),
        "agent_start publishes thinking: {activities:?}"
    );
    assert!(
        activities.iter().any(|activity| matches!(
            activity,
            Some(AgentCurrentActivity::Tool { tool_name, .. }) if tool_name == "echo"
        )),
        "tool activity must be published: {activities:?}"
    );
    assert_eq!(activities.last(), Some(&None), "agent_end clears activity");
}

#[tokio::test]
async fn binds_extension_relocation_handlers_on_the_session() {
    let fixture = fixture().await;
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let relocate = Arc::new(move |cwd: &JsString| {
        recorded
            .lock()
            .unwrap()
            .push(format!("relocate:{}", encode_node_utf8(cwd)));
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let recorded = Arc::clone(&calls);
    let prepare = Arc::new(move |cwd: &JsString| {
        recorded
            .lock()
            .unwrap()
            .push(format!("prepare:{}", encode_node_utf8(cwd)));
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let recorded = Arc::clone(&calls);
    let activate = Arc::new(move || {
        recorded.lock().unwrap().push("activate".to_owned());
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    fixture
        .session
        .bind_session_runtime_relocation(relocate, prepare, activate);

    let runner = fixture.session.extension_runner();
    runner
        .create_context()
        .relocate_after_tool_result("call-1", &JsString::from("/next"))
        .expect("schedule relocation")
        .unwrap();
    runner
        .deliver_tool_result_relocation("call-1")
        .await
        .expect("deliver relocation");
    assert!(runner.has_prepared_tool_result_relocation());
    assert_eq!(calls.lock().unwrap().as_slice(), ["prepare:/next"]);
    runner
        .activate_tool_result_relocation()
        .await
        .expect("activate relocation");
    assert_eq!(calls.lock().unwrap().as_slice(), ["prepare:/next", "activate"]);
}
