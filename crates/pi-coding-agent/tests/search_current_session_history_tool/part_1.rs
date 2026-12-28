use super::*;

#[tokio::test]
async fn matches_user_and_assistant_messages() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("list-skills", 1))
        .expect("append user");
    manager
        .append_message(assistant_message(
            "Available skills include reddit and /tmp/pi-clipboard-image.png",
            2,
        ))
        .expect("append assistant");
    let manager = Arc::new(Mutex::new(manager));

    let user_match = search(&manager, json!({ "query": "list-skills" })).await;
    let assistant_match = search(&manager, json!({ "query": "reddit" })).await;

    assert_eq!(details(&user_match)["totalMatches"], json!(1));
    assert_eq!(details(&user_match)["entries"][0]["role"], json!("user"));
    assert_eq!(details(&user_match)["entries"][0]["content"], json!("list-skills"));
    assert_eq!(details(&user_match)["entries"][0]["matched"], json!(true));
    assert_eq!(details(&assistant_match)["totalMatches"], json!(1));
    assert_eq!(details(&assistant_match)["entries"][0]["role"], json!("assistant"));
}

#[tokio::test]
async fn hosted_search_results_are_searchable_after_reopening_transcript() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager.append_message(user_message("Find a garden", 1)).unwrap();
    let legacy = assistant_message("Previous answer", 2);
    manager.append_message(legacy.clone()).unwrap();
    let mut hosted = AssistantMessage::empty("anthropic-messages", "proxy", "claude-opus-5-5", 3.0);
    for raw in [
        json!({"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"garden hours"}}),
        json!({"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
            {"type":"web_search_result","title":"City Garden Hours","url":"https://example.org/garden","encrypted_content":HOSTED_RESULT_TOKEN}]}),
    ] {
        hosted.content.push(AssistantContent::HostedTool(Box::new(
            pi_ai::types::HostedToolContent::new(raw),
        )));
    }
    hosted
        .content
        .push(AssistantContent::Text(TextContent::new("A garden answer")));
    let hosted = AgentMessage::Assistant(Box::new(hosted));
    manager.append_message(hosted.clone()).unwrap();
    let path = manager.get_session_file().cloned().unwrap();
    drop(manager);
    let transcript_path = path.to_utf8().unwrap();
    let original_bytes = std::fs::read(&transcript_path).unwrap();
    let manager = SessionManager::open(&path, None, None).unwrap();
    let context = manager.build_session_context();
    assert_eq!(context.messages[1], legacy);
    assert_eq!(context.messages[2], hosted);
    let manager = Arc::new(Mutex::new(manager));
    for query in ["garden hours", "CITY GARDEN HOURS", "https://example.org/garden"] {
        let result = search(&manager, json!({"query":query})).await;
        assert_eq!(details(&result)["totalMatches"], json!(1), "{query}");
        assert_hosted_history_summary(&result, true);
    }
    let result = search(&manager, json!({"query":"City Garden Hours", "context_entries":1})).await;
    assert_eq!(details(&result)["entries"].as_array().unwrap().len(), 2);
    assert_hosted_history_summary(&result, true);
    let result = search(&manager, json!({"query":"Previous answer", "context_entries":1})).await;
    assert_eq!(details(&result)["entries"].as_array().unwrap().len(), 3);
    assert_hosted_history_summary(&result, false);
    let result = search(&manager, json!({"query":HOSTED_RESULT_TOKEN})).await;
    assert_eq!(details(&result)["totalMatches"], json!(0));
    let transcript = manager.lock().unwrap().build_session_context();
    assert_eq!(transcript.messages[2], hosted);
    assert_eq!(std::fs::read(&transcript_path).unwrap(), original_bytes);
}

