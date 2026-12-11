//! Compaction cut points, preparation, and token estimates.

use super::*;

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

#[test]
fn calculates_total_context_tokens_from_usage() {
    assert_eq!(calculate_context_tokens(&usage(1000.0, 500.0, 200.0, 100.0)), 1800.0);
    assert_eq!(calculate_context_tokens(&usage(0.0, 0.0, 0.0, 0.0)), 0.0);
}

#[test]
fn checks_compaction_threshold() {
    let configured = settings(10000.0, 20000.0);
    assert!(should_compact(95000.0, 100000.0, &configured));
    assert!(!should_compact(89000.0, 100000.0, &configured));
    assert!(!should_compact(
        95000.0,
        100000.0,
        &CompactionSettings {
            enabled: false,
            ..configured
        }
    ));
}

#[test]
fn finds_a_cut_point_based_on_token_differences() {
    let mut factory = EntryFactory::new();
    let mut entries = Vec::new();
    let mut parent_id: Option<JsString> = None;
    for index in 0..10 {
        let user = factory.message(user_message(&format!("User {index}")), parent_id.as_ref());
        parent_id = Some(user.id().to_owned());
        entries.push(user);
        let assistant = factory.message(
            assistant_message(
                &format!("Assistant {index}"),
                usage(0.0, 100.0, ((index + 1) as f64) * 1000.0, 0.0),
            ),
            parent_id.as_ref(),
        );
        parent_id = Some(assistant.id().to_owned());
        entries.push(assistant);
    }

    let result = find_cut_point(&entries, 0.0, entries.len() as f64, 3.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 17.0);
    assert_eq!(result.turn_start_index, 16.0);
    assert!(result.is_split_turn);
}

#[test]
fn retains_the_configured_number_of_recent_context_messages() {
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(user_message("old user"), None),
        factory.message(assistant_message("old assistant", usage(100.0, 50.0, 0.0, 0.0)), None),
        factory.message(user_message("recent user 1"), None),
        factory.message(
            assistant_message("recent assistant 1", usage(100.0, 50.0, 0.0, 0.0)),
            None,
        ),
        factory.message(user_message("recent user 2"), None),
        factory.message(
            assistant_message("recent assistant 2", usage(100.0, 50.0, 0.0, 0.0)),
            None,
        ),
    ];

    let result = find_cut_point(&entries, 0.0, entries.len() as f64, 3.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 3.0);
}

#[test]
fn keeps_the_configured_recent_messages_even_when_their_text_is_large() {
    let huge_text = "x".repeat(40_000);
    let mut factory = EntryFactory::new();
    let entries = vec![
        factory.message(user_message("old user"), None),
        factory.message(assistant_message("old assistant", usage(100.0, 50.0, 0.0, 0.0)), None),
        factory.message(user_message(&huge_text), None),
        factory.message(assistant_message(&huge_text, usage(100.0, 50.0, 0.0, 0.0)), None),
        factory.message(user_message("latest user"), None),
    ];

    let result = find_cut_point(&entries, 0.0, entries.len() as f64, 2.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 3.0);
    assert_eq!(result.turn_start_index, 2.0);
    assert!(result.is_split_turn);
}

#[test]
fn splits_a_recent_assistant_suffix_from_its_user_turn_start() {
    let huge_text = "x".repeat(40_000);
    let mut factory = EntryFactory::new();
    let old_user = factory.message(user_message("old user"), None);
    let old_assistant = factory.message(
        assistant_message("old assistant", usage(100.0, 50.0, 0.0, 0.0)),
        Some(old_user.id()),
    );
    let latest_user = factory.message(user_message("latest user must stay verbatim"), Some(old_assistant.id()));
    let assistant = factory.message(
        assistant_message(&huge_text, usage(100.0, 50.0, 0.0, 0.0)),
        Some(latest_user.id()),
    );
    let entries = vec![old_user, old_assistant, latest_user, assistant];

    let result = find_cut_point(&entries, 0.0, entries.len() as f64, 1.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 3.0);
    assert_eq!(result.turn_start_index, 2.0);
    assert_eq!(role(entries[3].message().unwrap()), "assistant");
    assert!(result.is_split_turn);
}

