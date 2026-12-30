use super::*;

#[test]
fn lifecycle_trace_filters_child_end_turns_before_agent_creation() {
    let dir = tempfile::tempdir().unwrap();
    let control_db_file = dir.path().join("control.sqlite");
    let parent_session_file = dir.path().join("parent.jsonl");
    let child_session_file = dir.path().join("child.jsonl");
    let control_db_path = pi_js_compat::node_fs::decode_node_path(control_db_file.as_os_str());
    let parent_session_path = pi_js_compat::node_fs::decode_node_path(parent_session_file.as_os_str());
    let child_session_path = pi_js_compat::node_fs::decode_node_path(child_session_file.as_os_str());

    write_trace_entries(
        &parent_session_file,
        &[json!({
            "cwd": "/repo",
            "id": "parent-session",
            "timestamp": "2026-08-15T22:00:00.000Z",
            "type": "session",
            "version": 3,
        })],
    );
    write_trace_entries(
        &child_session_file,
        &[
            json!({
                "cwd": "/repo",
                "id": "child-session",
                "timestamp": "2026-08-15T22:00:00.000Z",
                "type": "session",
                "version": 3,
            }),
            json!({
                "id": "earlier-end-turn",
                "message": {
                    "details": {"reason": "Earlier work was finished"},
                    "isError": false,
                    "role": "toolResult",
                    "toolCallId": "earlier-call",
                    "toolName": "end_turn",
                },
                "parentId": null,
                "timestamp": "2026-08-15T23:00:00.000Z",
                "type": "message",
            }),
            json!({
                "id": "at-creation-end-turn",
                "message": {
                    "details": {"reason": "At creation"},
                    "isError": false,
                    "role": "toolResult",
                    "toolCallId": "at-creation-call",
                    "toolName": "end_turn",
                },
                "parentId": null,
                "timestamp": "2026-08-15T23:59:58.000Z",
                "type": "message",
            }),
            json!({
                "id": "current-end-turn",
                "message": {
                    "details": {"reason": "Current task"},
                    "isError": false,
                    "role": "toolResult",
                    "toolCallId": "current-call",
                    "toolName": "end_turn",
                },
                "parentId": null,
                "timestamp": "2026-08-16T00:00:01.000Z",
                "type": "message",
            }),
        ],
    );
    pi_coding_agent::core::session_control_db::with_control_db(&control_db_path, |_| Ok(())).unwrap();

    let mut agent = empty_agent("agent-1");
    agent.lifecycle = AgentLifecycle::Running;
    agent.revision = 1;
    agent.created_at = "2026-08-15T23:59:58.000Z".into();
    agent.updated_at = "2026-08-16T00:00:01.000Z".into();
    agent.cwd = "/repo".into();
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: Some(child_session_path),
        host: None,
    });
    let agents = [agent.clone()];

    let trace = pi_coding_agent::core::agent_lifecycle_trace::read_agent_lifecycle_trace(
        &agent,
        &agents,
        &control_db_path,
        &parent_session_path,
    )
    .unwrap();
    let events = pi_js_compat::js_json::to_value(&trace.events).unwrap();
    let child_end_turns: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == json!("child_end_turn"))
        .collect();

    assert_eq!(child_end_turns.len(), 2);
    assert_eq!(child_end_turns[0]["reason"], json!("At creation"));
    assert_eq!(child_end_turns[1]["reason"], json!("Current task"));
}

