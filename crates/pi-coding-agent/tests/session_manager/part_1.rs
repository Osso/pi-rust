use super::*;

#[test]
fn validates_session_ids() {
    for valid in ["abc", "a", "abc-123_def.456", "A1"] {
        assert_valid_session_id(&JsString::from(valid)).unwrap();
    }
    for invalid in [
        "", "-abc", "abc-", "_abc", "abc_", ".abc", "abc.", "abc/def", "abc\\def", "abc def",
    ] {
        let error = assert_valid_session_id(&JsString::from(invalid)).unwrap_err();
        assert!(error.to_string().starts_with("Session id must be non-empty"));
    }
}

#[test]
fn parses_entries_skipping_malformed_lines() {
    let content = "\n\n{\"type\":\"session\",\"id\":\"abc\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"cwd\":\"/tmp\"}\nnot json\n{\"type\":\"message\",\"id\":\"1\",\"parentId\":null,\"timestamp\":\"2025-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n";
    let entries = parse_session_entries(content);
    assert_eq!(entries.len(), 2);
    assert!(matches!(entries[0], FileEntry::Header(_)));
    assert_eq!(entries[1].entry().unwrap().id(), Some(&JsString::from("1")));
}

#[test]
fn migrates_v1_entries_and_is_idempotent() {
    let mut entries = parse_session_entries(
        "{\"type\":\"session\",\"id\":\"sess-1\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"cwd\":\"/tmp\"}\n\
         {\"type\":\"message\",\"timestamp\":\"2025-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n\
         {\"type\":\"message\",\"timestamp\":\"2025-01-01T00:00:02Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}],\"api\":\"test\",\"provider\":\"test\",\"model\":\"test\",\"usage\":{\"input\":1,\"output\":1,\"cacheRead\":0,\"cacheWrite\":0},\"stopReason\":\"stop\",\"timestamp\":2}}\n",
    );
    migrate_session_entries(&mut entries).unwrap();
    let FileEntry::Header(header) = &entries[0] else {
        panic!("expected header");
    };
    assert_eq!(header.version(), Some(3.0));
    let first = entries[1].entry().unwrap();
    let second = entries[2].entry().unwrap();
    assert_eq!(first.id().unwrap().len(), 8);
    assert_eq!(first.parent_id(), None);
    assert_eq!(second.parent_id(), first.id());

    let before: Vec<Option<JsString>> = entries
        .iter()
        .map(|entry| entry.entry().and_then(|entry| entry.id().cloned()))
        .collect();
    migrate_session_entries(&mut entries).unwrap();
    let after: Vec<Option<JsString>> = entries
        .iter()
        .map(|entry| entry.entry().and_then(|entry| entry.id().cloned()))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn builds_context_without_compaction() {
    let entries = vec![
        user_entry("1", None, "hello"),
        assistant_entry("2", Some("1"), "hi there"),
        user_entry("3", Some("2"), "how are you"),
        assistant_entry("4", Some("3"), "great"),
    ];
    let context = build_session_context(&entries, LeafSelection::Last);
    let roles: Vec<JsString> = context.messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, ["user", "assistant", "user", "assistant"]);
    assert_eq!(context.thinking_level, "off");
    assert_eq!(
        context.model,
        Some(pi_coding_agent::core::session_manager::SessionModel {
            provider: JsString::from("anthropic"),
            model_id: JsString::from("claude-test"),
        })
    );

    let empty = build_session_context(&[], LeafSelection::Last);
    assert!(empty.messages.is_empty());
    assert_eq!(empty.thinking_level, "off");
    assert_eq!(empty.model, None);
}

#[test]
fn builds_compacted_context_with_summary_and_kept_messages() {
    let entries = vec![
        user_entry("1", None, "first"),
        assistant_entry("2", Some("1"), "response1"),
        user_entry("3", Some("2"), "second"),
        assistant_entry("4", Some("3"), "response2"),
        compaction_entry("5", Some("4"), "Summary of first two turns", "3"),
        user_entry("6", Some("5"), "third"),
        assistant_entry("7", Some("6"), "response3"),
    ];
    let context = build_session_context(&entries, LeafSelection::Last);
    assert_eq!(context.messages.len(), 5);
    assert_eq!(context.messages[0].role(), "compactionSummary");
    assert_eq!(context.messages[1], user_message("second", 1));

    let context_entries = build_context_entries(&entries, LeafSelection::Last);
    assert_eq!(ids(&context_entries), ["5", "3", "4", "6", "7"]);
}