#[test]
fn keeps_tool_call_and_result_after_recent_message_selection() {
    let mut factory = EntryFactory::new();
    let old_user = factory.message(user_message("old user"), None);
    let old_assistant = factory.message(
        assistant_message("old assistant", usage(100.0, 50.0, 0.0, 0.0)),
        Some(old_user.id()),
    );
    let latest_user = factory.message(user_message("latest user before tool result"), Some(old_assistant.id()));
    let assistant = factory.message(
        tool_call_message(
            "read",
            "tool-1",
            json!({"path": "large.txt"}),
            usage(100.0, 50.0, 0.0, 0.0),
        ),
        Some(latest_user.id()),
    );
    let tool_result = factory.message(
        tool_result_message("tool-1", "read", &"x".repeat(40_000)),
        Some(assistant.id()),
    );
    let entries = vec![old_user, old_assistant, latest_user, assistant, tool_result];

    let result = find_cut_point(&entries, 0.0, entries.len() as f64, 1.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 3.0);
    assert_eq!(result.turn_start_index, 2.0);
    assert_eq!(role(entries[3].message().unwrap()), "assistant");
    assert!(result.is_split_turn);
}

#[test]
fn hidden_shell_executions_do_not_count_as_retained_context() {
    let mut factory = EntryFactory::new();
    let old_user = factory.message(user_message("old context"), None);
    let recent_user = factory.message(user_message("visible context"), Some(old_user.id()));
    let hidden_bash: AgentMessage = serde_json::from_value(json!({
        "role": "bashExecution",
        "command": "secret command",
        "output": "hidden output",
        "excludeFromContext": true,
        "timestamp": 1
    }))
    .expect("bash execution message must deserialize");
    let hidden_bash = factory.message(hidden_bash, Some(recent_user.id()));
    let entries = vec![old_user, recent_user, hidden_bash];

    assert_eq!(estimate_tokens(entries[2].message().unwrap()), 0.0);
    let result = find_cut_point(&entries, 0.0, 3.0, 1.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 1.0);
}

#[test]
fn prepares_compaction_without_summarizing_the_latest_active_user_turn_start() {
    let mut factory = EntryFactory::new();
    let old_user = factory.message(user_message("old user"), None);
    let old_assistant = factory.message(
        assistant_message("old assistant", usage(100.0, 50.0, 0.0, 0.0)),
        Some(old_user.id()),
    );
    let latest_user = factory.message(user_message("latest user must stay verbatim"), Some(old_assistant.id()));
    let assistant = factory.message(
        assistant_message(&"x".repeat(40_000), usage(100.0, 50.0, 0.0, 0.0)),
        Some(latest_user.id()),
    );
    let preparation = prepare_compaction(
        &[old_user, old_assistant, latest_user.clone(), assistant.clone()],
        &settings(16384.0, 1.0),
    )
    .expect("preparation must not fail")
    .expect("preparation must be defined");

    assert!(
        !preparation
            .messages_to_summarize
            .contains(latest_user.message().unwrap())
    );
    assert!(
        preparation
            .turn_prefix_messages
            .contains(latest_user.message().unwrap())
    );
    assert_eq!(preparation.first_kept_entry_id, *assistant.id());
    assert!(preparation.is_split_turn);
}

#[test]
fn prepares_a_split_turn_for_repeated_ordinary_sized_tool_cycles() {
    let result_text = "x".repeat(4_000);
    let mut factory = EntryFactory::new();
    let entries = create_repeated_tool_cycle_entries(&mut factory, 24, &result_text);
    let preparation = prepare_compaction(&entries, &DEFAULT_COMPACTION_SETTINGS)
        .expect("preparation must not fail")
        .expect("preparation must be defined");

    assert!(preparation.is_split_turn);
    assert_eq!(role(&preparation.turn_prefix_messages[0]), "user");
    assert!(preparation.turn_prefix_messages.len() > 1);

    let first_kept = entries
        .iter()
        .position(|entry| entry.id() == &preparation.first_kept_entry_id)
        .expect("retained tail must come from an entry");
    assert!(first_kept > 0);
    assert_eq!(role(entries[first_kept].message().unwrap()), "assistant");
    expect_kept_tool_results_follow_calls(&entries, first_kept, &result_text);
}

