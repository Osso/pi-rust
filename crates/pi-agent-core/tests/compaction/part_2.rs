//! Compaction settings and summary generation.

use super::*;

#[test]
fn default_compaction_settings_match_the_source_values() {
    assert_eq!(
        DEFAULT_COMPACTION_SETTINGS,
        CompactionSettings {
            enabled: true,
            reserve_tokens: 16384.0,
            keep_recent_messages: 20.0,
        }
    );
}

#[test]
fn context_usage_estimate_fields_remain_publicly_mutable() {
    let mut estimate = ContextUsageEstimate {
        tokens: 1.0,
        usage_tokens: 2.0,
        trailing_tokens: 3.0,
        last_usage_index: None,
    };
    estimate.last_usage_index = Some(4.0);
    assert_eq!(estimate.last_usage_index, Some(4.0));
}

#[test]
fn compaction_details_fields_remain_publicly_mutable() {
    let mut details = CompactionDetails {
        read_files: vec![JsString::from("a")],
        modified_files: Vec::new(),
    };
    details.modified_files.push(JsString::from("b"));
    assert_eq!(details.modified_files, ["b"]);
}

// ---------------------------------------------------------------------------
// Summary generation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ignores_reasoning_for_summary_generation_like_frozen() {
    let messages = vec![user_message("Summarize this.")];
    let log: CallLog = Arc::default();

    let (reasoning_faux, reasoning_model) = create_faux_model(true, 8192.0);
    let models = registered_models(&reasoning_faux);
    reasoning_faux.set_responses(scripted_responses(Arc::clone(&log), vec!["## Goal\nTest summary"]));
    let mut options = summary_options(&messages, &models, &reasoning_model, 2000.0);
    options.thinking_level = Some(ThinkingLevel::Medium);
    generate_summary(&options).await.expect("summary must succeed");
    assert_eq!(log.lock().unwrap()[0].reasoning, None);

    let (off_faux, off_model) = create_faux_model(true, 8192.0);
    let models = registered_models(&off_faux);
    off_faux.set_responses(scripted_responses(Arc::clone(&log), vec!["## Goal\nTest summary"]));
    let mut options = summary_options(&messages, &models, &off_model, 2000.0);
    options.thinking_level = Some(ThinkingLevel::Off);
    generate_summary(&options).await.expect("summary must succeed");
    assert_eq!(log.lock().unwrap()[1].reasoning, None);

    let (plain_faux, plain_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&plain_faux);
    plain_faux.set_responses(scripted_responses(Arc::clone(&log), vec!["## Goal\nTest summary"]));
    let mut options = summary_options(&messages, &models, &plain_model, 2000.0);
    options.thinking_level = Some(ThinkingLevel::Medium);
    generate_summary(&options).await.expect("summary must succeed");
    assert_eq!(log.lock().unwrap()[2].reasoning, None);
}