#[test]
fn uses_latest_compaction_and_keeps_settings_from_full_path() {
    let entries = vec![
        user_entry("1", None, "a"),
        assistant_entry("2", Some("1"), "b"),
        compaction_entry("3", Some("2"), "First summary", "1"),
        user_entry("4", Some("3"), "c"),
        assistant_entry("5", Some("4"), "d"),
        compaction_entry("6", Some("5"), "Second summary", "4"),
        user_entry("7", Some("6"), "e"),
    ];
    let context = build_session_context(&entries, LeafSelection::Last);
    assert_eq!(context.messages.len(), 4);
    assert_eq!(context.messages[0].role(), "compactionSummary");
    assert_eq!(
        ids(&build_context_entries(&entries, LeafSelection::Last)),
        ["6", "4", "5", "7"]
    );
}

#[test]
fn follows_explicit_branch_and_includes_branch_summary() {
    let entries = vec![
        user_entry("1", None, "start"),
        assistant_entry("2", Some("1"), "response"),
        user_entry("3", Some("2"), "branch A"),
        user_entry("4", Some("2"), "branch B"),
    ];
    let context_a = build_session_context(&entries, LeafSelection::Id(&JsString::from("3")));
    assert_eq!(context_a.messages.len(), 3);
    assert_eq!(context_a.messages[2], user_message("branch A", 1));

    let entries = vec![
        user_entry("1", None, "start"),
        assistant_entry("2", Some("1"), "response"),
        user_entry("3", Some("2"), "abandoned path"),
        SessionEntry::Known(KnownSessionEntry::BranchSummary(
            pi_coding_agent::core::session_manager::BranchSummaryEntry {
                id: JsString::from("4"),
                parent_id: Some(JsString::from("2")),
                timestamp: JsString::from("2025-01-01T00:00:00Z"),
                from_id: JsString::from("3"),
                summary: JsString::from("Summary of abandoned work"),
                details: None,
                extra: Default::default(),
                from_hook: None,
            },
        )),
        user_entry("5", Some("4"), "new direction"),
    ];
    let context = build_session_context(&entries, LeafSelection::Id(&JsString::from("5")));
    assert_eq!(context.messages.len(), 4);
    assert_eq!(context.messages[2].role(), "branchSummary");
    assert_eq!(context.messages[3], user_message("new direction", 1));
}

#[test]
fn retains_full_kept_messages_over_the_removed_byte_cap() {
    let tool_call_id = "call_with_openai_id|fc_123";
    let big_thinking = "x".repeat(25_000);
    let tool_call_message = AgentMessage::Assistant(Box::new(AssistantMessage {
        role: AssistantRole::Tag,
        content: vec![
            AssistantContent::Thinking(pi_ai::types::ThinkingContent {
                r#type: pi_ai::types::ThinkingTag::Tag,
                thinking: JsString::from(big_thinking),
                thinking_signature: Some("sig".to_owned()),
                redacted: None,
                index: None,
            }),
            AssistantContent::Text(TextContent::new("")),
            AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                tool_call_id,
                "pyrun_eval",
                serde_json::Map::new()
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
            )),
        ],
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        model: "claude-test".to_owned(),
        response_model: None,
        response_id: None,
        image_generation_result: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::ToolUse,
        error_message: None,
        retry_after_ms: None,
        timestamp: 1.0,
    }));
    let entries = vec![
        user_entry("1", None, "start"),
        message_entry("2", Some("1"), tool_call_message.clone()),
        message_entry("3", Some("2"), tool_result_message(tool_call_id, "ok")),
        assistant_entry("4", Some("3"), "done"),
        compaction_entry("5", Some("4"), "Summary", "1"),
    ];
    let context = build_session_context(&entries, LeafSelection::Last);
    let roles: Vec<JsString> = context.messages.iter().map(AgentMessage::role).collect();
    assert_eq!(
        roles,
        ["compactionSummary", "user", "assistant", "toolResult", "assistant"]
    );
    assert_eq!(context.messages[2], tool_call_message);
    assert_eq!(context.messages[3], tool_result_message(tool_call_id, "ok"));
    assert_eq!(context.messages[4], assistant_message("done", 1));
}