#[tokio::test]
async fn matched_and_neighboring_entries_omit_thinking_and_signatures() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("Remove the store path", 1))
        .unwrap();
    let message = json!({
        "role": "assistant", "api": "anthropic-messages", "provider": "proxy", "model": "opus",
        "stopReason": "toolUse", "timestamp": 2,
        "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
        "content": [
            {"type": "thinking", "thinking": "synthetic private thought", "thinkingSignature": "synthetic-sig-1"},
            {"type": "text", "text": "I remove it now", "textSignature": "synthetic-sig-2"},
            {"type": "toolCall", "id": "call-1", "name": "bash", "arguments": {"command": "nix-store --delete"},
                "thoughtSignature": "synthetic-sig-3"}
        ]
    });
    let message: AgentMessage = js_json::from_value(&message).unwrap();
    manager.append_message(message.clone()).unwrap();
    let manager = Arc::new(Mutex::new(manager));

    for (query, matched) in [("nix-store --delete", true), ("Remove the store path", false)] {
        let result = search(&manager, json!({"query": query, "context_entries": 1})).await;
        let entry = &details(&result)["entries"][1];
        assert_eq!(entry["matched"], json!(matched), "{query}");
        assert_eq!(
            entry["content"],
            json!([
                {"type": "text", "text": "I remove it now"},
                {"type": "toolCall", "id": "call-1", "name": "bash", "arguments": {"command": "nix-store --delete"}}
            ]),
            "{query}"
        );
        let visible = js_json::to_value(&&result.content).unwrap();
        let visible = visible[0]["text"].as_string().unwrap();
        assert!(visible.contains("nix-store --delete"), "{query}");
        assert!(!visible.contains("synthetic"), "{query}");
    }
    let transcript = manager.lock().unwrap().build_session_context();
    assert_eq!(transcript.messages[1], message);
}

#[tokio::test]
async fn searches_full_active_branch_entries_hidden_by_compaction_and_includes_neighbors() {
    let (_temp_dir, mut manager) = manager_fixture();
    let first_id = manager
        .append_message(user_message("Original deployment used cobalt", 1))
        .expect("append first");
    let kept_id = manager
        .append_message(user_message("Neighbor before compaction", 2))
        .expect("append kept");
    manager
        .append_compaction(
            &JsString::from("Earlier deployment discussion"),
            &kept_id,
            1000.0,
            CompactionAppendOptions::default(),
        )
        .expect("append compaction");
    manager
        .append_message(user_message("Current follow-up", 3))
        .expect("append follow-up");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": "COBALT", "context_entries": 1 })).await;

    assert_eq!(details(&result)["totalMatches"], json!(1));
    let entries = details(&result)["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], json!(first_id));
    assert_eq!(entries[0]["matched"], json!(true));
    assert_eq!(entries[0]["compacted"], json!(true));
    assert_eq!(entries[0]["role"], json!("user"));
    assert_eq!(entries[1]["matched"], json!(false));
    assert_eq!(entries[1]["content"], json!("Neighbor before compaction"));
    assert_eq!(entries[1]["role"], json!("user"));
    let content = js_json::to_value(&&result.content).expect("content");
    assert!(
        content[0]["text"]
            .as_string()
            .expect("text")
            .contains("Original deployment used cobalt")
    );
}

#[tokio::test]
async fn context_tool_arguments_use_javascript_json_in_visible_text() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager.append_message(user_message("needle", 1)).unwrap();
    let mut message = AssistantMessage::empty("openai-responses", "openai", "gpt", 2.0);
    message
        .content
        .push(AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "call",
            "unknown",
            serde_json::from_str(r#"{"2":2.0,"1":1.0}"#).unwrap(),
        )));
    manager
        .append_message(AgentMessage::Assistant(Box::new(message)))
        .unwrap();
    let result = search(
        &Arc::new(Mutex::new(manager)),
        json!({"query":"needle", "context_entries":1}),
    )
    .await;
    let text = js_json::to_value(&result.content).unwrap();
    let text = text[0]["text"].as_string().unwrap();
    assert!(text.contains("\"1\": 1,"), "{text:?}");
    assert!(
        text.find("\"1\": 1,").unwrap() < text.find("\"2\": 2").unwrap(),
        "{text:?}"
    );
    // Check the argument value only: entry timestamps such as `…:52.095Z` also contain "2.0".
    assert!(!text.contains("\"2\": 2.0"), "{text:?}");
}

#[tokio::test]
async fn excludes_entries_from_inactive_branches() {
    let (_temp_dir, mut manager) = manager_fixture();
    let root_id = manager
        .append_message(user_message("shared root", 1))
        .expect("append root");
    manager
        .append_message(user_message("inactive branch secret", 2))
        .expect("append inactive");
    manager.branch(&root_id).expect("branch");
    manager
        .append_message(user_message("active branch", 3))
        .expect("append active");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": "inactive branch secret" })).await;

    assert_eq!(details(&result)["totalMatches"], json!(0));
    assert_eq!(details(&result)["entries"], json!([]));
    assert_eq!(
        js_json::to_value(&&result.content).expect("content"),
        json!([{ "type": "text", "text": "No matches found in current session history." }])
    );
}

