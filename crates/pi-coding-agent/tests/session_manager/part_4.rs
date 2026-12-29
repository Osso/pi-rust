use super::*;

#[test]
fn set_session_sandbox_profile_persists_and_clears() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;

    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let sessions = dir.path().join("sessions").display().to_string();
    let control_db = dir.path().join("control.db").display().to_string();
    let mut session = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&sessions)), None).unwrap();
    assert!(!session.set_session_sandbox_profile(None).expect("no control db"));
    session
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let session_file = session.get_session_file().unwrap().to_owned();
    session
        .append_message(user_message("hello", 1))
        .expect("append message");

    assert!(
        session
            .set_session_sandbox_profile(Some(SandboxProfileName::ReadOnly))
            .expect("write profile")
    );
    assert!(exists_sync(&session_file), "profile write persists for recovery");
    let settings = session.read_persisted_session_settings().unwrap().unwrap();
    assert_eq!(settings.sandbox_profile, Some(SandboxProfileName::ReadOnly));

    assert!(session.set_session_sandbox_profile(None).expect("clear profile"));
    let settings = session.read_persisted_session_settings().unwrap().unwrap();
    assert_eq!(settings.sandbox_profile, None);
}

#[test]
fn metadata_backed_listing_prefers_control_db_and_excludes_subagents() {
    use pi_coding_agent::core::session_control_db::get_control_db_path;

    let dir = temp_dir("session-metadata-list");
    let session_dir = dir.join("sessions");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let cwd = dir.display().to_string();
    let mut session = SessionManager::create(
        &JsString::from(&cwd),
        Some(&JsString::from(&session_dir.display().to_string())),
        None,
    )
    .unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from(&control_db_path)), Default::default())
        .unwrap();
    session.append_message(user_message("hello", 1)).unwrap();
    session.append_message(assistant_message("hi", 2)).unwrap();
    let session_file = session.get_session_file().unwrap().to_owned();

    let subagent_path = session_dir.join("subagent.jsonl").display().to_string();
    write_session_metadata(
        &control_db_path,
        &WritableSessionMetadata {
            session_path: JsString::from(subagent_path),
            id: JsString::from("subagent"),
            cwd: JsString::from(cwd.clone()),
            name: None,
            parent_session_path: Some(session_file.clone()),
            archived_at: None,
            is_archived: None,
            is_subagent: Some(true),
            subagent_name: Some(JsString::from("worker")),
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: JsString::from("2026-01-01T00:00:00.000Z"),
            modified_at: JsString::from("2026-01-01T00:10:00.000Z"),
            message_count: 1,
            first_message: JsString::from("task"),
        },
    )
    .unwrap();

    let listed = SessionManager::list(
        &JsString::from(&cwd),
        Some(&JsString::from(&session_dir.display().to_string())),
        None,
        Some(&JsString::from(&control_db_path)),
    )
    .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, session_file);
    assert_eq!(listed[0].message_count, 2);
    assert_eq!(listed[0].first_message, "hello");

    let archived_path = session_dir.join("archived.jsonl").display().to_string();
    write_session_metadata(
        &control_db_path,
        &WritableSessionMetadata {
            session_path: JsString::from(archived_path),
            id: JsString::from("archived"),
            cwd: JsString::from(cwd),
            name: Some(JsString::from("Old")),
            parent_session_path: None,
            archived_at: Some("2026-01-02T00:00:00.000Z".to_owned()),
            is_archived: None,
            is_subagent: None,
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: JsString::from("2026-01-01T00:00:00.000Z"),
            modified_at: JsString::from("2026-01-01T00:10:00.000Z"),
            message_count: 3,
            first_message: JsString::from("archived"),
        },
    )
    .unwrap();

    let archived = SessionManager::list_archived(None, Some(&JsString::from(&control_db_path))).unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].id, "archived");
    assert_eq!(archived[0].name.as_ref(), Some(&JsString::from("Old")));
    assert_eq!(archived[0].is_archived, Some(true));
    assert!(
        SessionManager::list_archived(None, None).unwrap().is_empty(),
        "archived listing requires a control database"
    );

    let all = SessionManager::list_all(
        Some(&JsString::from(&session_dir.display().to_string())),
        None,
        Some(&JsString::from(&control_db_path)),
    )
    .unwrap();
    assert_eq!(all.len(), 1, "subagents and archived sessions are excluded");
    assert_eq!(all[0].path, session_file);
}

