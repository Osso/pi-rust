use super::*;

// ---------------------------------------------------------------------------
// Branch collection
// ---------------------------------------------------------------------------

#[test]
fn collects_the_abandoned_side_of_a_branch_in_chronological_order() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("session.jsonl");
    std::fs::write(
        &path,
        concat!(
            "{\"type\":\"session\",\"version\":3,\"id\":\"s\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n",
            "{\"type\":\"message\",\"id\":\"1\",\"parentId\":null,\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"root\",\"timestamp\":0}}\n",
            "{\"type\":\"message\",\"id\":\"2\",\"parentId\":\"1\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"common\",\"timestamp\":0}}\n",
            "{\"type\":\"message\",\"id\":\"3\",\"parentId\":\"2\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"abandoned 1\",\"timestamp\":0}}\n",
            "{\"type\":\"message\",\"id\":\"4\",\"parentId\":\"3\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"abandoned 2\",\"timestamp\":0}}\n",
            "{\"type\":\"message\",\"id\":\"5\",\"parentId\":\"2\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"target\",\"timestamp\":0}}\n",
        ),
    )
    .expect("write session");

    let session = SessionManager::open(&JsString::from(&path.display().to_string()), None, None).expect("open session");
    let result = collect_entries_for_branch_summary(&session, Some(&JsString::from("4")), &JsString::from("5"));

    assert_eq!(result.common_ancestor_id.as_ref(), Some(&JsString::from("2")));
    assert_eq!(
        result.entries.iter().filter_map(SessionEntry::id).collect::<Vec<_>>(),
        ["3", "4"]
    );
}

#[test]
fn returns_no_entries_when_there_was_no_previous_leaf() {
    let session = SessionManager::in_memory(Some(&JsString::from("/tmp")), None).expect("session");
    let result = collect_entries_for_branch_summary(&session, None, &JsString::from("target"));
    assert!(result.entries.is_empty());
    assert_eq!(result.common_ancestor_id, None);
}

// ---------------------------------------------------------------------------
// Branch preparation
// ---------------------------------------------------------------------------

#[test]
fn prepares_all_branch_messages_without_a_budget() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(&user("explore")),
        factory.message(&tool_call_message("read", "call-1", json!({"path": "src/a.ts"}))),
        factory.message(&tool_result_message("call-1", "contents")),
    ];

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    assert_eq!(
        preparation.messages.iter().map(AgentMessage::role).collect::<Vec<_>>(),
        ["user", "assistant"]
    );
    assert_eq!(preparation.total_tokens, 2.0 + 6.0);
    assert!(preparation.file_ops.read.contains("src/a.ts"));
}

#[test]
fn tracks_file_operations_before_applying_the_token_budget() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(&tool_call_message("read", "read-old", json!({"path": "old-read.ts"}))),
        factory.message(&tool_call_message(
            "write",
            "write-old",
            json!({"path": "old-write.ts"}),
        )),
        factory.message(&user(&"x".repeat(8_000))),
        factory.message(&assistant_text("Recent reply")),
    ];

    for token_budget in [0.0, 1_000.0] {
        let preparation = prepare_branch_entries(&entries, token_budget).expect("branch preparation");
        let file_lists = compute_file_lists(&preparation.file_ops);
        assert_eq!(file_lists.read_files, [JsString::from("old-read.ts")]);
        assert_eq!(file_lists.modified_files, [JsString::from("old-write.ts")]);
        if token_budget == 0.0 {
            assert_eq!(preparation.messages.len(), 4);
        } else {
            assert_eq!(preparation.messages.len(), 1);
            assert_eq!(preparation.messages[0].role(), "assistant");
        }
    }
}

#[test]
fn carries_branch_summary_details_and_compaction_entries_into_preparation() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.branch_summary(
            "earlier branch",
            Some(json!({"readFiles": ["old-read.ts"], "modifiedFiles": ["old-edit.ts"]})),
        ),
        factory.compaction("compacted", Some(12.5)),
    ];

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    assert_eq!(
        preparation.messages.iter().map(AgentMessage::role).collect::<Vec<_>>(),
        ["branchSummary", "compactionSummary"]
    );
    assert!(preparation.file_ops.read.contains("old-read.ts"));
    assert!(preparation.file_ops.modified.contains("old-edit.ts"));

    let AgentMessage::Custom(summary) = &preparation.messages[0] else {
        panic!("branch summary message must be custom");
    };
    assert_eq!(
        summary.get("summary").and_then(JsValue::as_string),
        Some(&JsString::from("earlier branch"))
    );
    let AgentMessage::Custom(compaction_message) = &preparation.messages[1] else {
        panic!("compaction summary message must be custom");
    };
    assert_eq!(
        compaction_message.get("durationMs").and_then(JsValue::as_f64),
        Some(12.5)
    );
}