#[tokio::test]
async fn matches_literal_multiline_and_escaped_characters_in_message_content() {
    let (_temp_dir, mut manager) = manager_fixture();
    let content = "alpha\nbeta says \"quoted\" at C:\\tmp";
    manager
        .append_message(user_message(content, 1))
        .expect("append message");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": content })).await;

    assert_eq!(details(&result)["totalMatches"], json!(1));
    assert_eq!(details(&result)["entries"][0]["content"], json!(content));
    assert_eq!(details(&result)["entries"][0]["matched"], json!(true));
}

#[tokio::test]
async fn a_page_of_long_entries_fits_the_visible_result_and_shows_each_match() {
    let (_temp_dir, mut manager) = manager_fixture();
    for index in 0..5 {
        let text = format!(
            "{}before NEEDLE {index} after{}",
            "a \"b\"\n".repeat(4_000),
            "c".repeat(9_000)
        );
        manager
            .append_message(user_message(&text, index))
            .expect("append long entry");
    }
    manager
        .append_message(user_message("short needle", 9))
        .expect("append short entry");
    let manager = Arc::new(Mutex::new(manager));

    let page = search(&manager, json!({ "query": "Needle" })).await;
    let [pi_ai::types::TextOrImageContent::Text(text)] = page.content.as_slice() else {
        panic!("expected one text result");
    };
    let size = text.text.to_utf8_lossy().len();
    assert!((6_000..=10 * 1024).contains(&size), "{size}");
    let contents = matched_contents(&page);
    assert_eq!(contents.len(), 6);
    for (index, content) in contents[..5].iter().enumerate() {
        assert!(content.contains(&format!("before NEEDLE {index} after")), "{content}");
        assert!(
            content.starts_with("[... ") && content.ends_with(" characters omitted ...]"),
            "{content}"
        );
    }
    assert_eq!(contents[5], "short needle");

    let one = search(&manager, json!({ "query": "needle", "limit": 1 })).await;
    assert!(matched_contents(&one)[0].len() > 4 * contents[0].len());
}

#[tokio::test]
async fn paginates_matches_while_returning_full_matching_content() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("needle one", 1))
        .expect("append one");
    manager
        .append_message(user_message("needle two", 2))
        .expect("append two");
    let manager = Arc::new(Mutex::new(manager));

    let first_page = search(&manager, json!({ "query": "needle", "limit": 1 })).await;
    assert_eq!(details(&first_page)["totalMatches"], json!(2));
    assert_eq!(details(&first_page)["returnedMatches"], json!(1));
    assert_eq!(details(&first_page)["nextCursor"], json!("1"));
    assert_eq!(details(&first_page)["entries"][0]["content"], json!("needle one"));
    assert_eq!(details(&first_page)["entries"][0]["matched"], json!(true));

    let second_page = search(&manager, json!({ "query": "needle", "limit": 1, "cursor": "1" })).await;
    assert_eq!(details(&second_page)["totalMatches"], json!(2));
    assert_eq!(details(&second_page)["returnedMatches"], json!(1));
    assert!(details(&second_page).get("nextCursor").is_none());
    assert_eq!(details(&second_page)["entries"][0]["content"], json!("needle two"));
    assert_eq!(details(&second_page)["entries"][0]["matched"], json!(true));
}

#[tokio::test]
async fn requires_a_persisted_current_session() {
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .build()
        .await
        .1;
    let error = SearchCurrentSessionHistoryTool::new()
        .execute(
            "search-history".to_owned(),
            json!(json!({ "query": "needle" })),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect_err("unpersisted session must fail");
    assert_eq!(
        error.to_string(),
        "search_current_session_history requires a persisted current session"
    );
}

#[tokio::test]
async fn rejects_an_invalid_cursor() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("needle", 1))
        .expect("append message");
    let manager = Arc::new(Mutex::new(manager));
    let context = tool_context::TestContextBuilder::new("/repo", Arc::clone(&manager))
        .build()
        .await
        .1;
    let error = SearchCurrentSessionHistoryTool::new()
        .execute(
            "search-history".to_owned(),
            json!(json!({ "query": "needle", "cursor": "-1" })),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect_err("invalid cursor must fail");
    assert_eq!(
        error.to_string(),
        "search_current_session_history cursor must be a non-negative integer cursor"
    );
}

