//! Behavioral tests for the deterministic agents-core modules.

use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_coding_agent::bundled_extensions::agents_core::runtime_utils::create_failed_mailbox_message;
use pi_coding_agent::bundled_extensions::agents_core::session_factories::{
    MAX_GOAL_OBJECTIVE_CHARS, background_prompt_validation_message, spawn_prompt_validation_message,
    validate_goal_objective,
};
use pi_coding_agent::bundled_extensions::agents_core::shared::{
    CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, empty_agent, is_in_flight_lifecycle,
};
use pi_coding_agent::bundled_extensions::agents_core::tool_results::{
    empty_tool_result, error_tool_result, tool_result,
};
use pi_coding_agent::bundled_extensions::agents_core::viewer::{AgentViewerParams, agent_viewer, list_agents};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentMailboxMessage, AgentSnapshot, AgentTranscriptMetadata, MailboxMessageKindValue,
    MultiAgentStore, MultiAgentStoreOptions,
};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsObject as Map;
use pi_js_compat::js_json::JsValue as Value;

fn new_store() -> MultiAgentStore {
    MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-21T00:00:00.000Z".into()))),
    })
}

fn agent(id: &str, parent: Option<&str>, display: &str, kind: &str, lifecycle: &str, revision: i64) -> Value {
    json!({
        "id": id,
        "parentId": parent,
        "displayName": display,
        "agentType": kind,
        "lifecycle": lifecycle,
        "revision": revision,
        "createdAt": "2026-06-21T00:00:00.000Z",
        "updatedAt": "2026-06-21T00:00:00.000Z",
        "cwd": "/repo",
        "permission": { "policy": "on-request", "narrowed": true },
    })
}

fn parse(value: Value) -> AgentSnapshot {
    pi_js_compat::js_json::from_value(&value).expect("agent snapshot")
}

fn seed(store: &MultiAgentStore, values: &[Value]) {
    for value in values {
        store
            .publish_lifecycle_coordinator_snapshot(&parse(value.clone()))
            .unwrap();
    }
}

fn details(result: &AgentToolResult) -> Value {
    result.details.clone().expect("details")
}

fn text(result: &AgentToolResult) -> JsString {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.clone(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text content"),
    }
}

fn write_trace_entries(path: &std::path::Path, entries: &[Value]) {
    let json_lines = entries
        .iter()
        .map(pi_js_compat::js_json::stringify_lossless)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(path, format!("{json_lines}\n")).unwrap();
}

#[test]
fn empty_agent_matches_the_source_literal() {
    let agent = empty_agent("agent-1");
    assert_eq!(agent.id, "agent-1");
    assert_eq!(agent.display_name, "agent-1");
    assert_eq!(agent.agent_type, "unknown");
    assert_eq!(agent.cwd, "");
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(agent.created_at, "1970-01-01T00:00:00.000Z");
    assert_eq!(agent.updated_at, "1970-01-01T00:00:00.000Z");
    assert_eq!(agent.parent_id, None);
    assert_eq!(agent.revision, 0);
    assert_eq!(agent.permission.policy, "on-request");
    assert!(agent.permission.narrowed);
}

#[test]
fn lifecycle_classification_matches_the_source() {
    assert!(is_in_flight_lifecycle(AgentLifecycle::Running));
    assert!(is_in_flight_lifecycle(AgentLifecycle::Cancelling));
    assert!(is_in_flight_lifecycle(AgentLifecycle::SteeringPending));
    assert!(!is_in_flight_lifecycle(AgentLifecycle::WaitingForInput));
    assert!(!is_in_flight_lifecycle(AgentLifecycle::Completed));
    assert!(!is_in_flight_lifecycle(AgentLifecycle::Failed));
    assert!(!is_in_flight_lifecycle(AgentLifecycle::Aborted));
    assert_eq!(
        CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE,
        "Agent orchestration is unavailable from child agent runtimes."
    );
}

