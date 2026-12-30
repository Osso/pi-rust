use super::*;

#[test]
fn emits_initial_state_changes_and_stays_stable() {
    let initial = create_architect_observation(None, &[session()], &[]).unwrap();
    assert_eq!(initial.reason, ArchitectObservationReason::SessionStateChanged);
    assert_eq!(initial.sessions, [session()]);
    assert_eq!(create_architect_observation(Some(&initial), &[session()], &[]), None);

    let mut changed = session();
    changed.goal_json = Some(r#"{"objective":"Deploy safely"}"#.to_owned().into());
    let observation = create_architect_observation(Some(&initial), &[changed.clone()], &[]).unwrap();
    assert_eq!(observation.reason, ArchitectObservationReason::SessionStateChanged);
    assert_eq!(observation.sessions, [changed]);
}

#[test]
fn retains_live_session_across_goal_completion_and_stabilizes() {
    let initial = create_architect_observation(None, &[session()], &[]).unwrap();
    let mut completed = session();
    completed.goal_json = Some(
        r#"{"objective":"Keep tests green","completedAt":"2026-07-10T00:00:00.000Z"}"#
            .to_owned()
            .into(),
    );
    let completion = create_architect_observation(Some(&initial), &[completed.clone()], &[]).unwrap();
    assert_eq!(completion.reason, ArchitectObservationReason::SessionStateChanged);
    assert_eq!(completion.sessions[0].id, "main-session");
    assert_eq!(create_architect_observation(Some(&completion), &[completed], &[]), None);
}

#[test]
fn explicit_requests_take_priority_over_session_changes() {
    let initial = create_architect_observation(None, &[session()], &[]).unwrap();
    let observation = create_architect_observation(Some(&initial), &[session()], &[request(4)]).unwrap();
    assert_eq!(observation.reason, ArchitectObservationReason::ArchitectRequest);
    assert_eq!(observation.requests[0].id, 4);
}

#[test]
fn observer_reads_a_snapshot_on_every_observation() {
    let reads = Arc::new(Mutex::new(vec![
        (Vec::new(), vec![session()]),
        (vec![request(4)], vec![session()]),
    ]));
    let reader = {
        Arc::new(move || {
            let (requests, sessions) = reads.lock().unwrap().remove(0);
            Ok(pi_coding_agent::architect::observer::ArchitectSnapshot { requests, sessions })
        })
    };
    let observer = ArchitectObserver::new(&JsString::from("/unused"), Some(reader)).unwrap();

    let initial = observer.observe().unwrap().unwrap();
    assert_eq!(initial.reason, ArchitectObservationReason::SessionStateChanged);
    assert!(initial.requests.is_empty());
    let next = observer.observe().unwrap().unwrap();
    assert_eq!(next.reason, ArchitectObservationReason::ArchitectRequest);
    assert_eq!(next.requests[0].id, 4);
}

#[test]
fn missing_control_database_returns_empty_without_creating_it() {
    let temp = TempDir::new().unwrap();
    let control_db_path = temp.path().join("missing.sqlite").display().to_string();

    let snapshot = read_architect_snapshot(&JsString::from(&control_db_path)).unwrap();

    assert!(snapshot.requests.is_empty());
    assert!(snapshot.sessions.is_empty());
    assert!(!std::path::Path::new(&control_db_path).exists());
}

#[test]
fn keeps_the_deterministic_newest_live_metadata_row_per_session_id() {
    let temp = TempDir::new().unwrap();
    let control_db_path = temp.path().join("control.sqlite").display().to_string();
    let db = create_sqlite_database(&control_db_path).unwrap();
    seed_architect_tables(&db);
    for (path, id, cwd, name, goal, modified) in [
        (
            "a-old.jsonl",
            "live",
            "/old",
            "old",
            r#"{"objective":"Old"}"#,
            "2026-07-09T20:00:00.000Z",
        ),
        (
            "z-current.jsonl",
            "live",
            "/current",
            "current",
            r#"{"objective":"Current"}"#,
            "2026-07-09T22:00:00.000Z",
        ),
        (
            "a-current-stale.jsonl",
            "live",
            "/stale",
            "stale",
            r#"{"objective":"Stale"}"#,
            "2026-07-09T22:00:00.000Z",
        ),
        (
            "ended.jsonl",
            "ended",
            "/ended",
            "ended",
            r#"{"objective":"Ended"}"#,
            "2026-07-09T22:00:00.000Z",
        ),
    ] {
        db.execute(
            "INSERT INTO session_metadata VALUES (?, ?, ?, ?, ?, 0, ?, ?)",
            rusqlite::params![path, id, cwd, name, goal, modified, modified],
        )
        .unwrap();
    }
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    db.execute("INSERT INTO session_health VALUES ('live', 123, 'ok', 1, 1, ?)", [&now])
        .unwrap();
    db.execute(
        "INSERT INTO session_health VALUES ('ended', NULL, 'dead', 1, 1, NULL)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO runtime_mailbox_listeners VALUES ('live', '', 123, '2026-07-09T19:00:00.000Z', NULL)",
        [],
    )
    .unwrap();
    db.close().unwrap();

    let snapshot = read_architect_snapshot(&JsString::from(&control_db_path)).unwrap();
    assert_eq!(snapshot.sessions.len(), 1);
    assert_eq!(snapshot.sessions[0].id, "live");
    assert_eq!(snapshot.sessions[0].cwd, "/current");
    assert_eq!(
        snapshot.sessions[0].goal_json.clone(),
        Some(JsString::from(r#"{"objective":"Current"}"#))
    );
    assert!(snapshot.requests.is_empty());
}

#[test]
fn keeps_the_most_recently_registered_main_session_per_live_process() {
    let temp = TempDir::new().unwrap();
    let control_db_path = temp.path().join("control.sqlite").display().to_string();
    let db = create_sqlite_database(&control_db_path).unwrap();
    seed_architect_tables(&db);
    for (path, id, cwd, name, goal, is_subagent, modified) in [
        (
            "historical-main.jsonl",
            "historical-main",
            "/old",
            Some("old"),
            Some(r#"{"objective":"Old"}"#),
            0,
            "2026-07-09T23:00:00.000Z",
        ),
        (
            "current-main.jsonl",
            "current-main",
            "/current",
            Some("current"),
            Some(r#"{"objective":"Current"}"#),
            0,
            "2026-07-09T22:00:00.000Z",
        ),
        (
            "current-child.jsonl",
            "current-child",
            "/current",
            Some("child"),
            None,
            1,
            "2026-07-09T23:30:00.000Z",
        ),
        (
            "other-main.jsonl",
            "other-main",
            "/other",
            Some("other"),
            Some(r#"{"objective":"Other"}"#),
            0,
            "2026-07-09T21:00:00.000Z",
        ),
        (
            "architect.jsonl",
            "architect",
            "/home/osso",
            None,
            None,
            0,
            "2026-07-09T23:30:00.000Z",
        ),
    ] {
        db.execute(
            "INSERT INTO session_metadata VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![path, id, cwd, name, goal, is_subagent, modified, modified],
        )
        .unwrap();
    }
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    for (id, pid) in [
        ("historical-main", 123),
        ("current-main", 123),
        ("current-child", 123),
        ("other-main", 456),
        ("architect", 789),
    ] {
        db.execute(
            "INSERT INTO session_health VALUES (?, ?, 'ok', 1, 1, ?)",
            rusqlite::params![id, pid, now],
        )
        .unwrap();
    }
    for (id, pid, updated_at) in [
        ("historical-main", 123, "2026-07-09T20:00:00.000Z"),
        ("current-main", 123, "2026-07-09T21:00:00.000Z"),
        ("current-child", 123, "2026-07-09T23:30:00.000Z"),
        ("other-main", 456, "2026-07-09T19:00:00.000Z"),
        ("architect", 789, "2026-07-09T23:30:00.000Z"),
    ] {
        db.execute(
            "INSERT INTO runtime_mailbox_listeners VALUES (?, '', ?, ?, NULL)",
            rusqlite::params![id, pid, updated_at],
        )
        .unwrap();
    }
    db.close().unwrap();

    let snapshot = read_architect_snapshot(&JsString::from(&control_db_path)).unwrap();
    assert_eq!(
        snapshot
            .sessions
            .iter()
            .map(|session| session.id.clone())
            .collect::<Vec<_>>(),
        ["current-main", "other-main"]
    );
}

#[test]
fn prompt_serializes_the_observation_after_the_bounded_instructions() {
    let observation = ArchitectObservation {
        requests: vec![request(4)],
        reason: ArchitectObservationReason::ArchitectRequest,
        sessions: vec![session()],
    };
    let prompt = build_architect_prompt(&observation);
    let parts: Vec<&str> = prompt.split("\n\n").collect();
    assert_eq!(parts[0], "Architect observation. Assess it now.");
    assert_eq!(
        parts[1],
        "Use this structured observation only for session inventory and liveness; do not call global session inventory tools."
    );
    assert_eq!(
        parts[2],
        "Send explicit-request replies through send_agent_message; send periodic advice only when the system prompt threshold is met."
    );
    let parsed: pi_js_compat::js_json::JsValue = serde_json::from_str(parts[3]).unwrap();
    assert_eq!(parsed["reason"], pi_js_compat::js_json!("architect_request"));
    assert_eq!(parsed["requests"][0]["id"], pi_js_compat::js_json!(4));
    assert_eq!(parsed["sessions"][0]["id"], pi_js_compat::js_json!("main-session"));
    assert_eq!(
        parsed["sessions"][0]["goalJson"],
        pi_js_compat::js_json!(r#"{"objective":"Keep tests green"}"#)
    );
    assert!(ARCHITECT_SYSTEM_PROMPT.contains("threadId \"architect-request:<request id>\""));
    assert!(ARCHITECT_SYSTEM_PROMPT.contains("Never use the global shared channel"));
    assert!(!ARCHITECT_SYSTEM_PROMPT.contains("Never use broadcast"));
}

#[test]
fn project_spec_reads_only_markdown_inside_docs_specs() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("docs/specs")).unwrap();
    std::fs::write(root.join("docs/specs/README.md"), "index").unwrap();
    std::fs::write(root.join("docs/specs/feature.md"), "feature spec").unwrap();
    std::fs::write(root.join("outside.md"), "outside").unwrap();
    std::fs::create_dir_all(root.join("nested")).unwrap();
    let root_text = root.display().to_string();

    assert_eq!(
        futures_block(read_project_spec(&root_text, "feature.md")).unwrap(),
        "feature spec"
    );
    assert_eq!(
        futures_block(read_project_spec(
            &root.join("nested").display().to_string(),
            "README.md"
        ))
        .unwrap(),
        "index"
    );
    assert_eq!(
        futures_block(read_project_spec(&root_text, "../outside.md"))
            .unwrap_err()
            .message,
        "Architect project spec path must reference a relative Markdown file inside docs/specs"
    );
    assert_eq!(
        futures_block(read_project_spec(&root_text, "/etc/passwd"))
            .unwrap_err()
            .message,
        "Architect project spec path must reference a relative Markdown file inside docs/specs"
    );
    std::fs::write(root.join("docs/specs/..notes.md"), "notes").unwrap();
    assert_eq!(
        futures_block(read_project_spec(&root_text, "..notes.md"))
            .unwrap_err()
            .message,
        "Architect project spec path must reference a relative Markdown file inside docs/specs"
    );
    assert_eq!(
        futures_block(read_project_spec(&root_text, "README.txt"))
            .unwrap_err()
            .message,
        "Architect project spec path must reference a relative Markdown file inside docs/specs"
    );

    std::fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::fs::write(root.join("elsewhere/escape.md"), "escape").unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("docs/specs/linked")).unwrap();
    assert_eq!(
        futures_block(read_project_spec(&root_text, "linked/escape.md"))
            .unwrap_err()
            .message,
        "Architect project spec path must remain inside docs/specs"
    );
}

#[test]
fn project_spec_replaces_invalid_utf8_in_index_and_content() {
    let temp = TempDir::new().unwrap();
    let specs = temp.path().join("docs/specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("README.md"), b"index\xff survives").unwrap();
    std::fs::write(specs.join("feature.md"), b"before\xe2\x82after\xff end").unwrap();
    assert_eq!(
        futures_block(read_project_spec(&temp.path().display().to_string(), "feature.md")).unwrap(),
        "before\u{fffd}after\u{fffd} end"
    );
    assert_eq!(
        futures_block(read_project_spec(&temp.path().display().to_string(), "README.md")).unwrap(),
        "index\u{fffd} survives"
    );
}

#[test]
fn project_spec_replaces_invalid_utf8_in_content_with_valid_index() {
    let temp = TempDir::new().unwrap();
    let specs = temp.path().join("docs/specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("README.md"), "index").unwrap();
    std::fs::write(specs.join("feature.md"), b"before\xe2\x82after\xff end").unwrap();
    assert_eq!(
        futures_block(read_project_spec(&temp.path().display().to_string(), "feature.md")).unwrap(),
        "before\u{fffd}after\u{fffd} end"
    );
}

#[test]
fn project_spec_reads_through_a_symlinked_project_cwd() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("repos/project");
    std::fs::create_dir_all(project.join("docs/specs")).unwrap();
    std::fs::write(project.join("docs/specs/README.md"), "index").unwrap();
    std::fs::create_dir_all(temp.path().join("work")).unwrap();
    let linked = temp.path().join("work/project");
    std::os::unix::fs::symlink(&project, &linked).unwrap();
    assert_eq!(
        futures_block(read_project_spec(&linked.display().to_string(), "README.md")).unwrap(),
        "index"
    );
}

#[test]
fn project_spec_reports_a_missing_spec_like_node_realpath() {
    let temp = TempDir::new().unwrap();
    let specs = temp.path().join("docs/specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("README.md"), "index").unwrap();
    let error = futures_block(read_project_spec(&temp.path().display().to_string(), "obsolete.md")).unwrap_err();
    let canonical = std::fs::canonicalize(&specs).unwrap().join("obsolete.md");
    assert_eq!(
        error.message,
        format!("ENOENT: no such file or directory, realpath '{}'", canonical.display()).as_str()
    );
}

#[test]
fn project_spec_reports_a_missing_spec_index() {
    let temp = TempDir::new().unwrap();
    let error = futures_block(read_project_spec(&temp.path().display().to_string(), "README.md")).unwrap_err();
    assert!(
        error
            .message
            .starts_with("No docs/specs/README.md found above Architect project cwd: ")
    );
}