#[test]
fn lifecycle_trace_reads_cyclic_orphan_and_duplicate_transcript_entries_and_skips_truncated_line() {
    use pi_coding_agent::core::agent_lifecycle_trace::read_agent_lifecycle_trace;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite");
    let parent = dir.path().join("parent.jsonl");
    let child = dir.path().join("child.jsonl");
    let db_path = pi_js_compat::node_fs::decode_node_path(db.as_os_str());
    let parent_path = pi_js_compat::node_fs::decode_node_path(parent.as_os_str());
    let child_path = pi_js_compat::node_fs::decode_node_path(child.as_os_str());
    pi_coding_agent::core::session_control_db::with_control_db(&db_path, |_| Ok(())).unwrap();
    let time = "2026-06-21T00:00:00.000Z";
    let custom = |id, parent_id, kind, lifecycle| {
        json!({
            "type":"custom","id":id,"parentId":parent_id,"timestamp":time,
            "customType":kind,"data":{"agentId":"root","lifecycle":lifecycle}
        })
    };
    write_trace_entries(
        &parent,
        &[
            json!({"type":"session","id":"parent-session","version":3,"timestamp":time,"cwd":"/repo"}),
            custom("start", "complete", "agent_start", "running"),
            custom("complete", "start", "agent_complete", "completed"),
            custom("start", "missing", "agent_start", "waiting_for_input"),
        ],
    );
    let mut parent_contents = std::fs::read_to_string(&parent).unwrap();
    parent_contents.push_str(r#"{"type":"custom","customType":"agent_start"#);
    std::fs::write(&parent, &parent_contents).unwrap();
    write_trace_entries(
        &child,
        &[
            json!({"type":"session","id":"child-session","version":3,"timestamp":time,"cwd":"/repo"}),
            json!({"type":"message","id":"end","parentId":"absent","timestamp":time,
            "message":{"role":"toolResult","toolCallId":"end-call","toolName":"end_turn",
            "isError":false,"details":{"reason":"Orphaned result"}}}),
        ],
    );
    let mut child_contents = std::fs::read_to_string(&child).unwrap();
    child_contents.push_str(r#"{"type":"message","id":"cut-off"#);
    std::fs::write(&child, &child_contents).unwrap();

    let mut root = parse(agent("root", None, "Root", "explore", "running", 1));
    root.transcript = Some(AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: Some(child_path),
        host: None,
    });
    let trace = read_agent_lifecycle_trace(&root, &[], &db_path, &parent_path).unwrap();
    assert!(trace.ownership.is_none());
    assert_eq!(
        json!(trace.events),
        json!([
            {"kind":"agent_snapshot","lifecycle":"running","revision":1,"source":"control_db","timestamp":time,"timestampSource":"agent.updatedAt"},
            {"kind":"parent_agent_start","entryId":"~pi-legacy-1:start","lifecycle":"running","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp"},
            {"kind":"parent_agent_start","entryId":"start","lifecycle":"waiting_for_input","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp"},
            {"kind":"child_end_turn","entryId":"end","reason":"Orphaned result","source":"child_transcript","timestamp":time,"timestampSource":"entry.timestamp","toolCallId":"end-call"},
            {"kind":"parent_agent_complete","entryId":"complete","lifecycle":"completed","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp"}
        ])
    );
    assert_eq!(std::fs::read_to_string(parent).unwrap(), parent_contents);
    assert_eq!(std::fs::read_to_string(child).unwrap(), child_contents);
}

#[test]
fn lifecycle_trace_bounds_cyclic_and_duplicate_descendant_snapshots() {
    use pi_coding_agent::core::agent_lifecycle_trace::read_agent_lifecycle_trace;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite");
    let parent = dir.path().join("parent.jsonl");
    let db_path = pi_js_compat::node_fs::decode_node_path(db.as_os_str());
    let parent_path = pi_js_compat::node_fs::decode_node_path(parent.as_os_str());
    pi_coding_agent::core::session_control_db::with_control_db(&db_path, |_| Ok(())).unwrap();
    let time = "2026-06-21T00:00:00.000Z";
    write_trace_entries(
        &parent,
        &[json!({"type":"session","id":"parent-session","version":3,"timestamp":time,"cwd":"/repo"})],
    );
    let root = parse(agent("root", Some("child"), "Root", "explore", "running", 1));
    let agents = [
        root.clone(),
        parse(agent("child", Some("root"), "Child", "implement", "running", 2)),
        parse(agent("child", Some("root"), "Duplicate", "implement", "failed", 3)),
        parse(agent("orphan", Some("absent"), "Orphan", "implement", "running", 1)),
    ];
    let trace = read_agent_lifecycle_trace(&root, &agents, &db_path, &parent_path).unwrap();
    assert_eq!(
        json!(trace.events),
        json!([
            {"kind":"agent_snapshot","lifecycle":"running","revision":1,"source":"control_db","timestamp":time,"timestampSource":"agent.updatedAt"},
            {"kind":"descendant_admitted","agentId":"child","parentId":"root","agentType":"implement","detached":false,"source":"control_db","timestamp":time,"timestampSource":"descendant.createdAt"},
            {"kind":"descendant_snapshot","agentId":"child","parentId":"root","lifecycle":"running","revision":2,"source":"control_db","timestamp":time,"timestampSource":"descendant.updatedAt"}
        ])
    );
}

#[test]
fn lifecycle_trace_maps_malformed_and_array_process_identity_to_unbound() {
    let dir = tempfile::tempdir().unwrap();
    let control_db_file = dir.path().join("control.sqlite");
    let parent_session_file = dir.path().join("parent.jsonl");
    let control_db_path = pi_js_compat::node_fs::decode_node_path(control_db_file.as_os_str());
    let parent_session_path = pi_js_compat::node_fs::decode_node_path(parent_session_file.as_os_str());
    write_trace_entries(
        &parent_session_file,
        &[json!({
            "cwd": "/repo",
            "id": "parent-session",
            "timestamp": "2026-11-12T00:00:00.000Z",
            "type": "session",
            "version": 3,
        })],
    );
    let identities = [("malformed", "{corrupt-json"), ("array", "[]")];
    pi_coding_agent::core::session_control_db::with_control_db(&control_db_path, |db| {
        for &(agent_id, process_identity) in &identities {
            db.execute(
                "INSERT INTO multi_agent_runtime_owners (
                    session_path, agent_id, process_identity, owner_session_id, owner_agent_id
                ) VALUES (?, ?, ?, ?, ?)",
                rusqlite::params![
                    &parent_session_path,
                    agent_id,
                    process_identity,
                    "owner-session",
                    Option::<String>::None,
                ],
            )?;
        }
        Ok(())
    })
    .unwrap();

    for &(agent_id, _) in &identities {
        let mut agent = empty_agent(agent_id);
        agent.lifecycle = AgentLifecycle::Running;
        let trace = pi_coding_agent::core::agent_lifecycle_trace::read_agent_lifecycle_trace(
            &agent,
            &[agent.clone()],
            &control_db_path,
            &parent_session_path,
        )
        .unwrap();
        assert!(trace.ownership.is_some());
        assert!(
            pi_coding_agent::core::agent_lifecycle_trace::format_agent_lifecycle_trace(&trace)
                .contains("process=unbound")
        );
    }
}