#[test]
fn goal_objective_validation_matches_js_trim_and_utf16_length() {
    let empty = validate_goal_objective("   \n\t ");
    assert!(!empty.ok);
    assert_eq!(empty.reason_str(), Some("empty"));
    assert_eq!(empty.length, Some(0));
    assert_eq!(
        spawn_prompt_validation_message(&empty),
        "spawn_agent requires a non-empty prompt"
    );
    assert_eq!(background_prompt_validation_message(&empty), "Usage: /bg <prompt>");

    let trimmed = validate_goal_objective("  do the thing \n");
    assert!(trimmed.ok);
    assert_eq!(trimmed.objective.clone(), Some(JsString::from("do the thing")));

    let exact = "a".repeat(MAX_GOAL_OBJECTIVE_CHARS);
    assert!(validate_goal_objective(&exact).ok);

    let oversized = "a".repeat(MAX_GOAL_OBJECTIVE_CHARS + 1);
    let too_long = validate_goal_objective(&oversized);
    assert!(!too_long.ok);
    assert_eq!(too_long.reason_str(), Some("too_long"));
    assert_eq!(
        spawn_prompt_validation_message(&too_long),
        "spawn_agent prompt too long (10001 > 10000 chars)"
    );
    assert_eq!(
        background_prompt_validation_message(&too_long),
        "Objective too long (10001 > 10000 chars)"
    );

    // JS `String.length` counts UTF-16 code units.
    let emoji = "😀".repeat(MAX_GOAL_OBJECTIVE_CHARS / 2 + 1);
    let emoji_validation = validate_goal_objective(&emoji);
    assert_eq!(
        emoji_validation.length,
        Some(MAX_GOAL_OBJECTIVE_CHARS + 2),
        "emoji length uses UTF-16 units"
    );
}

#[test]
fn failed_mailbox_message_uses_epoch_timestamps_and_empty_id() {
    let message = create_failed_mailbox_message(
        &JsString::from("body"),
        "child",
        MailboxMessageKindValue::Steer,
        "target",
    );
    assert_eq!(message.id, "");
    assert_eq!(message.body.clone(), Some(JsString::from("body")));
    assert_eq!(message.from_agent_id, "child");
    assert_eq!(message.to_agent_id, "target");
    assert_eq!(message.kind, MailboxMessageKindValue::Steer);
    assert_eq!(
        message.status,
        pi_coding_agent::core::multi_agent_store::MailboxMessageStatusValue::Failed
    );
    assert_eq!(message.created_at, "1970-01-01T00:00:00.000Z");
    assert_eq!(message.updated_at, Some(JsString::from("1970-01-01T00:00:00.000Z")));
}

#[test]
fn tool_results_match_source_shapes() {
    let success = tool_result("ok", json!({"value": 1}));
    assert_eq!(text(&success), "ok");
    assert_eq!(details(&success), json!({"value": 1}));
    assert_eq!(success.is_error, None);

    let failure = error_tool_result("bad", json!({"value": 2}));
    assert_eq!(text(&failure), "bad");
    // Frozen runtime.ts:402-412 errorResult omits isError.
    assert_eq!(failure.is_error, None);

    let empty = empty_tool_result();
    assert!(empty.content.is_empty());
    assert_eq!(details(&empty), json!({}));
}

#[test]
fn list_agents_formats_active_identities_in_store_order() {
    let store = new_store();
    seed(
        &store,
        &[
            agent("a", None, "Alpha", "explore", "running", 1),
            agent("b", Some("a"), "Beta", "implement", "waiting_for_input", 1),
            agent("c", None, "Done", "implement", "completed", 2),
        ],
    );

    let result = list_agents(&store, &Default::default()).expect("list agents");
    assert_eq!(
        text(&result),
        "Found 2 agents.\n\
         id=a name=\"Alpha\" type=explore status=active lifecycle=running\n\
         id=b name=\"Beta\" type=implement status=active lifecycle=waiting_for_input"
    );
    assert_eq!(details(&result)["activeCount"], json!(2));
    assert_eq!(details(&result)["agents"].as_array().expect("agents").len(), 2);

    let single = new_store();
    seed(&single, &[agent("only", None, "Solo", "explore", "running", 1)]);
    assert!(text(&list_agents(&single, &Default::default()).expect("list")).starts_with("Found 1 agent."));
}

#[test]
fn list_agents_filters_descendants_and_excludes_terminal_rows() {
    let store = new_store();
    seed(
        &store,
        &[
            agent("root", None, "Root", "explore", "running", 1),
            agent("child", Some("root"), "Child", "implement", "running", 1),
            agent("done", Some("root"), "Done", "implement", "failed", 2),
        ],
    );
    let params = pi_coding_agent::bundled_extensions::agents_core::viewer::ListAgentsParams {
        parent_id: Some("root".to_owned().into()),
    };
    let result = list_agents(&store, &params).expect("list");
    assert_eq!(
        text(&result),
        "Found 1 agent.\nid=child name=\"Child\" type=implement status=active lifecycle=running"
    );
}

