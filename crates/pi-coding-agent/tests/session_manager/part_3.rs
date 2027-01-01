use super::*;

#[test]
fn tree_traversal_and_branching() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    assert_eq!(session.get_leaf_id(), None);
    assert!(session.branch_from_leaf(None).next().is_none());
    let id1 = session.append_message(user_message("1", 1)).unwrap();
    let id2 = session.append_message(assistant_message("2", 2)).unwrap();
    let id3 = session.append_message(user_message("3", 3)).unwrap();
    assert_eq!(session.get_leaf_id(), Some(&id3));
    assert_eq!(ids(&session.get_branch(None)), [id1.clone(), id2.clone(), id3.clone()]);
    assert_eq!(ids(&session.get_branch(Some(&id2))), [id1.clone(), id2.clone()]);

    session.branch(&id2).unwrap();
    let id4 = session.append_message(user_message("4-branch", 4)).unwrap();
    let tree = session.get_tree();
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].entry.id(), Some(&id1));
    assert_eq!(tree[0].children.len(), 1);
    assert_eq!(tree[0].children[0].entry.id(), Some(&id2));
    assert_eq!(tree[0].children[0].children.len(), 2);
    let child_ids: Vec<&JsString> = tree[0].children[0]
        .children
        .iter()
        .map(|node| node.entry.id().unwrap())
        .collect();
    assert!(child_ids.contains(&&id3));
    assert!(child_ids.contains(&&id4));

    let leaf_ids = |start: Option<&JsString>| {
        session
            .branch_from_leaf(start)
            .map(|entry| entry.id().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(leaf_ids(None), [&id4, &id2, &id1]);
    assert_eq!(leaf_ids(Some(&id3)), [&id3, &id2, &id1]);
    assert!(leaf_ids(Some(&JsString::from(""))).is_empty());
    assert!(leaf_ids(Some(&JsString::from("nonexistent"))).is_empty());
    assert_eq!(session.get_leaf_entry().unwrap().id(), Some(&id4));
    assert_eq!(session.get_entry(&id1).unwrap().id(), Some(&id1));
    assert!(session.branch(&JsString::from("nonexistent")).is_err());
}

#[test]
fn labels_and_tree_nodes() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    let msg1 = session.append_message(user_message("hello", 1)).unwrap();
    assert_eq!(session.get_label(&msg1), None);
    let label_id = session
        .append_label_change(&msg1, Some(&JsString::from("checkpoint")))
        .unwrap();
    assert_eq!(session.get_label(&msg1), Some(&JsString::from("checkpoint")));
    let label_entry = session.get_entry(&label_id).unwrap().as_label().unwrap().clone();
    assert_eq!(label_entry.target_id, msg1);

    session.append_label_change(&msg1, None).unwrap();
    assert_eq!(session.get_label(&msg1), None);
    session
        .append_label_change(&msg1, Some(&JsString::from("first")))
        .unwrap();
    let last_label = session
        .append_label_change(&msg1, Some(&JsString::from("third")))
        .unwrap();
    assert_eq!(session.get_label(&msg1), Some(&JsString::from("third")));
    let tree = session.get_tree();
    let node = tree.iter().find(|node| node.entry.id() == Some(&msg1)).unwrap();
    let last = session.get_entry(&last_label).unwrap().as_label().unwrap();
    assert_eq!(node.label.as_ref(), Some(&JsString::from("third")));
    assert_eq!(node.label_timestamp.as_ref(), Some(&last.timestamp));

    assert_eq!(
        session
            .append_label_change(&JsString::from("non-existent"), Some(&JsString::from("label")))
            .unwrap_err()
            .to_string(),
        "Entry non-existent not found"
    );
}

#[test]
fn branched_session_rewires_labels_and_preserves_path() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    let id1 = session.append_message(user_message("1", 1)).unwrap();
    session
        .append_label_change(&id1, Some(&JsString::from("checkpoint")))
        .unwrap();
    let model_id = session
        .append_model_change(&JsString::from("anthropic"), &JsString::from("claude-test"))
        .unwrap();
    let id2 = session.append_message(user_message("followup", 2)).unwrap();
    session.create_branched_session(&id2).unwrap();
    assert_eq!(session.get_entry(&model_id).unwrap().parent_id(), Some(&id1));
    assert_eq!(session.get_label(&id1), Some(&JsString::from("checkpoint")));
}