#[test]
fn includes_only_pi_generated_compaction_file_lists() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.entry(json!({
            "type": "compaction",
            "summary": "Pi summary",
            "firstKeptEntryId": "entry-0",
            "tokensBefore": 100,
            "details": { "readFiles": ["pi-read.ts"], "modifiedFiles": ["pi-edit.ts"] },
        })),
        factory.entry(json!({
            "type": "compaction",
            "summary": "Hook summary",
            "firstKeptEntryId": "entry-1",
            "tokensBefore": 100,
            "details": { "readFiles": ["hook-read.ts"], "modifiedFiles": ["hook-edit.ts"] },
            "fromHook": true,
        })),
    ];

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    let file_lists = compute_file_lists(&preparation.file_ops);

    assert_eq!(file_lists.read_files, [JsString::from("pi-read.ts")]);
    assert_eq!(file_lists.modified_files, [JsString::from("pi-edit.ts")]);
}

#[test]
fn orders_compaction_file_lists_before_the_entries_it_kept() {
    let mut factory = EntryFactory::new();
    let earlier_read = factory.message(&tool_call_message("read", "read-old", json!({"path": "a.ts"})));
    let kept_read = factory.message(&tool_call_message("read", "read-kept", json!({"path": "recent.ts"})));
    let first_kept_entry_id = kept_read.id().expect("kept entry id").clone();
    let compaction = factory.entry(json!({
        "type": "compaction",
        "summary": "Read a.ts and old.ts",
        "firstKeptEntryId": first_kept_entry_id,
        "tokensBefore": 100,
        "details": { "readFiles": ["a.ts", "old.ts"], "modifiedFiles": [] },
    }));
    let entries = vec![earlier_read, kept_read, compaction];

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    let file_lists = compute_file_lists(&preparation.file_ops);

    assert_eq!(
        file_lists.read_files,
        ["a.ts", "old.ts", "recent.ts"].map(JsString::from)
    );
}

#[test]
fn ignores_hook_generated_branch_summary_details() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.branch_summary_from_hook("hook summary")];
    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    assert!(preparation.file_ops.read.is_empty());
    assert!(preparation.file_ops.modified.is_empty());
}

#[test]
fn includes_custom_message_entries_in_branch_messages() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.custom_message("custom context")];
    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    assert_eq!(preparation.messages.len(), 1);
    let AgentMessage::Custom(message) = &preparation.messages[0] else {
        panic!("custom message must be custom");
    };
    assert_eq!(
        message.get("customType").and_then(JsValue::as_string),
        Some(&JsString::from("test"))
    );
}

#[test]
fn respects_the_token_budget_when_selecting_branch_messages() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(&user("old user")),
        factory.message(&assistant_text("old assistant")),
        factory.message(&user(&"x".repeat(40_000))),
        factory.message(&assistant_text(&"x".repeat(40_000))),
        factory.message(&user("latest user")),
    ];

    let preparation = prepare_branch_entries(&entries, 20_000.0).expect("branch preparation");
    assert_eq!(preparation.messages.len(), 2);
    assert_eq!(preparation.messages[0].role(), "assistant");
    assert_eq!(preparation.messages[1].role(), "user");
    assert_eq!(preparation.total_tokens, 10_003.0);
}

#[test]
fn keeps_a_summary_entry_when_it_fits_below_ninety_percent_of_the_budget() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.branch_summary(&"x".repeat(400), None),
        factory.message(&user("a")),
    ];

    let preparation = prepare_branch_entries(&entries, 10.0).expect("branch preparation");
    assert_eq!(
        preparation.messages.iter().map(AgentMessage::role).collect::<Vec<_>>(),
        ["branchSummary", "user"]
    );
    assert_eq!(preparation.total_tokens, 101.0);
}