#[test]
fn very_large_compacted_histories_build_context_entries_iteratively() {
    let mut entries = Vec::with_capacity(200_003);
    entries.push(user_entry("start", None, "first"));
    entries.push(compaction_entry("compact", Some("start"), "Summary", "start"));

    let mut parent = String::from("compact");
    for index in 0..200_000 {
        let id = format!("custom-{index}");
        entries.push(SessionEntry::Known(KnownSessionEntry::Custom(CustomEntry {
            custom_type: JsString::from("bulk"),
            data: None,
            id: JsString::from(id.clone()),
            parent_id: Some(JsString::from(parent)),
            timestamp: JsString::from("2025-01-01T00:00:00Z"),
        })));
        parent = id;
    }
    entries.push(user_entry("last", Some(&parent), "last"));

    let context_entries = build_context_entries(&entries, LeafSelection::Last);
    assert_eq!(context_entries.len(), 200_003);
    let context = build_session_context(&entries, LeafSelection::Last);
    let roles: Vec<JsString> = context.messages.iter().map(AgentMessage::role).collect();
    assert_eq!(roles, ["compactionSummary", "user", "user"]);
}

#[test]
fn unknown_leaf_falls_back_to_last_entry_and_orphans_stop_walking() {
    let entries = vec![user_entry("1", None, "hello"), assistant_entry("2", Some("1"), "hi")];
    assert_eq!(
        build_session_context(&entries, LeafSelection::Id(&JsString::from("missing")))
            .messages
            .len(),
        2
    );

    let entries = vec![
        user_entry("1", None, "hello"),
        assistant_entry("2", Some("missing"), "orphan"),
    ];
    let context = build_session_context(&entries, LeafSelection::Id(&JsString::from("2")));
    assert_eq!(context.messages.len(), 1);
    assert_eq!(context.messages[0], assistant_message("orphan", 1));
}

