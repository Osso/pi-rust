use super::*;

#[test]
fn rewrites_empty_files_and_rejects_non_session_files() {
    let dir = temp_dir("session-corrupt");
    let empty = dir.join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    let manager = SessionManager::open(
        &JsString::from(&empty.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert!(!manager.get_session_id().is_empty());
    assert!(manager.get_header().is_some());
    let content = fs::read_to_string(&empty).unwrap();
    assert_eq!(content.lines().count(), 1);
    assert_eq!(
        *manager.get_session_file().unwrap(),
        empty.to_str().expect("utf-8 path")
    );

    let no_header = dir.join("no-header.jsonl");
    let original = "{\"type\":\"message\",\"id\":\"abc\",\"parentId\":\"orphaned\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"message\":{\"role\":\"assistant\",\"content\":\"test\"}}\n";
    fs::write(&no_header, original).unwrap();
    let error = SessionManager::open(
        &JsString::from(&no_header.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        format!("Session file is not a valid pi session: {}", no_header.display())
    );
    assert_eq!(fs::read_to_string(&no_header).unwrap(), original);

    let non_session = dir.join("not-a-session.log");
    fs::write(&non_session, "{\"type\":\"event\",\"data\":\"not a session\"}\n").unwrap();
    assert!(SessionManager::open(&JsString::from(&non_session.display().to_string()), None, None).is_err());
}

#[test]
fn loads_active_compacted_slice() {
    let dir = temp_dir("session-active-slice");
    let file = dir.join("compacted.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old 1","timestamp":1}}),
            serde_json::json!({"type":"message","id":"old-2","parentId":"old-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old 2","timestamp":1}}),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"old-2","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept 1","timestamp":1}}),
            serde_json::json!({"type":"message","id":"kept-2","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept 2","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-2","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after 1","timestamp":1}}),
            serde_json::json!({"type":"message","id":"after-2","parentId":"after-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after 2","timestamp":1}}),
        ],
    );
    let session = SessionManager::open(
        &JsString::from(&file.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(
        ids(&session.get_entries()),
        ["kept-1", "kept-2", "compaction-1", "after-1", "after-2"]
    );
}

#[test]
fn summarized_jsonl_session_info_is_not_authoritative() {
    let dir = temp_dir("session-name-slice");
    let file = dir.join("named-compacted.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old","timestamp":1}}),
            serde_json::json!({"type":"session_info","id":"name-old","parentId":"old-1","timestamp":"2025-01-01T00:00:01Z","name":"Old Name"}),
            serde_json::json!({"type":"session_info","id":"name-new","parentId":"name-old","timestamp":"2025-01-01T00:00:02Z","name":"Current Name"}),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"name-new","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:03Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let session = SessionManager::open(
        &JsString::from(&file.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(session.get_session_name(), None);
    assert!(!session.has_session_name_state());
    assert_eq!(ids(&session.get_entries()), ["kept-1", "compaction-1", "after-1"]);
}