#[test]
fn agent_viewer_reports_missing_and_mismatched_sessions() {
    let store = new_store();
    seed(&store, &[agent("a", None, "Alpha", "explore", "running", 1)]);

    let missing = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "nope".to_owned().into(),
            session_id: None,
            store_session_id: None,
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(text(&missing), "Agent not found: nope.");
    assert_eq!(details(&missing), json!({"agentId": "nope", "error": "not_found"}));

    let mismatch = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".to_owned().into(),
            session_id: Some("other".to_owned().into()),
            store_session_id: None,
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(text(&mismatch), "Agent a is not attached to session other.");
    assert_eq!(
        details(&mismatch),
        json!({"agentId": "a", "error": "session_mismatch", "sessionId": "other"})
    );
}

#[test]
fn agent_viewer_exposes_status_transcript_children_and_commands() {
    let store = new_store();
    let mut parent = agent("a", None, "Alpha", "explore", "running", 3);
    parent["transcript"] = json!({"path": "/tmp/a.jsonl", "sessionId": "session-a"});
    seed(
        &store,
        &[parent, agent("b", Some("a"), "Beta", "implement", "running", 1)],
    );

    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".to_owned().into(),
            session_id: Some("session-a".to_owned().into()),
            store_session_id: None,
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(
        text(&result),
        "Viewing agent a: name=\"Alpha\" type=explore status=active lifecycle=running"
    );
    let details = details(&result);
    assert_eq!(details["children"], json!(["b"]));
    assert_eq!(
        details["commands"],
        json!([
            {"agentId": "a", "command": "stop", "tool": "close_agent"},
            {"agentId": "a", "command": "steer", "tool": "steer_agent"}
        ])
    );
    assert_eq!(details["parentId"], Value::Null);
    assert_eq!(
        details["status"],
        json!({"agentId": "a", "lifecycle": "running", "revision": 3, "terminal": false})
    );
    assert_eq!(
        details["transcript"],
        json!({"agentId": "a", "path": "/tmp/a.jsonl", "sessionId": "session-a"})
    );
}

#[test]
fn agent_viewer_renders_terminal_summary_and_error() {
    let store = new_store();
    let mut completed = agent("a", None, "Alpha", "reviewer", "completed", 4);
    completed["result"] = json!({"summary": "all good"});
    seed(&store, &[completed]);

    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".to_owned().into(),
            session_id: None,
            store_session_id: None,
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(
        text(&result),
        "Viewing agent a: name=\"Alpha\" type=reviewer status=terminal lifecycle=completed\nSummary: all good"
    );
    assert_eq!(details(&result)["status"]["terminal"], json!(true));

    let store = new_store();
    let mut failed = agent("b", None, "Beta", "reviewer", "failed", 5);
    failed["error"] = json!({"code": "E_BOOM", "message": "boom"});
    seed(&store, &[failed]);
    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "b".to_owned().into(),
            session_id: None,
            store_session_id: None,
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(
        text(&result),
        "Viewing agent b: name=\"Beta\" type=reviewer status=terminal lifecycle=failed\nError: boom (E_BOOM)"
    );
}

#[test]
fn persisted_agent_viewer_requires_a_control_db_and_known_session() {
    let store = new_store();
    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".to_owned().into(),
            session_id: None,
            store_session_id: Some("store-session".to_owned().into()),
            trace: None,
        },
        None,
    )
    .expect("viewer");
    assert_eq!(text(&result), "Cannot view a persisted agent without a control DB.");
    assert_eq!(
        details(&result),
        json!({
            "agentId": "a",
            "error": "missing_control_db",
            "storeSessionId": "store-session"
        })
    );
}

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
            {"kind":"parent_agent_start","entryId":"start","lifecycle":"running","source":"parent_transcript","timestamp":time,"timestampSource":"entry.timestamp"},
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

fn write_trace_child(child: &std::path::Path, id: &str, time: &str) {
    write_trace_entries(
        child,
        &[
            json!({"type":"session","version":3,"id":id,"timestamp":time,"cwd":"/repo"}),
            json!({"type":"message","id":"end","parentId":null,"timestamp":time,"message":{"role":"toolResult","toolCallId":"end-call","toolName":"end_turn","content":[],"details":{"reason":"completed slice"},"isError":false,"timestamp":0}}),
            json!({"type":"message","id":"failed","parentId":"end","timestamp":time,"message":{"role":"toolResult","toolCallId":"failed-call","toolName":"end_turn","content":[],"isError":true,"timestamp":0}}),
        ],
    );
}