#[test]
fn does_not_prepare_a_short_single_active_turn() {
    let mut factory = EntryFactory::new();
    let user = factory.message(user_message("short turn"), None);
    let assistant = factory.message(
        tool_call_message("ordinary_tool", "short-tool", json!({}), usage(100.0, 50.0, 0.0, 0.0)),
        Some(user.id()),
    );
    let tool_result = factory.message(
        tool_result_message("short-tool", "ordinary_tool", "short result"),
        Some(assistant.id()),
    );

    assert!(
        prepare_compaction(&[user, assistant, tool_result], &DEFAULT_COMPACTION_SETTINGS)
            .expect("preparation must not fail")
            .is_none()
    );
}

#[test]
fn covers_cut_point_and_turn_start_edge_cases() {
    let mut factory = EntryFactory::new();
    let thinking = factory.thinking_level("high", None);
    let model_change = factory.model_change("openai", "gpt-4", Some(thinking.id()));
    assert_eq!(
        find_cut_point(&[thinking.clone(), model_change.clone()], 0.0, 2.0, 1.0).unwrap(),
        CutPointResult {
            first_kept_entry_index: 0.0,
            turn_start_index: -1.0,
            is_split_turn: false,
        }
    );

    let branch_summary = factory.branch_summary("branch", "branch summary", Some(model_change.id()));
    assert_eq!(
        find_turn_start_index(&[thinking.clone(), branch_summary.clone()], 1.0, 0.0).unwrap(),
        1.0
    );

    let custom_message = factory.message(
        AgentMessage::Custom(
            (Map::from_iter([
                ("role".to_owned(), json!("custom")),
                ("customType".to_owned(), json!("note")),
                ("content".to_owned(), json!("custom content")),
                ("display".to_owned(), json!(true)),
                ("timestamp".to_owned(), json!(1)),
            ]))
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
        ),
        Some(branch_summary.id()),
    );
    assert_eq!(
        find_turn_start_index(&[thinking.clone(), custom_message], 1.0, 0.0).unwrap(),
        1.0
    );
    assert_eq!(
        find_turn_start_index(&[thinking.clone(), model_change], 1.0, 0.0).unwrap(),
        -1.0
    );

    let result = find_cut_point(&[thinking, branch_summary], 0.0, 2.0, 1.0).unwrap();
    assert_eq!(result.first_kept_entry_index, 0.0);

    let tool_result = factory.message(tool_result_message("call-1", "read", "tool output"), None);
    assert_eq!(
        find_cut_point(&[tool_result], 0.0, 1.0, 1.0).unwrap(),
        CutPointResult {
            first_kept_entry_index: 0.0,
            turn_start_index: -1.0,
            is_split_turn: false,
        }
    );

    let user = factory.message(user_message("user"), None);
    let compaction = factory.compaction("summary", Some(user.id()), &"missing".into());
    let assistant = factory.message(
        assistant_message("assistant", usage(100.0, 50.0, 0.0, 0.0)),
        Some(compaction.id()),
    );
    assert_eq!(
        find_cut_point(&[user, compaction, assistant], 0.0, 3.0, 1.0)
            .unwrap()
            .first_kept_entry_index,
        2.0
    );
}