#[tokio::test]
async fn applies_inclusive_date_bounds_and_keeps_unbounded_results_chronological() {
    let (_temp_dir, manager, _) = timestamped_fixture(6);
    let cases = [
        (json!({"query":"needle"}), vec![0, 1, 2, 3, 4, 5]),
        (json!({"query":"needle", "since":timestamp(3)}), vec![5, 4, 3]),
        (json!({"query":"needle", "until":timestamp(2)}), vec![2, 1, 0]),
        (
            json!({"query":"needle", "since":timestamp(2), "until":timestamp(4)}),
            vec![4, 3, 2],
        ),
        (
            json!({"query":"needle", "since":"2026-01-01T01:02:00+01:00", "until":"2025-12-31T19:04:00-05:00"}),
            vec![4, 3, 2],
        ),
    ];
    for (params, expected) in cases {
        let result = search(&manager, params).await;
        assert_eq!(details(&result)["totalMatches"], json!(expected.len()));
        assert_eq!(
            matched_contents(&result),
            expected
                .into_iter()
                .map(|index| format!("needle {index}"))
                .collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn caps_limits_and_scopes_newest_first_cursors_to_query_and_bounds() {
    let (_temp_dir, manager, _) = timestamped_fixture(75);
    let params = json!({"query":"needle", "since":timestamp(10), "until":timestamp(70)});
    let first = search(&manager, params.clone()).await;
    assert_eq!(details(&first)["totalMatches"], json!(61));
    assert_eq!(details(&first)["returnedMatches"], json!(20));
    assert_eq!(
        matched_contents(&first),
        (51..=70)
            .rev()
            .map(|index| format!("needle {index}"))
            .collect::<Vec<_>>()
    );

    let large = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":50}),
    )
    .await;
    let capped = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":100}),
    )
    .await;
    assert_eq!(details(&large)["returnedMatches"], json!(50));
    assert_eq!(details(&capped)["returnedMatches"], json!(50));
    assert_eq!(matched_contents(&capped), matched_contents(&large));

    let cursor = details(&large)["nextCursor"].clone();
    let last = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":50, "cursor":cursor}),
    )
    .await;
    assert_eq!(
        matched_contents(&last),
        (10..=20)
            .rev()
            .map(|index| format!("needle {index}"))
            .collect::<Vec<_>>()
    );
    assert!(details(&last).get("nextCursor").is_none());

    let equivalent = search(
        &manager,
        json!({"query":"needle", "since":"2026-01-01T01:10:00+01:00", "until":timestamp(70), "limit":50, "cursor":cursor}),
    )
    .await;
    assert_eq!(matched_contents(&equivalent), matched_contents(&last));

    let bounded_cursor = details(&large)["nextCursor"].clone();
    let mismatched_query = search_result(
        &manager,
        json!({"query":"different", "since":timestamp(10), "until":timestamp(70), "cursor":bounded_cursor.clone()}),
    )
    .await
    .expect_err("bounded cursor must reject a different query");
    assert_eq!(
        mismatched_query.to_string(),
        "search_current_session_history cursor does not match this query and date bounds"
    );
    assert!(
        search_result(&manager, json!({"query":"needle", "cursor":bounded_cursor.clone()}))
            .await
            .is_err()
    );
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "cursor":"1"})
        )
        .await
        .is_err()
    );
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(11), "until":timestamp(70), "cursor":bounded_cursor})
        )
        .await
        .is_err()
    );

    let old_page = search(&manager, json!({"query":"needle", "limit":2, "cursor":"1"})).await;
    assert_eq!(matched_contents(&old_page), vec!["needle 1", "needle 2"]);
    assert_eq!(details(&old_page)["nextCursor"], json!("3"));
}

#[tokio::test]
async fn bounded_cursor_stays_on_the_next_older_matches_after_an_append() {
    let (_temp_dir, manager, _) = timestamped_fixture(3);
    let params = json!({"query":"needle", "since":timestamp(0), "limit":1});
    let first = search(&manager, params.clone()).await;
    assert_eq!(matched_contents(&first), vec!["needle 2"]);
    let cursor = details(&first)["nextCursor"].clone();
    manager
        .lock()
        .expect("session manager lock")
        .append_message(user_message("Continue searching for needle", 10))
        .expect("append new match");
    let second = search(
        &manager,
        json!({"query":"needle", "since":timestamp(0), "limit":1, "cursor":cursor}),
    )
    .await;
    assert_eq!(matched_contents(&second), vec!["needle 1"]);
}

