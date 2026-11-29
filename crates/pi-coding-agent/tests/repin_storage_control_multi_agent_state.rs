use super::repin_storage_history as oracle;
use pi_coding_agent::core::session_control_db::{
    MultiAgentAgentKey, delete_released_terminal_multi_agent_agents, read_active_multi_agent_agents,
    read_multi_agent_agent, with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue};
use rusqlite::params;
use serde_json::{Value, json};

const MAIN_SESSION: &str = "/main.jsonl";

fn agent(id: &str, parent_id: &str, lifecycle: &str, now: &str) -> Value {
    json!({
        "id": id,
        "parentId": parent_id,
        "displayName": id,
        "agentType": "worker",
        "lifecycle": lifecycle,
        "revision": 1,
        "createdAt": now,
        "updatedAt": now,
        "futureData": {"preserved": true},
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true}
    })
}

fn bootstrap_step(db_path: &str, session_path: &str, id: &str, data: Value) -> Value {
    json!({
        "op": "call",
        "args": ["bootstrapMultiAgentAgent", [db_path, session_path, id, data]]
    })
}

fn fixture_sql_step(db_path: &str, sql: &str, values: Value) -> Value {
    json!({"op": "fixtureSql", "args": [db_path, sql, values]})
}

#[test]
fn active_agent_read_matches_source_filter_and_row_order() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db_path = root.path().join("native.sqlite");
    let source_path = source_db.to_str().unwrap();
    let native_path = native_db_path.to_str().unwrap();
    let native_db = JsString::from(native_path);
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let fixtures = [
        (MAIN_SESSION, "active-first", "main", "running"),
        (MAIN_SESSION, "terminal-completed", "main", "completed"),
        (MAIN_SESSION, "active-second", "main", "steering_pending"),
        (MAIN_SESSION, "terminal-failed", "main", "failed"),
        (MAIN_SESSION, "terminal-aborted", "main", "aborted"),
        ("/other.jsonl", "other-session", "main", "running"),
    ];
    let mut steps = Vec::new();
    for (session_path, id, parent_id, lifecycle) in fixtures {
        let data = agent(id, parent_id, lifecycle, &now);
        steps.push(bootstrap_step(source_path, session_path, id, data.clone()));
        steps.push(bootstrap_step(native_path, session_path, id, data));
    }
    let read_index = steps.len();
    steps.push(json!({
        "op": "call",
        "args": ["readActiveMultiAgentAgents", [source_path, MAIN_SESSION]]
    }));
    let response = source.request(&json!({"id": 1, "steps": steps}));
    assert_eq!(response["ok"], true, "{response}");
    for path in [source_path, native_path] {
        for terminal in ["terminal-completed", "terminal-failed", "terminal-aborted"] {
            assert!(
                read_multi_agent_agent(path, MAIN_SESSION, terminal).unwrap().is_some(),
                "retained terminal {terminal}"
            );
        }
    }

    let actual = read_active_multi_agent_agents(&native_db, MAIN_SESSION).unwrap();
    assert_eq!(
        JsValue::from(json!(actual)),
        JsValue::from(response["output"][read_index]["value"].clone())
    );
    let ids: Vec<&str> = response["output"][read_index]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["active-first", "active-second"]);
}