#[test]
fn estimates_tokens_and_context_usage_across_supported_message_roles() {
    let mock_usage = usage(10.0, 5.0, 3.0, 2.0);
    let assistant = assistant_message("assistant", mock_usage.clone());
    let assistant_with_thinking_and_tool = assistant_message_with(
        vec![
            AssistantContent::Thinking(ThinkingContent::new("thinking")),
            AssistantContent::ToolCall(ToolCall::new(
                "call-1",
                "read",
                Map::from_iter([("path".to_owned(), json!("file.ts"))])
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
            )),
        ],
        mock_usage.clone(),
    );
    let custom_string = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("custom")),
            ("customType".to_owned(), json!("note")),
            ("content".to_owned(), json!("custom text")),
            ("display".to_owned(), json!(true)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let tool_result_with_image = AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "call-1".to_owned(),
        tool_name: "read".to_owned(),
        content: vec![
            TextOrImageContent::Text(TextContent::new("tool text")),
            TextOrImageContent::Image(pi_ai::types::ImageContent::new("abc", "image/png")),
        ],
        details: None,
        is_error: false,
        timestamp: 1.0,
    });
    let bash_execution = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("bashExecution")),
            ("command".to_owned(), json!("npm run check")),
            ("output".to_owned(), json!("ok")),
            ("exitCode".to_owned(), json!(0)),
            ("cancelled".to_owned(), json!(false)),
            ("truncated".to_owned(), json!(false)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let branch_summary = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("branchSummary")),
            ("summary".to_owned(), json!("branch")),
            ("fromId".to_owned(), json!("x")),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );
    let compaction_summary = AgentMessage::Custom(
        (Map::from_iter([
            ("role".to_owned(), json!("compactionSummary")),
            ("summary".to_owned(), json!("compact")),
            ("tokensBefore".to_owned(), json!(123)),
            ("timestamp".to_owned(), json!(1)),
        ]))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    );

    assert_eq!(estimate_tokens(&user_message("plain user")), 3.0);
    assert_eq!(estimate_tokens(&assistant_with_thinking_and_tool), 8.0);
    assert_eq!(estimate_tokens(&custom_string), 3.0);
    assert_eq!(estimate_tokens(&tool_result_with_image), 1203.0);
    assert_eq!(estimate_tokens(&bash_execution), 4.0);
    assert_eq!(estimate_tokens(&branch_summary), 2.0);
    assert_eq!(estimate_tokens(&compaction_summary), 2.0);
    assert_eq!(
        estimate_tokens(&AgentMessage::Custom(
            (Map::from_iter([
                ("role".to_owned(), json!("unknown")),
                ("timestamp".to_owned(), json!(1)),
            ]))
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>()
        )),
        0.0
    );

    assert_assistant_and_context_usage(assistant, mock_usage);
}

#[test]
fn hidden_bash_output_after_usage_does_not_inflate_context_estimation() {
    let hidden_bash: AgentMessage = serde_json::from_value(json!({
        "role": "bashExecution",
        "command": "cat huge.log",
        "output": "x".repeat(400_000),
        "exitCode": 0,
        "cancelled": false,
        "truncated": false,
        "excludeFromContext": true,
        "timestamp": 2
    }))
    .expect("hidden bash message must deserialize");
    let estimate = estimate_context_tokens(&[
        user_message("Hello"),
        assistant_message("Hi", usage(900.0, 100.0, 0.0, 0.0)),
        hidden_bash,
    ]);

    assert_eq!(
        estimate,
        ContextUsageEstimate {
            tokens: 1_000.0,
            usage_tokens: 1_000.0,
            trailing_tokens: 0.0,
            last_usage_index: Some(1.0),
        }
    );
}

#[test]
fn builds_session_context_with_a_compaction_entry() {
    let mut factory = EntryFactory::new();
    let u1 = factory.message(user_message("1"), None);
    let a1 = factory.message(assistant_message("a", usage(100.0, 50.0, 0.0, 0.0)), Some(u1.id()));
    let u2 = factory.message(user_message("2"), Some(a1.id()));
    let a2 = factory.message(assistant_message("b", usage(100.0, 50.0, 0.0, 0.0)), Some(u2.id()));
    let compaction = factory.compaction("Summary of 1,a,2,b", Some(a2.id()), u2.id());
    let u3 = factory.message(user_message("3"), Some(compaction.id()));
    let a3 = factory.message(assistant_message("c", usage(100.0, 50.0, 0.0, 0.0)), Some(u3.id()));

    let loaded = build_session_context(&[u1, a1, u2, a2, compaction, u3, a3]).unwrap();
    assert_eq!(loaded.messages.len(), 5);
    assert_eq!(
        loaded
            .messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        ["compactionSummary", "user", "assistant", "user", "assistant"]
    );
}

#[test]
fn tracks_model_and_thinking_level_changes_in_built_context() {
    let mut factory = EntryFactory::new();
    let user = factory.message(user_message("1"), None);
    let model_change = factory.model_change("openai", "gpt-4", Some(user.id()));
    let assistant = factory.message(
        assistant_message("a", usage(100.0, 50.0, 0.0, 0.0)),
        Some(model_change.id()),
    );
    let thinking_change = factory.thinking_level("high", Some(assistant.id()));

    let loaded = build_session_context(&[user, model_change, assistant, thinking_change]).unwrap();
    assert_eq!(
        loaded.model,
        Some(pi_agent_core::harness::session::SessionModel {
            provider: "anthropic".into(),
            model_id: "claude-sonnet-4-5".into(),
        })
    );
    assert_eq!(loaded.thinking_level, "high");
}

