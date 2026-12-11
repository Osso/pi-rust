//! Behavioral tests for the deterministic agents-core modules.

use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_coding_agent::bundled_extensions::agents_core::runtime_utils::create_failed_mailbox_message;
use pi_coding_agent::bundled_extensions::agents_core::session_factories::{
    MAX_GOAL_OBJECTIVE_UTF16_UNITS, background_prompt_validation_message, spawn_prompt_validation_message,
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

#[path = "agents_core_shared_viewer/part_1.rs"]
mod part_1;

#[path = "agents_core_shared_viewer/part_2.rs"]
mod part_2;

#[path = "agents_core_shared_viewer/part_3.rs"]
mod part_3;