#[tokio::test]
async fn neighboring_context_stays_inside_date_bounds() {
    let (_temp_dir, manager, _) = timestamped_fixture(6);
    let result = search(
        &manager,
        json!({"query":"needle 2", "since":timestamp(2), "until":timestamp(3), "context_entries":2}),
    )
    .await;
    assert_eq!(
        details(&result)["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["content"].as_string().expect("content").to_utf8().expect("UTF-8"))
            .collect::<Vec<_>>(),
        vec!["needle 3", "needle 2"]
    );
}

#[tokio::test]
async fn rejects_invalid_date_bounds_and_reversed_ranges() {
    let (_temp_dir, manager, _) = timestamped_fixture(3);
    for invalid in [
        "not-a-date",
        "2026-01-01",
        "2026-01-01T00:00:00",
        "2026-02-30T00:00:00Z",
        "2026-13-01T00:00:00Z",
    ] {
        assert!(
            search_result(&manager, json!({"query":"needle", "since":invalid}))
                .await
                .is_err()
        );
        assert!(
            search_result(&manager, json!({"query":"needle", "until":invalid}))
                .await
                .is_err()
        );
    }
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(2), "until":timestamp(1)})
        )
        .await
        .is_err()
    );
    for limit in [json!(0), json!(1.5)] {
        assert!(
            search_result(&manager, json!({"query":"needle", "limit":limit}))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn parent_search_reads_persisted_history_and_omits_unknown_compaction_state() {
    let (_temp_dir, manager, path) = timestamped_fixture(6);
    let context = parent_context(Some(path.clone()), Some("child")).await;
    let bounded = search_parent(
        json!({"query":"needle", "since":timestamp(2), "until":timestamp(4), "limit":1}),
        context.clone(),
    )
    .await
    .expect("bounded parent search");
    assert_eq!(details(&bounded)["totalMatches"], json!(3));
    assert_eq!(matched_contents(&bounded), vec!["needle 4"]);
    assert!(details(&bounded)["entries"][0].get("compacted").is_none());
    let no_match = search_parent(json!({"query":"absent"}), context.clone())
        .await
        .expect("parent no-match search");
    let no_match_content = js_json::to_value(&no_match.content).expect("content");
    assert_eq!(
        no_match_content[0]["text"]
            .as_string()
            .expect("text")
            .to_utf8()
            .expect("UTF-8 text"),
        "No matches found in parent session history."
    );

    let params = json!({"query":"needle", "since":timestamp(0), "limit":1});
    let first = search_parent(params, context.clone()).await.expect("parent search");
    assert_eq!(matched_contents(&first), vec!["needle 5"]);
    let cursor = details(&first)["nextCursor"].clone();
    manager
        .lock()
        .expect("session manager lock")
        .append_message(user_message("Continue searching for needle", 10))
        .expect("append parent match");
    let second = search_parent(
        json!({"query":"needle", "since":timestamp(0), "limit":1, "cursor":cursor}),
        context,
    )
    .await
    .expect("parent continuation");
    assert_eq!(matched_contents(&second), vec!["needle 4"]);
}

#[tokio::test]
async fn parent_search_omits_abandoned_branch_entries() {
    let (_temp_dir, mut manager) = manager_fixture();
    let root = manager
        .append_message(user_message("needle root", 0))
        .expect("append root");
    manager
        .append_message(user_message("needle active one", 1))
        .expect("append active one");
    let leaf = manager
        .append_message(user_message("needle active two", 2))
        .expect("append active two");
    manager.branch(&root).expect("branch to root");
    manager
        .append_message(user_message("needle abandoned", 3))
        .expect("append abandoned entry");
    manager.branch(&leaf).expect("restore active leaf");
    manager
        .append_message(user_message("active branch end", 4))
        .expect("append active leaf");
    manager.persist_for_recovery().expect("persist parent");
    let path = manager.get_session_file().cloned().expect("parent path");
    let context = parent_context(Some(path), Some("child")).await;

    let active = search_parent(json!({"query":"needle"}), context.clone())
        .await
        .expect("search active parent branch");
    assert_eq!(details(&active)["totalMatches"], json!(3));
    assert_eq!(
        matched_contents(&active),
        vec!["needle root", "needle active one", "needle active two"]
    );
    let abandoned = search_parent(json!({"query":"needle abandoned"}), context)
        .await
        .expect("search abandoned parent branch");
    assert_eq!(details(&abandoned)["totalMatches"], json!(0));
}

#[tokio::test]
async fn parent_search_explains_a_parent_whose_conversation_has_not_started() {
    let (_temp_dir, manager) = manager_fixture();
    let path = manager.get_session_file().cloned().expect("parent path");
    let context = parent_context(Some(path), Some("child")).await;

    let error = search_parent(json!({"query":"needle"}), context)
        .await
        .expect_err("unwritten parent transcript");

    assert_eq!(
        error.message,
        "The parent session has no saved history: its transcript file does not exist. Continue without it."
    );
}

#[tokio::test]
async fn parent_search_streams_a_large_transcript_without_loading_it() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("parent root", 0))
        .expect("append parent root");
    manager.persist_for_recovery().expect("persist parent");
    let path = manager.get_session_file().cloned().expect("parent path");
    drop(manager);
    append_large_parent_branch(&path);
    let context = parent_context(Some(path), Some("child")).await;
    reset_peak_rss();
    let baseline = read_rss_kib("VmRSS:");

    let result = search_parent(json!({"query":"NEEDLE", "limit": 2, "context_entries": 1}), context)
        .await
        .expect("search large parent");

    let peak_growth = read_rss_kib("VmHWM:").saturating_sub(baseline);
    assert!(
        peak_growth < LARGE_PARENT_MAX_PEAK_GROWTH_KIB,
        "parent search grew peak RSS by {peak_growth} KiB"
    );
    assert_eq!(
        details(&result)["totalMatches"],
        json!(LARGE_PARENT_ENTRIES / LARGE_PARENT_MATCH_EVERY)
    );
    let ids = details(&result)["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| {
            (
                entry["id"].as_string().expect("id").to_utf8().expect("id"),
                entry["matched"].as_bool(),
            )
        })
        .collect::<Vec<_>>();
    // Oldest first: the root entry is large00000's context neighbor.
    let expected = [
        ("large00000", Some(true)),
        ("large00001", Some(false)),
        ("large00099", Some(false)),
        ("large00100", Some(true)),
        ("large00101", Some(false)),
    ]
    .map(|(id, matched)| (id.to_owned(), matched));
    assert_eq!(ids.len(), expected.len() + 1, "{ids:?}");
    assert_eq!(ids[0].1, Some(false));
    assert_eq!(ids[1..], expected);
}