#[test]
fn restores_the_sqlite_session_name_without_loading_pre_cutoff_session_info() {
    let dir = temp_dir("session-name-sqlite");
    let file = dir.join("sqlite-named-compacted.jsonl");
    let control_db_path = dir.join("control.sqlite").display().to_string();
    let initial_cwd = dir.join("initial").display().to_string();
    let relocated_cwd = dir.join("relocated").display().to_string();
    write_jsonl(
        &file,
        &[
            header_json("session-1", &initial_cwd),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old","timestamp":1}}),
            serde_json::json!({
                "type":"custom_message",
                "id":"cwd-change",
                "parentId":"old-1",
                "timestamp":"2025-01-01T00:00:01Z",
                "customType":"cwd_changed",
                "content":format!("Working directory changed to {relocated_cwd}."),
                "details":{"previousCwd":initial_cwd,"cwd":relocated_cwd},
                "display":true
            }),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"cwd-change","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:02Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let session_path = file.display().to_string();
    let mut metadata = metadata_row(&session_path, "session-1", &relocated_cwd, Some("SQLite Session Name"));
    metadata.message_count = 3;
    write_session_metadata(&control_db_path, &metadata).expect("metadata");

    let mut session = SessionManager::open(
        &JsString::from(&session_path),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .expect("attach control db");

    assert!(
        !session
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "session_info")
    );
    assert_eq!(*session.get_cwd(), relocated_cwd);
    assert_eq!(
        session.get_session_name().as_ref(),
        Some(&JsString::from("SQLite Session Name"))
    );
    assert!(session.has_session_name_state());
}

#[test]
fn restores_an_explicit_name_clear_without_making_the_session_autoname_eligible() {
    let dir = temp_dir("session-name-clear");
    let control_db_path = dir.join("control.sqlite").display().to_string();
    let file = dir.join("cleared.jsonl");
    write_jsonl(&file, &[header_json("cleared", &dir.display().to_string())]);
    let session_path = file.display().to_string();
    write_session_metadata(
        &control_db_path,
        &metadata_row(&session_path, "cleared", &dir.display().to_string(), None),
    )
    .expect("metadata");
    write_session_name(&control_db_path, &session_path, None, None).expect("explicit clear");

    let mut session = SessionManager::open(
        &JsString::from(&session_path),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    session
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .expect("attach control db");

    assert_eq!(session.get_session_name(), None);
    assert!(session.has_session_name_state());
    let state = read_session_name_state(&control_db_path, &session_path).expect("state");
    assert_eq!(state.name, None);
    assert!(state.has_stored_value);
}

#[test]
fn rehydrates_the_sqlite_session_name_when_switching_files() {
    let dir = temp_dir("session-name-switch");
    let control_db_path = dir.join("control.sqlite").display().to_string();
    let cwd = dir.display().to_string();
    let first = dir.join("first.jsonl");
    let second = dir.join("second.jsonl");
    for (file, id, name) in [(&first, "first", "First Name"), (&second, "second", "Second Name")] {
        write_jsonl(file, &[header_json(id, &cwd)]);
        write_session_metadata(
            &control_db_path,
            &metadata_row(&file.display().to_string(), id, &cwd, Some(name)),
        )
        .expect("metadata");
    }

    let mut session = SessionManager::open(
        &JsString::from(&first.display().to_string()),
        Some(&JsString::from(&cwd)),
        None,
    )
    .unwrap();
    session
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .expect("attach control db");
    assert_eq!(session.get_session_name().as_ref(), Some(&JsString::from("First Name")));

    session
        .set_session_file(&JsString::from(&second.display().to_string()))
        .expect("switch");
    assert_eq!(
        session.get_session_name().as_ref(),
        Some(&JsString::from("Second Name"))
    );
}

#[test]
fn does_not_carry_a_session_name_into_a_branched_session() {
    let mut session = SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap();
    let leaf_id = session.append_message(user_message("branch me", 1)).unwrap();
    session
        .set_session_name(Some(&JsString::from("Parent Name")), None)
        .expect("name");

    session.create_branched_session(&leaf_id).expect("branch");

    assert_eq!(session.get_session_name(), None);
    assert!(!session.has_session_name_state());
}

#[test]
fn active_slice_uses_latest_compaction() {
    let dir = temp_dir("session-latest-compaction");
    let file = dir.join("multiple-compactions.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old","timestamp":1}}),
            serde_json::json!({"type":"message","id":"first-kept","parentId":"old-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"first kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"first-kept","timestamp":"2025-01-01T00:00:00Z","summary":"first summary","firstKeptEntryId":"first-kept","tokensBefore":500}),
            serde_json::json!({"type":"message","id":"between","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"between","timestamp":1}}),
            serde_json::json!({"type":"message","id":"latest-kept","parentId":"between","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"latest kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-2","parentId":"latest-kept","timestamp":"2025-01-01T00:01:00Z","summary":"latest summary","firstKeptEntryId":"latest-kept","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-2","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let session = SessionManager::open(
        &JsString::from(&file.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(ids(&session.get_entries()), ["latest-kept", "compaction-2", "after-1"]);
}

#[test]
fn active_slice_errors_and_truncated_tail() {
    let dir = temp_dir("session-slice-errors");
    let broken = dir.join("broken-parent.jsonl");
    write_jsonl(
        &broken,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"leaf","parentId":"missing-parent","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"orphan","timestamp":1}}),
        ],
    );
    let error = SessionManager::open(
        &JsString::from(&broken.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("broken active parent chain"));

    let missing_first = dir.join("missing-first.jsonl");
    write_jsonl(
        &missing_first,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"old-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"missing-entry","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let error = SessionManager::open(
        &JsString::from(&missing_first.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("missing firstKeptEntryId"));

    let malformed = dir.join("malformed-interior.jsonl");
    write_jsonl(
        &malformed,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"kept-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let content = fs::read_to_string(&malformed).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    let mut broken_lines = lines.clone();
    broken_lines.insert(2, "not json");
    fs::write(&malformed, format!("{}\n", broken_lines.join("\n"))).unwrap();
    let error = SessionManager::open(
        &JsString::from(&malformed.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("malformed JSONL entry"));

    let truncated = dir.join("truncated-tail.jsonl");
    write_jsonl(
        &truncated,
        &[
            header_json("session-1", "/tmp"),
            serde_json::json!({"type":"message","id":"kept-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let mut content = fs::read_to_string(&truncated).unwrap();
    content.push_str("{\"type\":\"message\"");
    fs::write(&truncated, content).unwrap();
    let session = SessionManager::open(
        &JsString::from(&truncated.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(ids(&session.get_entries()), ["kept-1", "compaction-1", "after-1"]);
}

#[test]
fn restores_cwd_from_summarized_prefix() {
    let dir = temp_dir("session-cwd-prefix");
    let initial = dir.join("initial");
    let relocated = dir.join("relocated");
    let file = dir.join("compacted-cwd.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("session-1", &initial.display().to_string()),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"old","timestamp":1}}),
            serde_json::json!({"type":"custom_message","id":"cwd-change","parentId":"old-1","timestamp":"2025-01-01T00:00:00Z","customType":"cwd_changed","content":format!("Working directory changed to {}.", relocated.display()),"details":{"previousCwd":initial.display().to_string(),"cwd":relocated.display().to_string()},"display":true}),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"cwd-change","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let session = SessionManager::open(
        &JsString::from(&file.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(*session.get_cwd(), relocated.to_str().expect("utf-8 path"));
    assert_eq!(ids(&session.get_entries()), ["kept-1", "compaction-1", "after-1"]);
}

#[test]
fn clears_labels_omitted_before_retained_slice() {
    let dir = temp_dir("session-labels-slice");
    let file = dir.join("compacted-label.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("compacted-session", "/tmp"),
            serde_json::json!({"type":"message","id":"target","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"target","timestamp":1}}),
            serde_json::json!({"type":"label","id":"label-1","parentId":"target","timestamp":"2025-01-01T00:00:00Z","targetId":"target","label":"stale"}),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"label-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let session = SessionManager::open(
        &JsString::from(&file.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        None,
    )
    .unwrap();
    assert_eq!(session.get_label(&JsString::from("target")), None);
}

#[test]
fn relocation_preserves_the_complete_jsonl() {
    let dir = temp_dir("session-relocate");
    let project_a = dir.join("project-a");
    let project_b = dir.join("project-b");
    let agent_dir = dir.join("agent");
    fs::create_dir_all(&project_a).unwrap();
    fs::create_dir_all(&project_b).unwrap();
    let source_dir = get_default_session_dir(
        &JsString::from(&project_a.display().to_string()),
        Some(&JsString::from(&agent_dir.display().to_string())),
    )
    .unwrap();
    let source_file = Path::new(&encode_node_utf8(&source_dir)).join("compacted.jsonl");
    let entries = vec![
        serde_json::json!({"type":"session","version":3,"id":"session-1","timestamp":"2026-08-04T00:00:00.000Z","cwd":project_a.display().to_string()}),
        serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2026-08-04T00:00:00.000Z","message":{"role":"user","content":"summarized","timestamp":1}}),
        serde_json::json!({"type":"message","id":"kept-1","parentId":"old-1","timestamp":"2026-08-04T00:00:00.000Z","message":{"role":"user","content":"kept","timestamp":1}}),
        serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2026-08-04T00:00:03.000Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
        serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2026-08-04T00:00:00.000Z","message":{"role":"user","content":"after","timestamp":1}}),
    ];
    write_jsonl(&source_file, &entries);
    let original = fs::read_to_string(&source_file).unwrap();

    let mut session = SessionManager::open(
        &JsString::from(&source_file.display().to_string()),
        Some(&source_dir),
        None,
    )
    .unwrap();
    assert_eq!(ids(&session.get_entries()), ["kept-1", "compaction-1", "after-1"]);
    session
        .relocate(
            &JsString::from(&project_b.display().to_string()),
            Some(&JsString::from(&agent_dir.display().to_string())),
        )
        .unwrap();

    let moved = session.get_session_file().unwrap().to_owned();
    let expected_dir = get_default_session_dir(
        &JsString::from(&project_b.display().to_string()),
        Some(&JsString::from(&agent_dir.display().to_string())),
    )
    .unwrap();
    assert_eq!(
        moved,
        Path::new(&encode_node_utf8(&expected_dir))
            .join("compacted.jsonl")
            .display()
            .to_string()
    );
    assert!(!source_file.exists());
    assert_eq!(fs::read_to_string(encode_node_utf8(&moved)).unwrap(), original);
    assert_eq!(
        ids(&SessionManager::open(&moved, None, None).unwrap().get_entries()),
        ["kept-1", "compaction-1", "after-1"]
    );
}

#[test]
fn forks_only_the_active_compacted_slice() {
    let dir = temp_dir("session-fork-slice");
    let file = dir.join("fork-source.jsonl");
    write_jsonl(
        &file,
        &[
            header_json("session-1", &dir.display().to_string()),
            serde_json::json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"summarized","timestamp":1}}),
            serde_json::json!({"type":"message","id":"kept-1","parentId":"old-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"kept","timestamp":1}}),
            serde_json::json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":"2025-01-01T00:00:00Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
            serde_json::json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"after","timestamp":1}}),
        ],
    );
    let forks = dir.join("forks");
    let forked = SessionManager::fork_from(
        &JsString::from(&file.display().to_string()),
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&forks.display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("forked")),
            ..NewSessionOptions::default()
        }),
        None,
    )
    .unwrap();
    let forked_file = forked.get_session_file().unwrap().to_owned();
    let serialized_ids: Vec<String> = fs::read_to_string(encode_node_utf8(&forked_file))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|entry| entry.get("type").and_then(|value| value.as_str()) != Some("session"))
        .map(|entry| entry.get("id").unwrap().as_str().unwrap().to_owned())
        .collect();
    assert_eq!(serialized_ids, ["kept-1", "compaction-1", "after-1"]);
    assert_eq!(
        forked.get_header().unwrap().parent_session(),
        Some(&JsString::from(file.display().to_string()))
    );
}

#[test]
fn fork_selection_all_none_and_from() {
    let dir = temp_dir("session-fork-selection");
    let source = dir.join("source.jsonl");
    write_jsonl(
        &source,
        &[
            header_json("source", &dir.display().to_string()),
            serde_json::json!({"type":"message","id":"a","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"user","content":"a","timestamp":1}}),
            serde_json::json!({"type":"message","id":"b","parentId":"a","timestamp":"2025-01-01T00:00:00Z","message":{"role":"assistant","content":[{"type":"text","text":"b"}],"api":"x","provider":"x","model":"x","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":2}}),
        ],
    );
    let all = SessionManager::fork_from(
        &JsString::from(&source.display().to_string()),
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("all")),
            ..NewSessionOptions::default()
        }),
        None,
    )
    .unwrap();
    assert_eq!(all.get_entries().len(), 2);
    let none = SessionManager::fork_from(
        &JsString::from(&source.display().to_string()),
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("none")),
            ..NewSessionOptions::default()
        }),
        Some(ForkEntrySelection::None),
    )
    .unwrap();
    assert!(none.get_entries().is_empty());
    let from = SessionManager::fork_from(
        &JsString::from(&source.display().to_string()),
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&dir.display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("from")),
            ..NewSessionOptions::default()
        }),
        Some(ForkEntrySelection::From(JsString::from("a"))),
    )
    .unwrap();
    assert_eq!(ids(&from.get_entries()), ["a"]);
}