#[test]
fn released_terminal_agents_delete_only_eligible_keys_and_all_owned_rows() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db_path = root.path().join("native.sqlite");
    let source_path = source_db.to_str().unwrap();
    let native_path = native_db_path.to_str().unwrap();
    let native_db = JsString::from(native_path);
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut steps = released_agent_seed_steps(source_path, native_path, &now);
    let keys = json!([
        {"sessionPath": MAIN_SESSION, "agentId": "released"},
        {"sessionPath": MAIN_SESSION, "agentId": "released"},
        {"sessionPath": MAIN_SESSION, "agentId": "parent-kept"},
        {"sessionPath": MAIN_SESSION, "agentId": "outbox-kept"},
        {"sessionPath": MAIN_SESSION, "agentId": "still-running"},
        {"sessionPath": MAIN_SESSION, "agentId": "missing"}
    ]);
    let delete_index = steps.len();
    steps.push(json!({
        "op": "call",
        "args": ["deleteReleasedTerminalMultiAgentAgents", [source_path, keys]]
    }));
    let ids_index = steps.len();
    steps.push(fixture_sql_step(
        source_path,
        "SELECT agent_id FROM multi_agent_agents WHERE session_path = ? ORDER BY rowid",
        json!([MAIN_SESSION]),
    ));
    let owned_rows_index = steps.len();
    steps.push(fixture_sql_step(
        source_path,
        "SELECT (SELECT COUNT(*) FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?) + (SELECT COUNT(*) FROM multi_agent_runtime_owners WHERE session_path = ? AND agent_id = ?) + (SELECT COUNT(*) FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = ?) AS remaining",
        json!([MAIN_SESSION, "released", MAIN_SESSION, "released", MAIN_SESSION, "released"]),
    ));
    let response = source.request(&json!({"id": 1, "steps": steps}));
    assert_eq!(response["ok"], true, "{response}");

    let keys = [
        "released",
        "released",
        "parent-kept",
        "outbox-kept",
        "still-running",
        "missing",
    ]
    .map(|agent_id| MultiAgentAgentKey {
        session_path: MAIN_SESSION.into(),
        agent_id: agent_id.into(),
    });
    let deleted = delete_released_terminal_multi_agent_agents(&native_db, &keys).unwrap();
    assert_eq!(json!(deleted), response["output"][delete_index]["value"]);
    assert_eq!(deleted, 1);

    let (native_ids, remaining_owned_rows) = with_control_db(&native_db, |db| {
        let ids = db
            .prepare("SELECT agent_id FROM multi_agent_agents WHERE session_path = ? ORDER BY rowid")?
            .query_map(params![MAIN_SESSION], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let remaining: i64 = db.query_row(
            "SELECT (SELECT COUNT(*) FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?) + (SELECT COUNT(*) FROM multi_agent_runtime_owners WHERE session_path = ? AND agent_id = ?) + (SELECT COUNT(*) FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = ?) AS remaining",
            params![MAIN_SESSION, "released", MAIN_SESSION, "released", MAIN_SESSION, "released"],
            |row| row.get(0),
        )?;
        Ok((ids, remaining))
    })
    .unwrap();
    let source_ids: Vec<String> = response["output"][ids_index]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["agent_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(native_ids, source_ids);
    assert_eq!(
        remaining_owned_rows,
        response["output"][owned_rows_index]["value"][0]["remaining"]
            .as_i64()
            .unwrap()
    );
    assert_eq!(remaining_owned_rows, 0);
    assert_eq!(
        native_ids,
        ["parent-kept", "active-child", "outbox-kept", "still-running"]
    );
}

fn released_agent_seed_steps(source_path: &str, native_path: &str, now: &str) -> Vec<Value> {
    let fixtures = [
        (MAIN_SESSION, "released", "main", "completed"),
        (MAIN_SESSION, "parent-kept", "main", "completed"),
        (MAIN_SESSION, "active-child", "parent-kept", "running"),
        (MAIN_SESSION, "outbox-kept", "main", "failed"),
        (MAIN_SESSION, "still-running", "main", "running"),
    ];
    let mut steps = Vec::new();
    for (session_path, id, parent_id, lifecycle) in fixtures {
        let data = agent(id, parent_id, lifecycle, now);
        steps.push(bootstrap_step(source_path, session_path, id, data.clone()));
        steps.push(bootstrap_step(native_path, session_path, id, data));
    }
    let insert_owner =
        "INSERT INTO multi_agent_runtime_owners (session_path, agent_id) VALUES (?, ?) RETURNING agent_id";
    let insert_outbox = "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, delivered_at, updated_at) VALUES (?, ?, 1, 'terminal', ?, ?, ?) RETURNING agent_id";
    for db_path in [source_path, native_path] {
        steps.push(fixture_sql_step(
            db_path,
            insert_owner,
            json!([MAIN_SESSION, "released"]),
        ));
        steps.push(fixture_sql_step(
            db_path,
            insert_outbox,
            json!([MAIN_SESSION, "released", "delivered", now, now]),
        ));
        steps.push(fixture_sql_step(
            db_path,
            insert_outbox,
            json!([MAIN_SESSION, "outbox-kept", "pending", null, now]),
        ));
    }
    steps
}

#[test]
fn empty_released_agent_keys_do_not_open_or_create_control_databases() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("empty-source.sqlite");
    let native_db_path = root.path().join("empty-native.sqlite");
    let source_path = source_db.to_str().unwrap();
    let native_db = JsString::from(native_db_path.to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response = source.request(&json!({
        "id": 1,
        "steps": [{
            "op": "call",
            "args": ["deleteReleasedTerminalMultiAgentAgents", [source_path, []]]
        }]
    }));
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["output"][0]["value"], 0);

    assert_eq!(delete_released_terminal_multi_agent_agents(&native_db, &[]).unwrap(), 0);
    assert!(!source_db.exists());
    assert!(!native_db_path.exists());
}