#[test]
fn metadata_listing_scopes_by_cwd_and_returns_control_db_order() {
    use pi_coding_agent::core::session_control_db::get_control_db_path;

    let dir = temp_dir("session-metadata-scope");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let sessions_a = dir.join("sessions-a");
    let sessions_b = dir.join("sessions-b");
    let cwd_a = dir.join("repo-a").display().to_string();
    let cwd_b = dir.join("repo-b").display().to_string();
    for cwd in [&cwd_a, &cwd_b] {
        fs::create_dir_all(cwd).unwrap();
    }
    let mut session_a = SessionManager::create(
        &JsString::from(&cwd_a),
        Some(&JsString::from(&sessions_a.display().to_string())),
        None,
    )
    .unwrap();
    session_a
        .set_metadata_control_db_path(Some(&JsString::from(&control_db_path)), Default::default())
        .unwrap();
    session_a.append_message(user_message("a", 1)).unwrap();
    session_a.append_message(assistant_message("a", 2)).unwrap();
    let path_a = session_a.get_session_file().unwrap().to_owned();

    let mut session_b = SessionManager::create(
        &JsString::from(&cwd_b),
        Some(&JsString::from(&sessions_b.display().to_string())),
        None,
    )
    .unwrap();
    session_b
        .set_metadata_control_db_path(Some(&JsString::from(&control_db_path)), Default::default())
        .unwrap();
    session_b.append_message(user_message("b", 1)).unwrap();
    session_b.append_message(assistant_message("b", 2)).unwrap();
    let path_b = session_b.get_session_file().unwrap().to_owned();

    let scoped = SessionManager::list(
        &JsString::from(&cwd_a),
        Some(&JsString::from(&sessions_a.display().to_string())),
        None,
        Some(&JsString::from(&control_db_path)),
    )
    .unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].path, path_a);

    let all = SessionManager::list_all(None, None, Some(&JsString::from(&control_db_path))).unwrap();
    assert_eq!(all.len(), 2);
    let newest = read_session_metadata(&control_db_path, &path_b).unwrap().unwrap();
    let oldest = read_session_metadata(&control_db_path, &path_a).unwrap().unwrap();
    let expected_first = if newest.modified_at >= oldest.modified_at {
        path_b.clone()
    } else {
        path_a
    };
    assert_eq!(all[0].path, expected_first, "listing keeps control-db modified order");

    let scoped_b = SessionManager::list_all(
        Some(&JsString::from(&sessions_b.display().to_string())),
        None,
        Some(&JsString::from(&control_db_path)),
    )
    .unwrap();
    assert_eq!(scoped_b.len(), 1);
    assert_eq!(scoped_b[0].path, path_b);
}

#[test]
fn open_preserves_a_freshly_persisted_header() {
    let dir = temp_dir("session-open-header");
    let session_dir = dir.join("sessions").display().to_string();
    let mut created = SessionManager::create(
        &JsString::from(&dir.display().to_string()),
        Some(&JsString::from(&session_dir)),
        Some(NewSessionOptions {
            id: Some(JsString::from("fresh-header")),
            parent_session: Some(JsString::from("/parent/session.jsonl")),
            ..Default::default()
        }),
    )
    .unwrap();
    created.persist_for_recovery().unwrap();
    let path = created.get_session_file().unwrap().to_owned();
    let created_id = created.get_session_id().to_owned();
    drop(created);

    let opened = SessionManager::open(&path, Some(&JsString::from(&session_dir)), None).unwrap();
    assert_eq!(*opened.get_session_id(), created_id);
    assert_eq!(
        opened.get_session_name(),
        None,
        "names come from control-db metadata, not historical session_info entries"
    );
    assert_eq!(*opened.get_cwd(), dir.to_str().expect("utf-8 path"));
    let header = opened.get_header().expect("header");
    assert_eq!(*header.id(), created_id);
    assert_eq!(header.version(), Some(CURRENT_SESSION_VERSION));
    assert_eq!(header.parent_session(), Some(&JsString::from("/parent/session.jsonl")));

    let header_only_dir = temp_dir("session-open-header-only");
    let header_only_dir_path = header_only_dir.display().to_string();
    let mut header_only = SessionManager::create(
        &JsString::from(&header_only_dir_path),
        Some(&JsString::from(&header_only_dir.join("sessions").display().to_string())),
        Some(NewSessionOptions {
            id: Some(JsString::from("header-only")),
            ..Default::default()
        }),
    )
    .unwrap();
    header_only.persist_for_recovery().unwrap();
    let header_only_path = header_only.get_session_file().unwrap().to_owned();
    drop(header_only);
    let reopened = SessionManager::open(&header_only_path, None, None).unwrap();
    assert_eq!(reopened.get_session_id(), "header-only");
    assert_eq!(*reopened.get_cwd(), header_only_dir_path);
}