#[test]
fn branched_session_does_not_duplicate_entries() {
    let dir = temp_dir("session-branch-dedup");
    let mut session = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    let id1 = session.append_message(user_message("first question", 1)).unwrap();
    session.append_message(assistant_message("first answer", 2)).unwrap();
    session.append_message(user_message("second question", 3)).unwrap();
    session.append_message(assistant_message("second answer", 4)).unwrap();
    let new_file = session.create_branched_session(&id1).unwrap().unwrap();
    assert!(exists_sync(&new_file));
    session
        .append_custom_entry(
            &JsString::from("preset-state"),
            Some(JsValue::from(serde_json::json!({"name":"plan"}))),
        )
        .unwrap();
    session.append_message(assistant_message("new answer", 5)).unwrap();
    assert!(exists_sync(&new_file));
    let records: Vec<serde_json::Value> = fs::read_to_string(encode_node_utf8(&new_file))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.iter().filter(|record| record["type"] == "session").count(), 1);
    let entry_ids: Vec<&str> = records
        .iter()
        .filter(|record| record["type"] != "session")
        .filter_map(|record| record["id"].as_str())
        .collect();
    let unique: std::collections::HashSet<&str> = entry_ids.iter().copied().collect();
    assert_eq!(unique.len(), entry_ids.len());
}

#[test]
fn update_compaction_summary_rewrites_and_restores_on_failure() {
    let dir = temp_dir("session-compaction-edit");
    let mut session = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session.append_message(user_message("old question", 1)).unwrap();
    session.append_message(assistant_message("old answer", 2)).unwrap();
    let first_kept = session.append_message(user_message("kept question", 3)).unwrap();
    session.append_message(assistant_message("kept answer", 4)).unwrap();
    let compaction_id = session
        .append_compaction(
            &JsString::from("original summary"),
            &first_kept,
            42_000.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                details: Some(JsValue::from(serde_json::json!({"source":"test"}))),
                from_hook: Some(true),
                duration_ms: Some(321.0),
                ..Default::default()
            },
        )
        .unwrap();
    session.append_message(user_message("new question", 5)).unwrap();
    session.append_message(assistant_message("new answer", 6)).unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    let leaf = session.get_leaf_id().unwrap().to_owned();

    session
        .update_compaction_summary(&compaction_id, &JsString::from("edited summary"))
        .unwrap();
    let reopened = SessionManager::open(&file, None, None).unwrap();
    let compaction = reopened.get_entry(&compaction_id).unwrap().as_compaction().unwrap();
    assert_eq!(compaction.summary, "edited summary");
    assert_eq!(
        compaction.details.as_deref(),
        Some(&JsValue::from(serde_json::json!({"source":"test"})))
    );
    assert_eq!(reopened.get_leaf_id(), Some(&leaf));
    assert_eq!(reopened.build_session_context().messages[0].role(), "compactionSummary");

    let provider_native = pi_ai::types::ProviderNativeContext {
        provider: "openai".to_owned(),
        api: "openai-responses".to_owned(),
        format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
        value: JsValue::from(
            serde_json::json!([{"type":"compaction_summary","encrypted_content":"encrypted-native-checkpoint"}]),
        ),
    };
    let id = session
        .append_compaction(
            &JsString::from("native summary"),
            &first_kept,
            42_000.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                details: Some(JsValue::from(serde_json::json!({"type":"openai-remote-compaction"}))),
                from_hook: Some(true),
                duration_ms: Some(321.0),
                provider_native: Some(provider_native),
            },
        )
        .unwrap();
    session
        .update_compaction_summary(&id, &JsString::from("edited plaintext summary"))
        .unwrap();
    let reopened = SessionManager::open(&file, None, None).unwrap();
    let edited = reopened.get_entry(&id).unwrap().as_compaction().unwrap();
    assert_eq!(edited.summary, "edited plaintext summary");
    assert_eq!(edited.details, None);
    assert_eq!(edited.provider_native, None);
    let messages = reopened.build_session_context().messages;
    assert_eq!(messages[0].role(), "compactionSummary");
    assert!(
        !serde_json::to_string(&messages[0])
            .unwrap()
            .contains("encrypted-native-checkpoint")
    );
}