#[test]
fn reads_files_and_headers() {
    let dir = temp_dir("session-read");
    let missing = dir.join("nonexistent.jsonl");
    assert!(
        load_entries_from_file(&JsString::from(&missing.display().to_string()))
            .unwrap()
            .is_empty()
    );

    let empty = dir.join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    assert!(
        load_entries_from_file(&JsString::from(&empty.display().to_string()))
            .unwrap()
            .is_empty()
    );

    let no_header = dir.join("no-header.jsonl");
    fs::write(&no_header, "{\"type\":\"message\",\"id\":\"1\"}\n").unwrap();
    assert!(
        load_entries_from_file(&JsString::from(&no_header.display().to_string()))
            .unwrap()
            .is_empty()
    );

    // Frozen loadEntriesFromFile also requires a string header `id`.
    let no_id = dir.join("no-id.jsonl");
    fs::write(
        &no_id,
        "{\"type\":\"session\",\"cwd\":\"/tmp\",\"timestamp\":\"2025-01-01T00:00:00Z\"}\n\
         {\"type\":\"message\",\"id\":\"1\",\"parentId\":null,\"timestamp\":\"2025-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n",
    )
    .unwrap();
    assert!(
        load_entries_from_file(&JsString::from(&no_id.display().to_string()))
            .unwrap()
            .is_empty()
    );

    let malformed = dir.join("malformed.jsonl");
    fs::write(&malformed, "not json\n").unwrap();
    assert!(
        load_entries_from_file(&JsString::from(&malformed.display().to_string()))
            .unwrap()
            .is_empty()
    );

    let valid = dir.join("valid.jsonl");
    fs::write(
        &valid,
        "{\"type\":\"session\",\"id\":\"abc\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"cwd\":\"/tmp\"}\n\
         {\"type\":\"message\",\"id\":\"1\",\"parentId\":null,\"timestamp\":\"2025-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n",
    )
    .unwrap();
    let entries = load_entries_from_file(&JsString::from(&valid.display().to_string())).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        read_session_header(&JsString::from(&valid.display().to_string()))
            .unwrap()
            .id()
            .clone(),
        "abc"
    );

    let mixed = dir.join("mixed.jsonl");
    fs::write(
        &mixed,
        "{\"type\":\"session\",\"id\":\"abc\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"cwd\":\"/tmp\"}\n\
         not valid json\n\
         {\"type\":\"message\",\"id\":\"1\",\"parentId\":null,\"timestamp\":\"2025-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n",
    )
    .unwrap();
    assert_eq!(
        load_entries_from_file(&JsString::from(&mixed.display().to_string()))
            .unwrap()
            .len(),
        2
    );

    let header = dir.join("header.jsonl");
    fs::write(
        &header,
        format!(
            "\n  \n{{\"type\":\"session\",\"version\":3,\"id\":\"leading-blank\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"cwd\":\"{}\"}}\n",
            dir.display()
        ),
    )
    .unwrap();
    let manager = SessionManager::open(
        &JsString::from(&header.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(manager.get_session_id(), "leading-blank");
    assert_eq!(
        *manager.get_cwd(),
        pi_js_compat::node_fs::decode_node_path(std::env::current_dir().unwrap().as_os_str())
    );
}

#[test]
fn reads_long_session_header_with_or_without_a_final_newline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long-header.jsonl");
    let id = "界".repeat(4096);
    let header = header_json(&id, "/tmp").to_string();
    let session_path = JsString::from(path.to_str().unwrap());
    for tail in ["", "\r\nnot part of the header"] {
        fs::write(&path, format!("{header}{tail}")).unwrap();
        assert_eq!(
            read_session_header(&session_path).unwrap().id(),
            &JsString::from(id.as_str())
        );
    }
}

#[test]
fn most_recent_session_uses_the_symlink_target_mtime() {
    let dir = temp_dir("session-recent-symlink");
    let elsewhere = temp_dir("session-recent-symlink-target");
    let target = elsewhere.join("linked.jsonl");
    write_jsonl(&target, &[header_json("linked", "/tmp")]);
    let target_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(target_time)
        .unwrap();
    let regular = dir.join("regular.jsonl");
    write_jsonl(&regular, &[header_json("regular", "/tmp")]);
    let regular_time = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&regular)
        .unwrap()
        .set_modified(regular_time)
        .unwrap();
    // The link itself is created now, so it is newer than both transcripts.
    std::os::unix::fs::symlink(&target, dir.join("linked.jsonl")).unwrap();

    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.display().to_string()), None, None).unwrap(),
        Some(JsString::from(regular.display().to_string()))
    );
}

#[test]
fn finds_most_recent_session_by_mtime_and_cwd() {
    let dir = temp_dir("session-recent");
    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.display().to_string()), None, None).unwrap(),
        None
    );
    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.join("missing").display().to_string()), None, None).unwrap(),
        None
    );
    fs::write(dir.join("file.txt"), "hello").unwrap();
    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.display().to_string()), None, None).unwrap(),
        None
    );

    fs::write(dir.join("invalid.jsonl"), "{\"type\":\"message\"}\n").unwrap();
    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.display().to_string()), None, None).unwrap(),
        None
    );

    let older = dir.join("older.jsonl");
    write_jsonl(&older, &[header_json("old", "/tmp")]);
    std::thread::sleep(std::time::Duration::from_millis(10));
    let newer = dir.join("newer.jsonl");
    write_jsonl(&newer, &[header_json("new", "/tmp")]);
    assert_eq!(
        find_most_recent_session(&JsString::from(&dir.display().to_string()), None, None).unwrap(),
        Some(JsString::from(newer.display().to_string()))
    );

    let project_a = dir.join("project-a");
    let project_b = dir.join("project-b");
    fs::create_dir_all(&project_a).unwrap();
    fs::create_dir_all(&project_b).unwrap();
    let file_a = dir.join("a.jsonl");
    write_jsonl(&file_a, &[header_json("a", &project_a.display().to_string())]);
    let file_b = dir.join("b.jsonl");
    write_jsonl(&file_b, &[header_json("b", &project_b.display().to_string())]);
    assert_eq!(
        find_most_recent_session(
            &JsString::from(&dir.display().to_string()),
            Some(&JsString::from(&project_a.display().to_string())),
            None
        )
        .unwrap(),
        Some(JsString::from(file_a.display().to_string()))
    );
}