// ---------------------------------------------------------------------------
// Branch summary generation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn returns_no_content_when_there_are_no_messages() {
    let model = model(128_000.0);
    let result = generate_branch_summary(&[], &options(&model, None))
        .await
        .expect("branch request");
    assert_eq!(
        result.summary.as_ref(),
        Some(&JsString::from("No content to summarize"))
    );
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        json!({"summary": "No content to summarize", "readFiles": [], "modifiedFiles": []})
    );
}

#[tokio::test]
async fn generates_a_preambled_summary_with_file_lists() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(&user("explore")),
        factory.message(&tool_call_message("edit", "call-1", json!({"path": "src/a.ts"}))),
    ];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), response("## Goal\nExplore"));

    let result = generate_branch_summary(&entries, &options(&model, Some(&stream_fn)))
        .await
        .expect("branch request");

    assert_eq!(
        result.summary.as_ref(),
        Some(JsString::from("The user explored a different conversation branch before returning here.\nSummary of that exploration:\n\n## Goal\nExplore\n\n<modified-files>\nsrc/a.ts\n</modified-files>")).as_ref()
    );
    assert!(serde_json::to_value(&result).unwrap().get("usage").is_none());
    assert_eq!(result.read_files, Some(Vec::new()));
    assert_eq!(result.modified_files, Some(vec![JsString::from("src/a.ts")]));

    let calls = log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].max_tokens, Some(4096.0));
    assert_eq!(calls[0].cache_retention, Some(pi_ai::types::CacheRetention::None));
    assert_eq!(
        calls[0].system_prompt.as_ref(),
        Some(&JsString::from(
            pi_coding_agent::core::compaction::SUMMARIZATION_SYSTEM_PROMPT
        ))
    );
    assert!(calls[0].prompt.starts_with("<conversation>\n[User]: explore\n\n[Assistant tool calls]: edit(path=\"src/a.ts\")\n</conversation>\n\nCreate a structured summary"));
}

#[tokio::test]
async fn forwards_session_id_to_the_branch_summary_request() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), response("summary"));
    let mut options = options(&model, Some(&stream_fn));
    options.session_id = Some(JsString::from("session-abc"));

    generate_branch_summary(&entries, &options)
        .await
        .expect("branch request");

    let calls = log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert_eq!(calls[0].session_id, Some(JsString::from("session-abc")));
}

#[tokio::test]
async fn appends_custom_instructions_to_the_default_prompt() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), response("summary"));
    let mut options = options(&model, Some(&stream_fn));
    let instructions = JsString::from("focus on files");
    options.custom_instructions = Some(&instructions);

    let _ = generate_branch_summary(&entries, &options)
        .await
        .expect("branch request");
    let calls = log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert!(calls[0].prompt.contains(
        "- [What the user or an instruction file such as AGENTS.md requires, with its source: the user's words in quotes and the date if known, or the file]"
    ));
    assert!(calls[0].prompt.ends_with("Keep each section concise. Preserve exact file paths, function names, and error messages.\n\nRecord only requirements of the user or an instruction file under Constraints & Preferences, each with its source. A limit from the assistant, another agent or session, the Supervisor, a tool, a goal text that the assistant wrote, or a finished task is not a constraint: omit it, or if it still matters, put it under Key Decisions as the assistant's own choice with the reason, free to drop without asking. Check each constraint of an earlier summary: if you cannot name its source, do not keep it as a constraint and do not drop it silently, but list it under Key Decisions, marked \"source not known\". Remove a limit that the user rejected; record what the user wants instead, without repeating the limit. If the assistant or provider declined requested work, do not record the refusal as a constraint or a general fact, and correct any earlier summary that does. Under Blocked, name the outstanding work and say that the assistant or provider declined it; a different model may continue.\n\nAdditional focus: focus on files"));
}

#[tokio::test]
async fn replaces_the_default_prompt_when_requested() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), response("summary"));
    let mut options = options(&model, Some(&stream_fn));
    let instructions = JsString::from("only this");
    options.custom_instructions = Some(&instructions);
    options.replace_instructions = true;

    let _ = generate_branch_summary(&entries, &options)
        .await
        .expect("branch request");
    let calls = log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert!(calls[0].prompt.ends_with("</conversation>\n\nonly this"));
}

#[tokio::test]
async fn reports_an_aborted_provider_response() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), failure(StopReason::Aborted, ""));

    let result = generate_branch_summary(&entries, &options(&model, Some(&stream_fn)))
        .await
        .expect("branch request");
    assert_eq!(result.aborted, Some(true));
    assert_eq!(result.summary, None);
}