#[tokio::test]
async fn includes_previous_summaries_and_custom_instructions_in_generate_summary_prompts() {
    let messages = vec![user_message("Summarize this.")];
    let log: CallLog = Arc::default();
    let (faux, model) = create_faux_model(false, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(scripted_responses(Arc::clone(&log), vec!["## Goal\nTest summary"]));

    let mut options = summary_options(&messages, &models, &model, 2000.0);
    let options_custom_instructions = JsString::from("focus");
    options.custom_instructions = Some(&options_custom_instructions);
    let options_previous_summary = JsString::from("old summary");
    options.previous_summary = Some(&options_previous_summary);
    let summary = generate_summary(&options).await.expect("summary must succeed");
    assert!(summary.contains("Test summary"));
    let prompt = &log.lock().unwrap()[0].prompt;
    assert!(prompt.contains("<previous-summary>\nold summary\n</previous-summary>"));
    assert!(prompt.contains("Additional focus: focus"));
}

#[tokio::test]
async fn preserves_the_string_result_from_generate_summary() {
    let messages = vec![user_message("Summarize this.")];
    let (faux, model) = create_faux_model(false, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(vec![scripted_message("## Goal\nTest summary")]);

    let options = summary_options(&messages, &models, &model, 2000.0);
    assert_eq!(
        generate_summary(&options).await.expect("summary must succeed"),
        "## Goal\nTest summary"
    );
}

#[tokio::test]
async fn returns_error_results_for_failed_or_aborted_summary_generations() {
    let messages = vec![user_message("Summarize this.")];

    let (error_faux, error_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&error_faux);
    error_faux.set_responses(vec![scripted_failure(StopReason::Error, "boom")]);
    let error = generate_summary(&summary_options(&messages, &models, &error_model, 2000.0))
        .await
        .expect_err("summary must fail");
    assert_eq!(
        error.code,
        pi_agent_core::harness::CompactionErrorCode::SummarizationFailed
    );
    assert_eq!(error.message, "Summarization failed: boom");

    let (length_faux, length_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&length_faux);
    length_faux.set_responses(vec![scripted_failure(StopReason::Length, "partial summary")]);
    let error = generate_summary(&summary_options(&messages, &models, &length_model, 2000.0))
        .await
        .expect_err("length-stopped summary must fail");
    assert_eq!(
        error.message,
        "Summarization failed: generation hit the token cap and the summary is incomplete"
    );

    let (aborted_faux, aborted_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&aborted_faux);
    aborted_faux.set_responses(vec![scripted_failure(StopReason::Aborted, "stopped")]);
    let error = generate_summary(&summary_options(&messages, &models, &aborted_model, 2000.0))
        .await
        .expect_err("summary must fail");
    assert_eq!(error.code, pi_agent_core::harness::CompactionErrorCode::Aborted);
    assert_eq!(error.message, "stopped");
}

#[tokio::test]
async fn clamps_compaction_summary_max_tokens_to_the_model_output_cap() {
    let messages = vec![user_message("Summarize this.")];
    let log: CallLog = Arc::default();
    let (faux, model) = create_faux_model(false, 128000.0);
    let models = registered_models(&faux);
    faux.set_responses(scripted_responses(
        Arc::clone(&log),
        vec!["## Goal\nTest summary", "## Goal\nTest summary"],
    ));

    let mut preparation = preparation(messages, settings(500000.0, 20000.0));
    preparation.turn_prefix_messages = preparation.messages_to_summarize.clone();
    preparation.is_split_turn = true;
    preparation.tokens_before = 600000.0;

    compact(&preparation, &models, &model, &CompactOptions::default())
        .await
        .expect("compaction must succeed");

    let calls = log.lock().unwrap().clone();
    assert_eq!(
        calls.iter().map(|call| call.max_tokens).collect::<Vec<_>>(),
        [Some(128000.0), Some(128000.0)]
    );
    assert_eq!(
        calls.iter().map(|call| call.cache_retention).collect::<Vec<_>>(),
        [None, None]
    );
    assert_eq!(calls[0].session_id, None);
    assert_eq!(calls[1].session_id, None);
}

#[tokio::test]
async fn returns_compaction_error_results_without_throwing() {
    let messages = vec![user_message("Summarize this.")];
    let (faux, model) = create_faux_model(false, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(vec![scripted_failure(StopReason::Error, "history failed")]);

    let error = compact(
        &preparation(messages, settings(2000.0, 20.0)),
        &models,
        &model,
        &CompactOptions::default(),
    )
    .await
    .expect_err("compaction must fail");
    assert_eq!(
        error.code,
        pi_agent_core::harness::CompactionErrorCode::SummarizationFailed
    );
    assert_eq!(error.message, "Summarization failed: history failed");
}

#[tokio::test]
async fn combines_text_for_split_turn_compaction_summaries() {
    let messages = vec![user_message("Summarize this.")];
    let (_, model) = create_faux_model(false, 8192.0);

    let history_usage = usage(1.0, 2.0, 3.0, 4.0);
    let turn_prefix_usage = usage(5.0, 6.0, 7.0, 8.0);
    let mut history_response = faux_assistant_message("history summary", FauxAssistantMessageOptions::default());
    history_response.usage = history_usage;
    let mut turn_prefix_response =
        faux_assistant_message("turn prefix summary", FauxAssistantMessageOptions::default());
    turn_prefix_response.usage = turn_prefix_usage;
    let models = ScriptedModels::new(vec![history_response, turn_prefix_response]);

    let mut preparation = preparation(messages, settings(2000.0, 20.0));
    preparation.turn_prefix_messages = preparation.messages_to_summarize.clone();
    preparation.is_split_turn = true;

    let result = compact(&preparation, &models, &model, &CompactOptions::default())
        .await
        .expect("compaction must succeed");
    assert_eq!(
        result.summary,
        "history summary\n\n---\n\n**Turn Context (split turn):**\n\nturn prefix summary"
    );
}

#[tokio::test]
async fn ignores_reasoning_for_turn_prefix_summaries_like_frozen() {
    let messages = vec![user_message("Summarize this.")];
    let log: CallLog = Arc::default();
    let (faux, model) = create_faux_model(true, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(scripted_responses(
        Arc::clone(&log),
        vec!["## Original Request\nTest summary"],
    ));

    let mut preparation = preparation(messages, settings(2000.0, 20.0));
    preparation.turn_prefix_messages = std::mem::take(&mut preparation.messages_to_summarize);
    preparation.is_split_turn = true;

    let options = CompactOptions {
        thinking_level: Some(ThinkingLevel::High),
        ..Default::default()
    };
    compact(&preparation, &models, &model, &options)
        .await
        .expect("compaction must succeed");

    assert_eq!(log.lock().unwrap()[0].reasoning, None);
}

#[tokio::test]
async fn returns_turn_prefix_compaction_errors_without_throwing() {
    let messages = vec![user_message("Summarize this.")];
    let (faux, model) = create_faux_model(false, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(vec![scripted_failure(StopReason::Error, "prefix failed")]);

    let mut preparation = preparation(messages, settings(2000.0, 20.0));
    preparation.turn_prefix_messages = std::mem::take(&mut preparation.messages_to_summarize);
    preparation.is_split_turn = true;

    let error = compact(&preparation, &models, &model, &CompactOptions::default())
        .await
        .expect_err("compaction must fail");
    assert_eq!(
        error.code,
        pi_agent_core::harness::CompactionErrorCode::SummarizationFailed
    );
    assert_eq!(error.message, "Turn prefix summarization failed: prefix failed");

    let (aborted_faux, aborted_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&aborted_faux);
    aborted_faux.set_responses(vec![scripted_failure(StopReason::Aborted, "prefix stopped")]);
    let error = compact(&preparation, &models, &aborted_model, &CompactOptions::default())
        .await
        .expect_err("compaction must fail");
    assert_eq!(error.code, pi_agent_core::harness::CompactionErrorCode::Aborted);
    assert_eq!(error.message, "prefix stopped");

    let (length_faux, length_model) = create_faux_model(false, 8192.0);
    let models = registered_models(&length_faux);
    length_faux.set_responses(vec![scripted_failure(StopReason::Length, "partial prefix")]);
    let error = compact(&preparation, &models, &length_model, &CompactOptions::default())
        .await
        .expect_err("length-stopped prefix must fail");
    assert_eq!(
        error.message,
        "Turn prefix summarization failed: generation hit the token cap and the summary is incomplete"
    );
}

#[tokio::test]
async fn carries_a_previous_summary_into_split_turn_compaction() {
    let (faux, model) = create_faux_model(false, 8192.0);
    let log: CallLog = Arc::default();
    let models = registered_models(&faux);
    faux.set_responses(scripted_responses(Arc::clone(&log), vec!["turn summary"]));

    let mut preparation = preparation(vec![user_message("initial")], settings(2000.0, 1.0));
    preparation.messages_to_summarize.clear();
    preparation.turn_prefix_messages = vec![user_message("prefix")];
    preparation.previous_summary = Some("previous history".into());
    preparation.is_split_turn = true;
    let custom_instructions = JsString::from("focus on unresolved work");
    let options = CompactOptions {
        custom_instructions: Some(&custom_instructions),
        ..Default::default()
    };
    let result = compact(&preparation, &models, &model, &options)
        .await
        .expect("compaction must succeed");

    assert!(
        result
            .summary
            .starts_with("previous history\n\n---\n\n**Turn Context (split turn):**")
    );
    assert!(
        log.lock().unwrap()[0]
            .prompt
            .contains("Additional focus: focus on unresolved work")
    );
}

#[tokio::test]
async fn returns_a_compaction_result_with_file_details() {
    let mut factory = EntryFactory::new();
    let u1 = factory.message(user_message("read a file"), None);
    let a1 = factory.message(
        tool_call_message(
            "read",
            "tool-1",
            json!({"path": "src/index.ts"}),
            usage(1000.0, 200.0, 0.0, 0.0),
        ),
        Some(u1.id()),
    );
    let u2 = factory.message(user_message("continue"), Some(a1.id()));
    let a2 = factory.message(assistant_message("done", usage(4000.0, 500.0, 0.0, 0.0)), Some(u2.id()));
    let preparation = prepare_compaction(&[u1, a1, u2, a2], &settings(16384.0, 3.0))
        .expect("preparation must not fail")
        .expect("preparation must be defined");

    let (faux, model) = create_faux_model(false, 8192.0);
    let models = registered_models(&faux);
    faux.set_responses(vec![scripted_message("## Goal\nTest summary")]);
    let result = compact(&preparation, &models, &model, &CompactOptions::default())
        .await
        .expect("compaction must succeed");

    assert!(!result.summary.is_empty());
    assert!(result.duration_ms.is_some_and(|duration| duration >= 0.0));
    assert_eq!(result.first_kept_entry_id, preparation.first_kept_entry_id);
    assert_eq!(
        result.details,
        Some(CompactionDetails {
            read_files: Vec::new(),
            modified_files: Vec::new(),
        })
    );
    assert_eq!(result.tokens_before, preparation.tokens_before);
}

#[test]
fn compaction_number_indices_preserve_empty_loop_results() {
    let mut factory = EntryFactory::new();
    let entries = [factory.message(user_message("request"), None)];
    for (entry, start) in [
        (f64::NAN, 0.0),
        (0.0, f64::NAN),
        (f64::NEG_INFINITY, 0.0),
        (0.5, 1.0),
        (-1.0, 0.0),
        (0.0, f64::INFINITY),
    ] {
        assert_eq!(
            find_turn_start_index(&entries, entry, start).unwrap(),
            -1.0,
            "entry={entry}, start={start}"
        );
    }
    let negative_zero = find_turn_start_index(&entries, -0.0, 0.0).unwrap();
    assert_eq!(negative_zero.to_bits(), (-0.0_f64).to_bits());
    for (start, end) in [
        (f64::NAN, 1.0),
        (0.0, f64::NAN),
        (f64::INFINITY, 1.0),
        (0.0, f64::NEG_INFINITY),
        (0.5, 0.0),
        (-1.0, -2.0),
        (-0.0, 0.0),
        (1.0, 1.0),
    ] {
        let result = find_cut_point(&entries, start, end, 1.0).unwrap();
        if start.is_nan() {
            assert!(result.first_kept_entry_index.is_nan());
        } else {
            assert_eq!(
                result.first_kept_entry_index.to_bits(),
                start.to_bits(),
                "start={start}, end={end}"
            );
        }
        assert_eq!(result.turn_start_index, -1.0);
        assert!(!result.is_split_turn);
    }
    assert_eq!(
        find_cut_point(&[], 0.0, 0.0, 1.0).unwrap(),
        CutPointResult {
            first_kept_entry_index: 0.0,
            turn_start_index: -1.0,
            is_split_turn: false,
        }
    );
}

#[test]
fn compaction_number_indices_report_missing_entries() {
    let mut factory = EntryFactory::new();
    let entries = [factory.message(user_message("request"), None)];
    for (entry, start, expected) in [
        (0.5, 0.0, "0.5"),
        (1.0, 0.0, "1"),
        (-1.0, -1.0, "-1"),
        (f64::INFINITY, 0.0, "Infinity"),
        (f64::NEG_INFINITY, f64::NEG_INFINITY, "-Infinity"),
    ] {
        let error = find_turn_start_index(&entries, entry, start).unwrap_err();
        assert_eq!(error.name, "Error");
        assert_eq!(
            error.message,
            JsString::from(format!("Missing session entry at index {expected}"))
        );
    }
    for (start, end, expected) in [
        (0.0, 1.5, "0.5"),
        (0.0, 2.0, "1"),
        (-1.0, 1.0, "-1"),
        (0.0, f64::INFINITY, "Infinity"),
        (0.5, 1.0, "0.5"),
    ] {
        let error = find_cut_point(&entries, start, end, 1.0).unwrap_err();
        assert_eq!(error.name, "Error");
        assert_eq!(
            error.message,
            JsString::from(format!("Missing session entry at index {expected}"))
        );
    }
    let error = find_turn_start_index(&[], -0.0, 0.0).unwrap_err();
    assert_eq!(error.name, "Error");
    assert_eq!(error.message, "Missing session entry at index 0");
}