#[test]
fn prepares_compaction_using_the_latest_compaction_summary_as_previous_summary() {
    let mut factory = EntryFactory::new();
    let u1 = factory.message(user_message("user msg 1"), None);
    let a1 = factory.message(
        assistant_message("assistant msg 1", usage(100.0, 50.0, 0.0, 0.0)),
        Some(u1.id()),
    );
    let u2 = factory.message(user_message("user msg 2"), Some(a1.id()));
    let a2 = factory.message(
        assistant_message("assistant msg 2", usage(5000.0, 1000.0, 0.0, 0.0)),
        Some(u2.id()),
    );
    let compaction1 = factory.compaction("First summary", Some(a2.id()), &"missing".into());
    let u3 = factory.message(user_message("user msg 3"), Some(compaction1.id()));
    let a3 = factory.message(
        assistant_message("assistant msg 3", usage(8000.0, 2000.0, 0.0, 0.0)),
        Some(u3.id()),
    );
    let u4 = factory.message(user_message("user msg 4"), Some(a3.id()));
    let a4 = factory.message(
        assistant_message("assistant msg 4", usage(100.0, 50.0, 0.0, 0.0)),
        Some(u4.id()),
    );
    let path_entries = vec![u1, a1, u2, a2, compaction1, u3, a3, u4, a4];

    let preparation = prepare_compaction(&path_entries, &settings(16384.0, 1.0))
        .expect("preparation must not fail")
        .expect("preparation must be defined");
    assert_eq!(
        preparation.previous_summary.as_ref(),
        Some(&JsString::from("First summary"))
    );
    assert!(
        path_entries
            .iter()
            .any(|entry| entry.id() == &preparation.first_kept_entry_id)
    );
    let context = build_session_context(&path_entries).unwrap();
    assert_eq!(
        preparation.tokens_before,
        estimate_context_tokens(&context.messages).tokens
    );
}

#[test]
fn carries_previous_compactions_kept_entries_into_the_next_preparation() {
    let mut factory = EntryFactory::new();
    let retained_user = user_message("retained user");
    let retained_assistant = assistant_message("retained assistant", usage(100.0, 50.0, 0.0, 0.0));
    let retained_user_entry = factory.message(retained_user.clone(), None);
    let retained_assistant_entry = factory.message(retained_assistant.clone(), Some(retained_user_entry.id()));
    let compaction = factory.compaction(
        "previous summary",
        Some(retained_assistant_entry.id()),
        retained_user_entry.id(),
    );
    let user = factory.message(user_message("new user"), Some(compaction.id()));
    let assistant = factory.message(
        assistant_message("new assistant", usage(100.0, 50.0, 0.0, 0.0)),
        Some(user.id()),
    );

    let path = [
        retained_user_entry,
        retained_assistant_entry,
        compaction,
        user.clone(),
        assistant.clone(),
    ];
    let preparation = prepare_compaction(&path, &settings(100.0, 1.0))
        .expect("preparation must not fail")
        .expect("preparation must be defined");
    assert_eq!(
        preparation.previous_summary.as_ref(),
        Some(&JsString::from("previous summary"))
    );

    let mut all = preparation.messages_to_summarize.clone();
    all.extend(preparation.turn_prefix_messages.clone());
    let first_kept = path
        .iter()
        .position(|entry| entry.id() == &preparation.first_kept_entry_id)
        .unwrap();
    all.extend(path[first_kept..].iter().filter_map(Entry::message).cloned());
    assert_eq!(
        all,
        vec![
            retained_user,
            retained_assistant,
            user.message().unwrap().clone(),
            assistant.message().unwrap().clone(),
        ]
    );
}