#[test]
fn relocation_moves_control_db_rows() {
    let dir = temp_dir("session-relocate-control-db");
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
    let source_file = Path::new(&encode_node_utf8(&source_dir)).join("relocating.jsonl");
    write_jsonl(
        &source_file,
        &[
            header_json("relocating-session", &project_a.display().to_string()),
            serde_json::json!({"type":"message","id":"m-1","parentId":null,"timestamp":"2026-08-04T00:00:00.000Z","message":{"role":"user","content":"hello","timestamp":1}}),
        ],
    );
    let control_db = dir.join("control.db").display().to_string();
    let mut session = SessionManager::open(
        &JsString::from(&source_file.display().to_string()),
        Some(&source_dir),
        None,
    )
    .unwrap();
    session
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let old_path = session.get_session_file().unwrap().to_owned();
    session
        .set_session_goal_json(&JsString::from("{\"goal\":\"moved\"}"))
        .expect("goal write");

    session
        .relocate(
            &JsString::from(&project_b.display().to_string()),
            Some(&JsString::from(&agent_dir.display().to_string())),
        )
        .expect("relocate");
    let new_path = session.get_session_file().unwrap().to_owned();
    assert_ne!(old_path, new_path);
    assert_eq!(
        read_session_goal(&control_db, &new_path).expect("read moved goal"),
        Some(JsString::from("{\"goal\":\"moved\"}".to_owned()))
    );
    assert_eq!(
        read_session_goal(&control_db, &old_path).expect("read old goal"),
        None,
        "control-db rows move with the session file"
    );
}

#[test]
fn opening_an_empty_file_resets_names_without_restoring_stale_metadata() {
    let dir = tempfile::tempdir().expect("fixture");
    let cwd = dir.path().display().to_string();
    let db = dir.path().join("control.sqlite").display().to_string();
    let empty = dir.path().join("empty.jsonl").display().to_string();
    fs::write(&empty, "").expect("empty session file");
    write_session_metadata(&db, &metadata_row(&empty, "stale", &cwd, Some("Stale Name"))).expect("stale metadata");
    let mut manager =
        SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&cwd)), None).expect("manager");
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), Default::default())
        .expect("attach metadata");
    manager
        .set_session_name(Some(&JsString::from("Original Name")), None)
        .expect("original name");
    manager
        .set_session_file(&JsString::from(&empty))
        .expect("initialize empty file");
    assert_eq!(manager.get_session_name(), None);
    assert!(!manager.has_session_name_state());
    assert_ne!(manager.get_session_id(), "stale");
}

fn assert_v4_entry_id(id: &JsString) {
    let pattern = regex::Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").unwrap();
    let id = encode_node_utf8(id);
    assert!(pattern.is_match(&id), "not a UUIDv4: {id}");
}

#[test]
fn seeded_session_format_and_native_appends_have_exact_wire_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = JsString::from(dir.path().join("seed.jsonl").to_str().unwrap());
    let directory = JsString::from(dir.path().to_str().unwrap());
    let seed = concat!(
        r#"{"type":"session","version":3,"id":"ts-session","timestamp":"2025-01-01T00:00:00.000Z","cwd":"/tmp/project"}"#,
        "\n",
        r#"{"type":"message","id":"a1b2c3d4","parentId":null,"timestamp":"2025-01-01T00:00:01.000Z","message":{"role":"user","content":"hello from ts","timestamp":1}}"#,
        "\n",
        r#"{"type":"message","id":"e5f60718","parentId":"a1b2c3d4","timestamp":"2025-01-01T00:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"hi from ts"}],"api":"anthropic-messages","provider":"anthropic","model":"claude-test","usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":2,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":2}}"#,
        "\n",
    );
    fs::write(encode_node_utf8(&path), seed).unwrap();
    let mut manager = SessionManager::open(&path, Some(&directory), None).unwrap();
    assert_eq!(manager.get_session_id(), "ts-session");
    assert_eq!(manager.get_cwd(), &JsString::from("/tmp/project"));
    let legacy_leaf = JsString::from("e5f60718");
    assert_eq!(manager.get_leaf_id(), Some(&legacy_leaf));
    assert_eq!(manager.build_session_context().messages.len(), 2);
    let id = manager.append_message(user_message("appended by rust", 3)).unwrap();
    assert_v4_entry_id(&id);
    let bytes = fs::read_to_string(encode_node_utf8(&path)).unwrap();
    let suffix = bytes.strip_prefix(seed).expect("preexisting bytes unchanged");
    let line = pi_js_compat::js_json::parse_lossless(suffix.trim_end()).unwrap();
    let timestamp = line["timestamp"].as_string().unwrap();
    assert_eq!(
        suffix,
        format!(
            r#"{{"type":"message","id":{},"parentId":"e5f60718","timestamp":{},"message":{{"role":"user","content":"appended by rust","timestamp":3}}}}"#,
            serde_json::to_string(&id).unwrap(),
            serde_json::to_string(timestamp).unwrap()
        ) + "\n"
    );
    let reopened = SessionManager::open(&path, Some(&directory), None).unwrap();
    assert_eq!(reopened.get_entries().len(), 3);
    assert_eq!(reopened.get_leaf_id(), Some(&id));
    assert_eq!(ids(&reopened.get_branch(None)), ["a1b2c3d4".into(), legacy_leaf, id]);
}