#[test]
fn lifecycle_trace_formats_every_event_kind() {
    use pi_coding_agent::core::agent_lifecycle_trace::{AgentLifecycleTrace, format_agent_lifecycle_trace};
    let event = |fields: serde_json::Value| {
        let mut event = serde_json::json!({"timestamp": "2026-11-12T00:00:00.000Z", "timestampSource": "entry"});
        event
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        pi_js_compat::js_json::to_value(&event).unwrap()
    };
    let trace = AgentLifecycleTrace {
        events: vec![
            event(serde_json::json!({"kind": "agent_snapshot", "lifecycle": "running", "revision": 2})),
            event(
                serde_json::json!({"kind": "descendant_admitted", "agentId": "c1", "parentId": "p", "agentType": "explore", "detached": false}),
            ),
            event(
                serde_json::json!({"kind": "descendant_snapshot", "agentId": "c1", "parentId": "p", "lifecycle": "completed", "revision": 3}),
            ),
            event(serde_json::json!({"kind": "parent_agent_start", "entryId": "e1"})),
            event(serde_json::json!({"kind": "parent_agent_complete", "lifecycle": "completed", "entryId": "e2"})),
            event(serde_json::json!({"kind": "child_end_turn", "reason": "Done \"now\"", "entryId": "e3"})),
            event(
                serde_json::json!({"kind": "terminal_outbox", "agentId": "c1", "eventKind": "completion", "terminalRevision": 4, "status": "delivered"}),
            ),
        ],
        ownership: None,
    };
    let stamp = "2026-11-12T00:00:00.000Z [entry]";
    assert_eq!(
        format_agent_lifecycle_trace(&trace).to_utf8().unwrap(),
        [
            "Lifecycle trace:".to_owned(),
            "runtime_ownership absent".to_owned(),
            format!("{stamp} agent_snapshot lifecycle=running revision=2"),
            format!("{stamp} descendant_admitted agent=c1 parent=p type=explore detached=false"),
            format!("{stamp} descendant_snapshot agent=c1 parent=p lifecycle=completed revision=3"),
            format!("{stamp} parent_agent_start lifecycle=unknown entry=e1"),
            format!("{stamp} parent_agent_complete lifecycle=completed entry=e2"),
            format!("{stamp} child_end_turn reason=\"Done \\\"now\\\"\" entry=e3"),
            format!("{stamp} terminal_outbox agent=c1 event=completion revision=4 status=delivered"),
        ]
        .join("\n")
    );
}