#[tokio::test]
async fn parent_search_requires_child_identity_and_a_persisted_parent() {
    let (_temp_dir, _manager, path) = timestamped_fixture(2);
    let tool_params = json!({"query":"needle", "since":timestamp(0)});
    let no_child = parent_context(Some(path), None).await;
    assert_eq!(
        search_parent(tool_params.clone(), no_child)
            .await
            .unwrap_err()
            .to_string(),
        "search_parent_session_history is only available to child agents"
    );
    let no_parent = parent_context(None, Some("child")).await;
    assert_eq!(
        search_parent(tool_params, no_parent).await.unwrap_err().to_string(),
        "search_parent_session_history requires a persisted parent session"
    );
}

#[tokio::test]
async fn parent_file_history_bounds_follow_reverse_ancestry_not_timestamp_sort() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let path = temp_dir.path().join("parent-history.jsonl");
    let lines = [
        serde_json::json!({"type":"session","version":3,"id":"parent-session","timestamp":timestamp(0),"cwd":"/repo"}).to_string(),
        // Duplicate timestamp: the first value is out of bounds; the last value wins,
        // is in bounds (`01:05+01:00` == `timestamp(5)`), and its timezone is escaped.
        r#"{"type":"message","id":"ancestor-dup","parentId":null,"timestamp":"2026-01-01T00:00:00.000Z","timestamp":"2026-01-01T01:05:00.000\u002b01:00","message":{"role":"user","content":"needle ancestor-dup","timestamp":0}}"#
            .to_owned(),
        serde_json::json!({"type":"message","id":"older-oob","parentId":"ancestor-dup","timestamp":timestamp(0),"message":{"role":"user","content":"needle older out-of-bounds","timestamp":1}}).to_string(),
        serde_json::json!({"type":"message","id":"invalid-ts","parentId":"older-oob","timestamp":"not-a-timestamp","message":{"role":"user","content":"needle invalid timestamp","timestamp":2}}).to_string(),
        serde_json::json!({"type":"message","id":"missing-ts","parentId":"invalid-ts","message":{"role":"user","content":"needle missing timestamp","timestamp":3}}).to_string(),
        serde_json::json!({"type":"message","id":"newer-oob","parentId":"missing-ts","timestamp":timestamp(9),"message":{"role":"user","content":"needle newer out-of-bounds","timestamp":4}}).to_string(),
        serde_json::json!({"type":"message","id":"leaf","parentId":"newer-oob","timestamp":timestamp(2),"message":{"role":"user","content":"needle leaf","timestamp":5}}).to_string(),
    ];
    std::fs::write(&path, lines.join("\n") + "\n").expect("write synthetic parent history");
    let context = parent_context(Some(JsString::from(path.to_str().expect("utf-8 path"))), Some("child")).await;

    let result = search_parent(
        json!({"query":"needle", "since":timestamp(2), "until":timestamp(5)}),
        context,
    )
    .await
    .expect("bounded parent search");

    assert_eq!(details(&result)["totalMatches"], json!(2));
    // The leaf at `since` precedes the ancestor at `until`, despite the older timestamp.
    assert_eq!(matched_contents(&result), vec!["needle leaf", "needle ancestor-dup"]);
    assert_eq!(details(&result)["entries"][0]["id"], json!("leaf"));
    assert_eq!(details(&result)["entries"][1]["id"], json!("ancestor-dup"));
    assert_eq!(
        details(&result)["entries"][1]["timestamp"],
        json!("2026-01-01T01:05:00.000+01:00")
    );
}