#[test]
fn native_new_session_preserves_header_and_message_wire_format() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let mut session = SessionManager::create(
        &cwd,
        Some(&cwd),
        Some(NewSessionOptions {
            id: Some("wire-session".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    let user_id = session.append_message(user_message("hello", 1)).unwrap();
    let assistant_id = session.append_message(assistant_message("world", 2)).unwrap();
    assert_v4_entry_id(&user_id);
    assert_v4_entry_id(&assistant_id);
    assert_ne!(user_id, assistant_id);
    let contents = fs::read_to_string(encode_node_utf8(session.get_session_file().unwrap())).unwrap();
    let lines = contents.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 3);
    let timestamp = |line: &str| {
        let json = pi_js_compat::js_json::parse_lossless(line).unwrap();
        serde_json::to_string(json["timestamp"].as_string().unwrap()).unwrap()
    };
    let header_time = timestamp(lines[0]);
    let first_time = timestamp(lines[1]);
    let second_time = timestamp(lines[2]);
    let cwd = serde_json::to_string(&cwd).unwrap();
    let user_id = serde_json::to_string(&user_id).unwrap();
    let assistant_id = serde_json::to_string(&assistant_id).unwrap();
    let expected = [
        format!(r#"{{"type":"session","version":3,"id":"wire-session","timestamp":{header_time},"cwd":{cwd}}}"#),
        format!(r#"{{"type":"message","id":{user_id},"parentId":null,"timestamp":{first_time},"message":{{"role":"user","content":"hello","timestamp":1}}}}"#),
        format!(r#"{{"type":"message","id":{assistant_id},"parentId":{user_id},"timestamp":{second_time},"message":{{"role":"assistant","content":[{{"type":"text","text":"world"}}],"api":"anthropic-messages","provider":"anthropic","model":"claude-test","usage":{{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}}}},"stopReason":"stop","timestamp":2}}}}"#),
    ].join("\n") + "\n";
    assert_eq!(contents, expected);
}

/// QA round 69: indexing opened the control DB once per session, so the first listing of 3,000
/// sessions took 17-36 s. All missing rows are now written in one transaction.
#[test]
fn first_listing_indexes_thousands_of_sessions_quickly() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    for index in 0..2_000 {
        let id = format!("{index:08}-1111-4111-8111-111111111111");
        let header = serde_json::json!({"type":"session","version":3,"id":id,"timestamp":"2026-01-01T00:00:00.000Z","cwd":format!("/project-{}", index % 20)});
        let message = serde_json::json!({"type":"message","id":"first","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z","message":{"role":"user","content":format!("hello {index}"),"timestamp":1}});
        fs::write(dir.join(format!("{id}.jsonl")), format!("{header}\n{message}\n")).unwrap();
    }
    let dir = JsString::from(dir.to_str().unwrap());
    let db = JsString::from(root.path().join("control.sqlite").to_str().unwrap());

    let started = std::time::Instant::now();
    let sessions = SessionManager::list_all(Some(&dir), None, Some(&db)).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(sessions.len(), 2_000);
    assert!(
        read_session_metadata(&db, sessions[0].path.clone()).unwrap().is_some(),
        "listing must index the sessions"
    );
    assert!(elapsed < std::time::Duration::from_secs(5), "indexing took {elapsed:?}");
}