#[test]
fn mailbox_message_round_trips_through_serde() {
    let message: AgentMailboxMessage = pi_js_compat::js_json::from_value(&json!({
        "id": "m1",
        "fromAgentId": "a",
        "toAgentId": "b",
        "kind": "message",
        "status": "pending",
        "createdAt": "2026-06-21T00:00:00.000Z",
        "updatedAt": "2026-06-21T00:00:00.000Z",
        "body": "hi"
    }))
    .expect("message");
    let value = pi_js_compat::js_json::to_value(&message).expect("serialize");
    let map: &Map = value.as_object().expect("object");
    assert!(!map.contains_key("threadId"));
}

#[tokio::test]
async fn historical_lifecycle_trace_combines_persisted_records_in_timestamp_order() {
    use pi_coding_agent::core::agent_lifecycle_trace::{format_agent_lifecycle_trace, read_agent_lifecycle_trace};
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("parent.jsonl");
    let child = root.path().join("child.jsonl");
    let db = JsString::from(root.path().join("control.sqlite").to_str().unwrap());
    let parent_path = JsString::from(parent.to_str().unwrap());
    let child_path = JsString::from(child.to_str().unwrap());
    let time = "2026-06-21T00:00:00.000Z";
    write_trace_entries(
        &parent,
        &[
            json!({"type":"session","version":3,"id":"parent-session","timestamp":time,"cwd":"/repo"}),
            json!({"type":"custom","id":"start","parentId":null,"timestamp":time,"customType":"agent_start","data":{"agentId":"a","childSessionId":"child-session","lifecycle":"running","transcriptPath":child_path}}),
            json!({"type":"custom","id":"complete","parentId":"start","timestamp":time,"customType":"agent_complete","data":{"agentId":"a","lifecycle":"completed"}}),
        ],
    );
    write_trace_child(&child, "child-session", time);
    let mut a = parse(agent("a", None, "A", "implement", "running", 7));
    a.transcript = Some(AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: Some(child_path.clone()),
        host: None,
    });
    let mut b = parse(agent("b", Some("a"), "B", "implement", "completed", 7));
    b.detached = Some(true);
    let c = parse(agent("c", Some("b"), "C", "explore", "running", 2));
    let unrelated = parse(agent("unrelated", None, "X", "implement", "running", 1));
    let agents = [a.clone(), b, c, unrelated];
    seed_persisted_trace_agents(&db, &parent_path, &agents);
    pi_coding_agent::core::session_control_db::with_control_db(&db, |conn| {
        conn.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity,owner_session_id,owner_agent_id) VALUES (?,'a',?,'owner-session',NULL)",rusqlite::params![parent_path,r#"{"pid":1e400,"startTimeTicks":1}"#])?;
        conn.execute("INSERT INTO multi_agent_terminal_outbox(session_path,agent_id,terminal_revision,event_kind,status,attempt_count,last_error,updated_at) VALUES (?,'b',7,'completed','pending',2,'delivery failed',?)",rusqlite::params![parent_path,time])?;
        Ok(())
    }).unwrap();
    let trace = read_agent_lifecycle_trace(&a, &agents, &db, &parent_path).unwrap();
    assert_eq!(
        trace.events,
        vec![
            json!({"kind":"agent_snapshot","lifecycle":"running","revision":7,"source":"control_db","timestamp":time,"timestampSource":"agent.updatedAt"}),
            json!({"kind":"parent_agent_start","entryId":"start","childSessionId":"child-session","lifecycle":"running","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp","transcriptPath":child_path}),
            json!({"kind":"descendant_admitted","agentId":"b","parentId":"a","agentType":"implement","detached":true,"source":"control_db","timestamp":time,"timestampSource":"descendant.createdAt"}),
            json!({"kind":"descendant_admitted","agentId":"c","parentId":"b","agentType":"explore","detached":false,"source":"control_db","timestamp":time,"timestampSource":"descendant.createdAt"}),
            json!({"kind":"descendant_snapshot","agentId":"b","parentId":"a","lifecycle":"completed","revision":7,"source":"control_db","timestamp":time,"timestampSource":"descendant.updatedAt"}),
            json!({"kind":"descendant_snapshot","agentId":"c","parentId":"b","lifecycle":"running","revision":2,"source":"control_db","timestamp":time,"timestampSource":"descendant.updatedAt"}),
            json!({"kind":"child_end_turn","entryId":"end","toolCallId":"end-call","reason":"completed slice","source":"child_transcript","timestamp":time,"timestampSource":"entry.timestamp"}),
            json!({"kind":"terminal_outbox","agentId":"b","eventKind":"completed","status":"pending","terminalRevision":7,"attemptCount":2,"lastError":"delivery failed","source":"control_db","timestamp":time,"timestampSource":"outbox.updated_at"}),
            json!({"kind":"parent_agent_complete","entryId":"complete","lifecycle":"completed","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp"}),
        ]
    );
    let serialized = pi_js_compat::js_json::to_value(&trace).unwrap();
    assert_eq!(
        serialized["ownership"],
        json!({"agentId":"a","owner":{"agentId":null,"sessionId":"owner-session"},"sessionPath":parent_path,"processIdentity":{"pid":null,"startTimeTicks":1}})
    );
    assert!(
        format_agent_lifecycle_trace(&trace)
            .contains("runtime_ownership owner=owner-session:main process=Infinity:1:legacy")
    );
    assert_persisted_trace_viewer(&db, &trace).await;
    let original = trace.events;
    for header in [Some("other-session"), None] {
        if let Some(id) = header {
            write_trace_child(&child, id, time);
        } else {
            std::fs::remove_file(&child).unwrap();
        }
        let trace = read_agent_lifecycle_trace(&a, &agents, &db, &parent_path).unwrap();
        let expected: Vec<_> = original
            .iter()
            .filter(|event| event["kind"] != json!("child_end_turn"))
            .cloned()
            .collect();
        assert_eq!(trace.events, expected);
    }
    let conn = rusqlite::Connection::open(db.to_utf8().unwrap()).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM multi_agent_terminal_outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    assert_ownership_number_variants(&conn, &a, &agents, &db, &parent_path);
    conn.execute("DELETE FROM multi_agent_runtime_owners WHERE agent_id='a'", [])
        .unwrap();
    let trace = read_agent_lifecycle_trace(&a, &agents, &db, &parent_path).unwrap();
    assert!(trace.ownership.is_none());
}