#[tokio::test]
async fn reports_provider_errors_with_a_fallback_message() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), failure(StopReason::Error, ""));

    let result = generate_branch_summary(&entries, &options(&model, Some(&stream_fn)))
        .await
        .expect("branch request");
    assert_eq!(result.error.as_ref(), Some(&JsString::from("Summarization failed")));
}

#[tokio::test(start_paused = true)]
async fn returns_a_transient_provider_error_without_retrying() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let log = Arc::new(Mutex::new(Vec::new()));
    let model = model(128_000.0);
    let stream_fn = stream_fn(Arc::clone(&log), failure(StopReason::Error, "overloaded"));

    let result = generate_branch_summary(&entries, &options(&model, Some(&stream_fn)))
        .await
        .expect("branch request");
    assert_eq!(result.error.as_ref(), Some(&JsString::from("overloaded")));
    assert_eq!(
        log.lock().unwrap().len(),
        1,
        "frozen branch summarization sends one request"
    );
}

#[tokio::test]
async fn rejects_branch_summaries_stopped_at_the_token_cap() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let model = model(128_000.0);
    let stream = stream_fn(Arc::new(Mutex::new(Vec::new())), failure(StopReason::Length, ""));

    let result = generate_branch_summary(&entries, &options(&model, Some(&stream)))
        .await
        .expect("branch request");

    assert_eq!(result.summary, None);
    assert_eq!(
        result.error,
        Some(JsString::from(
            "Branch summarization failed: generation hit the token cap and the summary is incomplete"
        ))
    );
}

#[tokio::test]
async fn caps_branch_summary_output_at_the_model_limit() {
    let mut factory = EntryFactory::new();
    let entries = vec![factory.message(&user("explore"))];
    let mut model = model(128_000.0);
    model.max_tokens = 1024.0;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let stream = stream_fn(Arc::clone(&calls), response("summary"));

    generate_branch_summary(&entries, &options(&model, Some(&stream)))
        .await
        .expect("branch request");

    assert_eq!(
        calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner)[0].max_tokens,
        Some(1024.0)
    );
}

#[tokio::test]
async fn preserves_file_lists_when_no_branch_message_fits_the_budget() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(&tool_call_message("read", "read-1", json!({"path": "package.json"}))),
        factory.message(&user(&"x".repeat(16_000))),
    ];
    let model = model(2000.0);
    let mut options = options(&model, None);
    options.reserve_tokens = Some(1000.0);

    let result = generate_branch_summary(&entries, &options)
        .await
        .expect("branch request");

    assert_eq!(result.read_files, Some(vec![JsString::from("package.json")]));
    assert_eq!(result.modified_files, Some(Vec::new()));
    assert!(
        result
            .summary
            .as_ref()
            .is_some_and(|summary| summary.contains("<read-files>\npackage.json\n</read-files>"))
    );
}

#[test]
fn keeps_only_the_one_hundred_most_recent_file_paths() {
    let mut factory = EntryFactory::new();
    let entries = (0..105)
        .map(|index| {
            factory.message(&tool_call_message(
                "read",
                &format!("read-{index}"),
                json!({"path": format!("src/file-{index}.rs")}),
            ))
        })
        .collect::<Vec<_>>();

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    let file_lists = compute_file_lists(&preparation.file_ops);

    assert_eq!(file_lists.read_files.len(), 100);
    assert_eq!(file_lists.read_files.first(), Some(&JsString::from("src/file-5.rs")));
    assert_eq!(file_lists.read_files.last(), Some(&JsString::from("src/file-104.rs")));
}

#[test]
fn rereading_a_path_moves_it_to_the_most_recent_position() {
    let mut factory = EntryFactory::new();
    let entries = ["a.rs", "b.rs", "a.rs"]
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            factory.message(&tool_call_message(
                "read",
                &format!("read-{index}"),
                json!({"path": path}),
            ))
        })
        .collect::<Vec<_>>();

    let preparation = prepare_branch_entries(&entries, 0.0).expect("branch preparation");
    let file_lists = compute_file_lists(&preparation.file_ops);

    assert_eq!(file_lists.read_files, [JsString::from("b.rs"), JsString::from("a.rs")]);
}