#[test]
fn estimates_tokens_when_previous_compaction_usage_is_stale() {
    let mut factory = EntryFactory::new();
    let retained_user = factory.message(user_message("retained user"), None);
    let retained_assistant = factory.message(
        assistant_message("retained assistant", usage(9000.0, 1000.0, 0.0, 0.0)),
        Some(retained_user.id()),
    );
    let compaction = factory.compaction("previous summary", Some(retained_assistant.id()), retained_user.id());
    let new_user = factory.message(user_message("new turn"), Some(compaction.id()));
    let path = [retained_user, retained_assistant, compaction, new_user];
    let preparation = prepare_compaction(&path, &settings(100.0, 1.0))
        .expect("preparation must not fail")
        .expect("preparation must be defined");
    let context = build_session_context(&path).expect("context must build");
    let estimated_tokens: f64 = context.messages.iter().map(estimate_tokens).sum();

    assert_eq!(preparation.tokens_before, estimated_tokens);
    assert_ne!(
        preparation.tokens_before,
        estimate_context_tokens(&context.messages).tokens
    );
}

#[test]
fn prepares_split_turn_compaction_with_prior_file_operation_details() {
    let mut factory = EntryFactory::new();
    let u1 = factory.message(user_message("user msg 1"), None);
    let a1 = factory.message(
        tool_call_message(
            "write",
            "tool-1",
            json!({"path": "written.ts"}),
            usage(100.0, 50.0, 0.0, 0.0),
        ),
        Some(u1.id()),
    );
    let mut compaction1 = factory.compaction("First summary", Some(a1.id()), &"missing".into());
    let mut raw = compaction1.value();
    raw.as_object_mut().unwrap().insert(
        "details".into(),
        JsValue::from(json!({
            "readFiles": ["old-read.ts"], "modifiedFiles": ["old-edit.ts", "written.ts"]
        })),
    );
    compaction1 = Entry::from_value(raw).unwrap();
    let mut branch_summary = factory.branch_summary("branch", "branch summary", Some(compaction1.id()));
    let mut raw = branch_summary.value();
    raw.as_object_mut().unwrap().insert(
        "details".into(),
        JsValue::from(json!({
            "readFiles": ["branch-read.ts"], "modifiedFiles": ["branch-edit.ts"]
        })),
    );
    branch_summary = Entry::from_value(raw).unwrap();
    let u2 = factory.message(user_message("large turn"), Some(branch_summary.id()));
    let prefix_assistant = factory.message(
        assistant_message("early assistant work", usage(100.0, 50.0, 0.0, 0.0)),
        Some(u2.id()),
    );
    let tool_result = factory.message(
        tool_result_message("tool-1", "write", "tool result"),
        Some(prefix_assistant.id()),
    );
    let suffix_assistant = factory.message(
        assistant_message("recent assistant work", usage(100.0, 50.0, 0.0, 0.0)),
        Some(tool_result.id()),
    );

    let preparation = prepare_compaction(
        &[
            u1,
            a1,
            compaction1,
            branch_summary,
            u2,
            prefix_assistant,
            tool_result,
            suffix_assistant,
        ],
        &settings(100.0, 1.0),
    )
    .expect("preparation must not fail")
    .expect("preparation must be defined");

    assert_eq!(
        preparation.previous_summary.as_ref(),
        Some(&JsString::from("First summary"))
    );
    assert!(preparation.is_split_turn);
    assert_eq!(
        preparation.turn_prefix_messages.iter().map(role).collect::<Vec<_>>(),
        ["user", "assistant", "toolResult"]
    );
    assert!(preparation.file_ops.read.contains("old-read.ts"));
    assert!(preparation.file_ops.edited.contains("old-edit.ts"));
    assert!(preparation.file_ops.edited.contains("written.ts"));
    assert!(preparation.file_ops.read.contains("branch-read.ts"));
    assert!(preparation.file_ops.edited.contains("branch-edit.ts"));
}

#[test]
fn does_not_prepare_compaction_when_there_is_nothing_valid_to_compact() {
    let mut factory = EntryFactory::new();
    let compaction = factory.compaction("already compacted", None, &"missing".into());
    assert!(
        prepare_compaction(&[compaction], &DEFAULT_COMPACTION_SETTINGS)
            .expect("preparation must not fail")
            .is_none()
    );
    assert!(
        prepare_compaction(&[], &DEFAULT_COMPACTION_SETTINGS)
            .expect("preparation must not fail")
            .is_none()
    );
}