/// A reader that opened the file before the edit still sees the complete old history: the edit
/// never empties the saved file, so a full disk or a kill during the write cannot lose it.
#[test]
fn update_compaction_summary_never_empties_the_saved_history() {
    use std::io::Read;
    let dir = temp_dir("session-compaction-atomic");
    let dir = JsString::from(&dir.display().to_string());
    let mut session = SessionManager::create(&dir, Some(&dir), None).unwrap();
    let first_kept = session.append_message(user_message("kept", 1)).unwrap();
    session.append_message(assistant_message("answer", 2)).unwrap();
    let id = session
        .append_compaction(&"original summary".into(), &first_kept, 42_000.0, Default::default())
        .unwrap();
    session.append_message(user_message("later", 3)).unwrap();
    let file = encode_node_utf8(session.get_session_file().unwrap());
    let before = fs::read_to_string(&file).unwrap();
    let mut open_before_edit = fs::File::open(&file).unwrap();

    session
        .update_compaction_summary(&id, &"edited summary".into())
        .unwrap();

    let mut old = String::new();
    open_before_edit.read_to_string(&mut old).unwrap();
    assert_eq!(old, before);
    let after = fs::read_to_string(&file).unwrap();
    assert_eq!(after, before.replace("original summary", "edited summary"));
    session.append_message(user_message("after the edit", 4)).unwrap();
    assert!(fs::read_to_string(&file).unwrap().contains("after the edit"));
}

#[test]
fn update_compaction_summary_restores_when_persistence_fails() {
    let dir = temp_dir("session-compaction-fail");
    let mut session = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    let first_kept = session.append_message(user_message("kept", 1)).unwrap();
    session.append_message(assistant_message("answer", 2)).unwrap();
    let id = session
        .append_compaction(
            &JsString::from("original summary"),
            &first_kept,
            42_000.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                from_hook: Some(true),
                duration_ms: Some(321.0),
                ..Default::default()
            },
        )
        .unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    fs::remove_file(encode_node_utf8(&file)).unwrap();
    fs::create_dir(encode_node_utf8(&file)).unwrap();
    assert!(
        session
            .update_compaction_summary(&id, &JsString::from("edited summary"))
            .is_err()
    );
    let compaction = session.get_entry(&id).unwrap().as_compaction().unwrap();
    assert_eq!(compaction.summary, "original summary");
}

#[test]
fn empty_string_leaf_from_jsonl_uses_last_entry_until_leaf_is_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty-leaf.jsonl");
    let parent_id = "parent";
    let leaf_id = "";
    let seed = concat!(
        r#"{"type":"session","version":3,"id":"empty-leaf-session","timestamp":"2025-01-01T00:00:00.000Z","cwd":"/tmp/project"}"#,
        "\n",
        r#"{"type":"message","id":"parent","parentId":null,"timestamp":"2025-01-01T00:00:01.000Z","message":{"role":"user","content":"parent text","timestamp":1}}"#,
        "\n",
        r#"{"type":"message","id":"","parentId":"parent","timestamp":"2025-01-01T00:00:02.000Z","message":{"role":"user","content":"leaf text","timestamp":2}}"#,
        "\n",
    );
    fs::write(&path, seed).unwrap();
    let path = JsString::from(path.to_str().unwrap());
    let directory = JsString::from(dir.path().to_str().unwrap());
    let mut manager = SessionManager::open(&path, Some(&directory), None).unwrap();

    assert_eq!(manager.get_leaf_id(), Some(&JsString::from(leaf_id)));
    assert_eq!(ids(&manager.build_context_entries()), [parent_id, leaf_id]);
    assert_eq!(
        manager.build_session_context().messages,
        [user_message("parent text", 1), user_message("leaf text", 2)]
    );

    manager.reset_leaf();
    assert_eq!(manager.get_leaf_id(), None);
    assert!(manager.build_context_entries().is_empty());
    assert!(manager.build_session_context().messages.is_empty());
}

#[test]
fn custom_entries_participate_in_the_tree_but_not_context() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    let msg1 = session.append_message(user_message("hello", 1)).unwrap();
    let custom = session
        .append_custom_entry(
            &JsString::from("my_data"),
            Some(JsValue::from(serde_json::json!({"foo":"bar"}))),
        )
        .unwrap();
    let msg2 = session.append_message(assistant_message("hi", 2)).unwrap();
    let entries = session.get_entries();
    assert_eq!(entries.len(), 3);
    let custom_entry = session.get_entry(&custom).unwrap();
    match custom_entry {
        SessionEntry::Known(KnownSessionEntry::Custom(entry)) => {
            assert_eq!(entry.custom_type, "my_data");
            assert_eq!(entry.data, (Some(serde_json::json!({"foo":"bar"}))).map(JsValue::from));
            assert_eq!(entry.parent_id.as_ref(), Some(&msg1));
        }
        other => panic!("unexpected entry {other:?}"),
    }
    assert_eq!(ids(&session.get_branch(None)), [msg1, custom, msg2]);
    assert_eq!(session.build_session_context().messages.len(), 2);
}