#[test]
fn persists_after_the_first_user_message() {
    let dir = temp_dir("session-persist");
    let mut session = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("created-session-id")),
            ..NewSessionOptions::default()
        }),
    )
    .unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    assert!(file.contains("created-session-id"));
    let file_name = Path::new(&encode_node_utf8(&file))
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        file_name.ends_with("_created-session-id.jsonl"),
        "unexpected file name {file_name}"
    );
    assert!(!exists_sync(&file));

    session.append_message(user_message("hello", 1)).unwrap();
    assert!(exists_sync(&file));
    session.append_message(assistant_message("world", 2)).unwrap();
    assert!(exists_sync(&file));

    let reopened = SessionManager::open(&file, None, None).unwrap();
    assert_eq!(reopened.get_entries().len(), 2);
    assert_eq!(*reopened.get_cwd(), dir.to_str().expect("utf-8 path"));
}

/// QA r71: archiving or deleting a transcript under a live process made the next append
/// recreate a headerless, unreadable file. A missing transcript is an append error instead.
#[test]
fn append_after_the_transcript_was_removed_fails_without_recreating_it() {
    let dir = temp_dir("session-removed");
    let mut session = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session.append_message(user_message("hello", 1)).unwrap();
    session.append_message(assistant_message("world", 2)).unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    fs::remove_file(encode_node_utf8(&file)).unwrap();

    let error = session.append_message(user_message("after removal", 3)).unwrap_err();

    let message = error.message().to_utf8_lossy();
    assert!(message.contains("ENOENT"), "{message}");
    assert!(!exists_sync(&file), "the append recreated the removed transcript");
    assert_eq!(session.get_entries().len(), 2);
}

/// QA r85: the reader skips one unparsable final record even when it ends with a newline, so the
/// first append must remove it; otherwise the appended entry follows the bad line, which is then
/// no longer final, and the transcript cannot be reopened.
#[test]
fn append_repairs_the_final_record_the_reader_skipped_so_the_file_reopens() {
    let dir = temp_dir("session-tail-repair");
    for (case, tail) in [
        ("stray-line", "not JSON\n"),
        ("stray-line-blank-after", "not JSON\n\n"),
        ("torn-write", "{\"type\":\"message\",\"id\":\"tor"),
        ("no-tail", ""),
    ] {
        let mut session = SessionManager::create(
            &JsString::from(&dir.display().to_string()),
            Some(&JsString::from(&dir.join(case).display().to_string())),
            None,
        )
        .unwrap();
        session.append_message(user_message("hello", 1)).unwrap();
        session.append_message(assistant_message("world", 2)).unwrap();
        let file = session.get_session_file().unwrap().to_owned();
        drop(session);
        let original = fs::read_to_string(encode_node_utf8(&file)).unwrap();
        fs::write(encode_node_utf8(&file), format!("{original}{tail}")).unwrap();

        let mut reopened = SessionManager::open(&file, None, None).unwrap();
        reopened.append_message(user_message("after repair", 3)).unwrap();
        drop(reopened);

        let content = fs::read_to_string(encode_node_utf8(&file)).unwrap();
        assert!(
            content.starts_with(&original),
            "{case}: earlier records changed:\n{content}"
        );
        assert!(
            !content.contains("not JSON") && !content.contains("\"tor\n"),
            "{case}:\n{content}"
        );
        let again = SessionManager::open(&file, None, None)
            .unwrap_or_else(|error| panic!("{case}: reopen failed: {}", error.message().to_utf8_lossy()));
        assert_eq!(again.get_entries().len(), 3, "{case}");
    }
}