#[test]
fn historical_trace_requires_store_session_id() {
    let store = new_store();
    let result = agent_viewer(
        &store,
        &AgentViewerParams {
            agent_id: "a".into(),
            session_id: None,
            store_session_id: None,
            trace: Some(true),
        },
        None,
    )
    .unwrap();
    assert_eq!(text(&result), "Historical lifecycle trace requires storeSessionId.");
    assert_eq!(
        details(&result),
        json!({"agentId":"a","error":"trace_requires_store_session"})
    );
}

fn assert_ownership_number_variants(
    conn: &rusqlite::Connection,
    agent: &AgentSnapshot,
    agents: &[AgentSnapshot],
    db: &JsString,
    parent: &JsString,
) {
    use pi_coding_agent::core::agent_lifecycle_trace::{format_agent_lifecycle_trace, read_agent_lifecycle_trace};
    for (process, numeric, text) in [
        (
            r#"{"pid":100.0,"startTimeTicks":1e21}"#,
            json!({"pid":100,"startTimeTicks":1e21}),
            "100:1e+21:legacy",
        ),
        (
            r#"{"pid":-0,"startTimeTicks":4.5}"#,
            json!({"pid":0,"startTimeTicks":4.5}),
            "0:4.5:legacy",
        ),
        (
            r#"{"pid":1,"startTimeTicks":-1e400}"#,
            json!({"pid":1,"startTimeTicks":null}),
            "1:-Infinity:legacy",
        ),
    ] {
        conn.execute(
            "UPDATE multi_agent_runtime_owners SET process_identity=? WHERE agent_id='a'",
            [process],
        )
        .unwrap();
        let trace = read_agent_lifecycle_trace(agent, agents, db, parent).unwrap();
        let serialized = pi_js_compat::js_json::to_value(&trace).unwrap();
        assert_eq!(serialized["ownership"]["processIdentity"], numeric);
        assert!(
            format_agent_lifecycle_trace(&trace)
                .contains(format!("runtime_ownership owner=owner-session:main process={text}"))
        );
    }
}

async fn assert_persisted_trace_viewer(
    db: &JsString,
    trace: &pi_coding_agent::core::agent_lifecycle_trace::AgentLifecycleTrace,
) {
    use crate::shared_tool_context as tool_context;
    let context =
        tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "viewer-session"))
            .control_db_path(db.clone())
            .build()
            .await
            .1;
    let store = new_store();
    let mut params = AgentViewerParams {
        agent_id: "a".into(),
        store_session_id: Some("parent-session".into()),
        session_id: None,
        trace: Some(true),
    };
    let result = agent_viewer(&store, &params, Some(&context)).unwrap();
    assert_eq!(
        pi_js_compat::js_json::stringify_lossless(&details(&result)["trace"]),
        pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json::to_value(trace).unwrap())
    );
    assert!(text(&result).ends_with(pi_coding_agent::core::agent_lifecycle_trace::format_agent_lifecycle_trace(trace)));
    params.session_id = Some("wrong".into());
    let result = agent_viewer(&store, &params, Some(&context)).unwrap();
    assert_eq!(text(&result), "Agent a is not attached to session wrong.");
    assert_eq!(
        details(&result),
        json!({"agentId":"a","error":"session_mismatch","sessionId":"wrong"})
    );
    params.agent_id = "missing".into();
    let result = agent_viewer(&store, &params, Some(&context)).unwrap();
    assert_eq!(text(&result), "Agent not found: missing.");
    assert_eq!(
        details(&result),
        json!({"agentId":"missing","error":"not_found","storeSessionId":"parent-session"})
    );
}

fn seed_persisted_trace_agents(db: &JsString, parent: &JsString, agents: &[AgentSnapshot]) {
    use pi_coding_agent::core::session_control_db::{bootstrap_multi_agent_agent, write_session_metadata};
    let db_utf8 = db.to_utf8().unwrap();
    let parent_utf8 = parent.to_utf8().unwrap();
    let time = "2026-06-21T00:00:00.000Z";
    write_session_metadata(&db_utf8,&pi_js_compat::js_json::from_value(&json!({"sessionPath":parent,"id":"parent-session","cwd":"/repo","createdAt":time,"modifiedAt":time,"messageCount":0,"firstMessage":""})).unwrap()).unwrap();
    // Seed descendants first so retention sees the live child before considering its terminal parent.
    for agent in agents.iter().rev() {
        bootstrap_multi_agent_agent(
            &db_utf8,
            &parent_utf8,
            &agent.id,
            &pi_js_compat::js_json::to_value(agent).unwrap(),
        )
        .unwrap();
    }
}