#[tokio::test]
async fn parent_search_paginates_oldest_archive_pages_and_skips_inactive_branch() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let archive_path = temp_dir.path().join("parent.jsonl.zst");
    let entry = |id: &str, parent_id: Option<&str>, content: &str, minute: usize| {
        serde_json::json!({"type":"message","id":id,"parentId":parent_id,"timestamp":timestamp(minute),"message":{"role":"user","content":content,"timestamp":minute}}).to_string()
    };
    let lines = [
        serde_json::json!({"type":"session","version":3,"id":"parent-session","timestamp":timestamp(0),"cwd":"/repo"})
            .to_string(),
        entry("m-oldest", None, "needle oldest", 0),
        entry("m-neighbor", Some("m-oldest"), "neighbor", 1),
        entry("m-inactive", Some("m-neighbor"), "needle inactive", 2),
        entry("m-next", Some("m-neighbor"), "needle second", 3),
        entry("m-middle", Some("m-next"), "middle context", 4),
        entry("m-latest", Some("m-middle"), "needle newest", 5),
    ];
    let compressed =
        zstd::stream::encode_all((lines.join("\n") + "\n").as_bytes(), 0).expect("compress parent history");
    std::fs::write(&archive_path, &compressed).expect("write archive");
    let context = parent_context(
        Some(JsString::from(archive_path.to_str().expect("utf-8 path"))),
        Some("child"),
    )
    .await;

    let first = search_parent(
        json!({"query":"needle", "limit":1, "context_entries":1}),
        context.clone(),
    )
    .await
    .expect("oldest parent page");
    assert_eq!(details(&first)["totalMatches"], json!(3));
    assert_eq!(details(&first)["nextCursor"], json!("1"));
    assert_eq!(matched_contents(&first), vec!["needle oldest"]);
    assert_eq!(details(&first)["entries"][1]["content"], json!("neighbor"));
    assert_eq!(details(&first)["entries"][1]["matched"], json!(false));

    let second = search_parent(
        json!({"query":"needle", "limit":1, "context_entries":1, "cursor":details(&first)["nextCursor"].clone()}),
        context,
    )
    .await
    .expect("second parent page");
    assert_eq!(details(&second)["totalMatches"], json!(3));
    assert_eq!(matched_contents(&second), vec!["needle second"]);
    assert_eq!(
        details(&second)["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["id"].as_string().expect("id").to_utf8().expect("id"))
            .collect::<Vec<_>>(),
        vec!["m-neighbor", "m-next", "m-middle"]
    );
    assert_eq!(details(&second)["entries"][1]["matched"], json!(true));
    assert_eq!(details(&second)["entries"][2]["content"], json!("middle context"));

    assert_eq!(std::fs::read(&archive_path).expect("reread archive"), compressed);
    assert!(!temp_dir.path().join("parent.jsonl").exists());
}