#[test]
fn session_info_listing_uses_message_timestamps_and_skips_extension_prompts() {
    let dir = temp_dir("session-info");
    let mut session = SessionManager::create(
        &JsString::from("/tmp"),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session
        .append_message(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("coordination update")),
            input_source: Some(pi_ai::types::InputSource::Extension),
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    session
        .append_message(assistant_message("coordination acknowledged", 2))
        .unwrap();
    session
        .append_message(user_message("resume the implementation", 3))
        .unwrap();
    session
        .append_message(assistant_message("implementation resumed", 1_700_000_000_000))
        .unwrap();
    let sessions = SessionManager::list(
        &JsString::from("/tmp"),
        Some(&JsString::from(&dir.display().to_string())),
        None,
        None,
    )
    .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].first_message, "resume the implementation");
    assert_eq!(sessions[0].modified, 1_700_000_000_000.0);
    assert_eq!(sessions[0].message_count, 4);
}

#[test]
fn lists_sessions_scoped_by_cwd() {
    let dir = temp_dir("session-list");
    let project_a = dir.join("project-a");
    let project_b = dir.join("project-b");
    fs::create_dir_all(&project_a).unwrap();
    fs::create_dir_all(&project_b).unwrap();
    for (project, label) in [(&project_a, "from A"), (&project_b, "from B")] {
        let mut session = SessionManager::create(
            &JsString::from(&project.display().to_string()),
            Some(&JsString::from(&dir.display().to_string())),
            None,
        )
        .unwrap();
        session.append_message(user_message(label, 1)).unwrap();
        session
            .append_message(assistant_message(&format!("reply to {label}"), 2))
            .unwrap();
    }
    let current = SessionManager::list(
        &JsString::from(&project_a.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
        None,
    )
    .unwrap();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].cwd, project_a.display().to_string());
    let all = SessionManager::list_all(Some(&JsString::from(&dir.display().to_string())), None, None).unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn default_session_dir_encodes_cwd() {
    let dir = temp_dir("session-default-dir");
    let cwd = dir.join("project");
    let agent = dir.join("agent");
    fs::create_dir_all(&cwd).unwrap();
    let expected = format!(
        "--{}--",
        cwd.display()
            .to_string()
            .trim_start_matches('/')
            .replace(['/', '\\', ':'], "-")
    );
    assert_eq!(
        get_default_session_dir_path(
            &JsString::from(&cwd.display().to_string()),
            &JsString::from(&agent.display().to_string())
        )
        .unwrap(),
        agent.join("sessions").join(expected).display().to_string()
    );
    let created = get_default_session_dir(
        &JsString::from(&cwd.display().to_string()),
        Some(&JsString::from(&agent.display().to_string())),
    )
    .unwrap();
    assert!(exists_sync(&created));
}

#[test]
fn continues_most_recent_session() {
    let dir = temp_dir("session-continue");
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    let mut session = SessionManager::create(
        &JsString::from(&project.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session.append_message(user_message("hello", 1)).unwrap();
    session.append_message(assistant_message("hi", 2)).unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    let continued = SessionManager::continue_recent(
        &JsString::from(&project.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
    )
    .unwrap();
    assert_eq!(continued.get_session_file(), Some(&file));
}

#[test]
fn tree_entry_ids_helper_matches_tree_order() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    let id1 = session.append_message(user_message("1", 1)).unwrap();
    let id2 = session.append_message(assistant_message("2", 2)).unwrap();
    assert_eq!(tree_ids(&session.get_tree()), [id1, id2]);
}

#[test]
fn control_db_metadata_persists_model_and_thinking_level() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let sessions = dir.path().join("sessions").display().to_string();
    let control_db = dir.path().join("control.db").display().to_string();
    let mut session = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&sessions)), None).unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    session
        .append_message(user_message("hello", 1_700_000_000_000))
        .unwrap();

    session
        .set_session_model(&JsString::from("faux"), &JsString::from("faux-1"))
        .expect("set model");
    session
        .set_session_thinking_level(&JsString::from("high"))
        .expect("set thinking level");

    let settings = session
        .read_persisted_session_settings()
        .expect("read settings")
        .expect("persisted settings");
    let model = settings.model.expect("persisted model");
    assert_eq!(model.provider, "faux");
    assert_eq!(model.model_id, "faux-1");
    assert_eq!(settings.thinking_level.as_ref(), Some(&JsString::from("high")));
}

