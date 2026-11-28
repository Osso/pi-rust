use super::repin_storage_history as oracle;
use pi_coding_agent::core::session_control_db::{
    MAILBOX_MESSAGE_RETENTION_MS, list_live_multi_agent_mailbox_message_ids,
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::collections::HashSet;

const MAIN_SESSION: &str = "/main.jsonl";

fn mailbox_data(created_at: &str, status: &str) -> Value {
    json!({"createdAt": created_at, "status": status})
}

fn insert_message_step(db_path: &str, session_path: &str, message_id: &str, data: Value, updated_at: &str) -> Value {
    json!({
        "op": "fixtureSql",
        "args": [
            db_path,
            "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at) VALUES (?, ?, ?, ?) RETURNING message_id",
            [session_path, message_id, data.to_string(), updated_at]
        ]
    })
}

#[test]
fn live_multi_agent_mailbox_ids_match_source_retention_and_session_filter() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db_path = root.path().join("native.sqlite");
    let source_path = source_db.to_str().unwrap();
    let native_path = native_db_path.to_str().unwrap();
    let native_db = JsString::from(native_path);
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_js_compat::date::js_now_millis() as i64;
    let recent = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let expired = pi_coding_agent::utils::iso_time::format_iso_millis(now - 2 * MAILBOX_MESSAGE_RETENTION_MS);
    let fixtures = [
        (MAIN_SESSION, "live-first", recent.as_str(), "pending"),
        (MAIN_SESSION, "expired", expired.as_str(), "pending"),
        (MAIN_SESSION, "live-failed", recent.as_str(), "failed"),
        ("/other.jsonl", "other-session", recent.as_str(), "pending"),
    ];
    let mut steps = Vec::new();
    for (session_path, message_id, created_at, status) in fixtures {
        let data = mailbox_data(created_at, status);
        steps.push(insert_message_step(
            source_path,
            session_path,
            message_id,
            data.clone(),
            &recent,
        ));
        steps.push(insert_message_step(
            native_path,
            session_path,
            message_id,
            data,
            &recent,
        ));
    }
    let read_index = steps.len();
    steps.push(json!({
        "op": "callSet",
        "args": ["listLiveMultiAgentMailboxMessageIds", [source_path, MAIN_SESSION]]
    }));
    let response = source.request(&json!({"id": 1, "steps": steps}));
    assert_eq!(response["ok"], true, "{response}");

    let actual = list_live_multi_agent_mailbox_message_ids(&native_db, MAIN_SESSION).unwrap();
    let actual_ids: HashSet<JsString> = actual.iter().cloned().collect();
    let source_ids: HashSet<JsString> = response["output"][read_index]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| JsString::from(id.as_str().unwrap()))
        .collect();
    assert_eq!(actual_ids, source_ids);
    assert_eq!(
        actual_ids,
        HashSet::from([JsString::from("live-first"), JsString::from("live-failed")])
    );
}