#[test]
fn custom_session_ids_round_trip() {
    let mut session = SessionManager::in_memory(None, None).unwrap();
    session
        .new_session(Some(NewSessionOptions {
            id: Some(JsString::from("abc-123_def.456")),
            ..NewSessionOptions::default()
        }))
        .unwrap();
    assert_eq!(session.get_session_id(), "abc-123_def.456");
    assert_eq!(session.get_header().unwrap().id(), "abc-123_def.456");
    assert_eq!(session.get_header().unwrap().version(), Some(CURRENT_SESSION_VERSION));
}

#[test]
fn control_db_errors_fail_metadata_calls_but_not_a_saved_entry() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let sessions = dir.path().join("sessions").display().to_string();
    let broken_db = dir.path().join("not-a-db").display().to_string();
    fs::create_dir_all(&broken_db).unwrap();
    let mut session = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&sessions)), None).unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from(&broken_db)), Default::default())
        .expect_err("restore from an unreadable control db throws");
    let session_file = session.get_session_file().unwrap().to_owned();

    assert!(session.get_session_goal_json().is_err());
    assert!(session.get_session_goal_json_for_session(&session_file).is_err());
    assert!(session.set_session_goal_json(&JsString::from("{}")).is_err());
    assert!(session.clear_session_goal_json().is_err());
    assert!(session.read_persisted_session_settings().is_err());
    assert!(
        session
            .set_session_model(&JsString::from("faux"), &JsString::from("faux-1"))
            .is_err()
    );
    assert!(session.set_session_thinking_level(&JsString::from("high")).is_err());
    session
        .append_message(user_message("hello", 1_700_000_000_000))
        .expect("the entry is saved even when its metadata snapshot is not");
    let reopened = SessionManager::open(&session_file, None, None).unwrap();
    assert_eq!(reopened.build_session_context().messages.len(), 1);
}

#[test]
fn metadata_empty_paths_and_model_fields_use_js_truthiness() {
    let mut session = SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from("")), Default::default())
        .expect("empty control db path is unset");
    session
        .set_session_goal_json(&JsString::from("{\"goal\":1}"))
        .expect("in-memory goal");
    assert_eq!(
        session.get_session_goal_json().unwrap().as_ref(),
        Some(&JsString::from("{\"goal\":1}"))
    );
    session.clear_session_goal_json().expect("clear in-memory goal");
    assert_eq!(session.get_session_goal_json().unwrap(), None);

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let sessions = dir.path().join("sessions").display().to_string();
    let control_db = dir.path().join("control.db").display().to_string();
    let mut persisted = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&sessions)), None).unwrap();
    let cwd_before = persisted.get_cwd().to_owned();
    persisted
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db)),
            SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: Some(JsString::default()),
            },
        )
        .expect("empty cwd override is ignored");
    assert_eq!(*persisted.get_cwd(), cwd_before);

    let session_file = persisted.get_session_file().unwrap().to_owned();
    write_session_metadata(
        &control_db,
        &WritableSessionMetadata {
            session_path: session_file,
            id: persisted.get_session_id().to_owned(),
            cwd: cwd_before,
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: None,
            subagent_name: None,
            model_provider: Some(String::new()),
            model_id: Some(String::new()),
            thinking_level: None,
            created_at: JsString::from("2026-01-01T00:00:00.000Z"),
            modified_at: JsString::from("2026-01-01T00:00:00.000Z"),
            message_count: 0,
            first_message: JsString::default(),
        },
    )
    .expect("seed metadata");
    let settings = persisted
        .read_persisted_session_settings()
        .expect("read settings")
        .expect("metadata row");
    assert!(settings.model.is_none(), "empty model fields count as unset");
}

#[test]
fn appending_messages_writes_the_metadata_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let sessions = dir.path().join("sessions").display().to_string();
    let control_db = dir.path().join("control.db").display().to_string();
    let mut session = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&sessions)), None).unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let session_file = session.get_session_file().unwrap().to_owned();

    session
        .append_message(user_message("hello", 1_700_000_000_000))
        .expect("append message");
    let metadata = read_session_metadata(&control_db, &session_file)
        .expect("read metadata")
        .expect("snapshot after message append");
    assert_eq!(metadata.message_count, 1);
    assert_eq!(metadata.first_message, "hello");

    session
        .set_session_name(Some(&JsString::from("Named session")), None)
        .expect("set session name");
    let metadata = read_session_metadata(&control_db, &session_file)
        .expect("read metadata")
        .expect("snapshot after name write");
    assert_eq!(metadata.name.as_ref(), Some(&JsString::from("Named session")));
    assert_eq!(
        session.get_session_name().as_ref(),
        Some(&JsString::from("Named session"))
    );
}
