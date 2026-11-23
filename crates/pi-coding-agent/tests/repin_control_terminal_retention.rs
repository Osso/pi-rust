use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::{read_multi_agent_state, with_control_db};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

const SESSION_PATH: &str = "/sessions/terminal-expiry.jsonl";
const HOUR_MS: i64 = 60 * 60 * 1_000;

fn temp() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let db = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 test path")
        .to_owned();
    (directory, db)
}

fn call(ts: &mut oracle::TsOracle, name: &str, args: JsValue) -> JsValue {
    let result = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(result["output"][0]["ok"], json!(true), "{result:?}");
    result["output"][0]["value"].clone()
}

fn agent_json(
    id: &str,
    lifecycle: &str,
    updated_at: &str,
    parent_id: Option<&str>,
    output_label: Option<&str>,
) -> String {
    let mut snapshot = serde_json::json!({
        "agentType": "implement",
        "createdAt": updated_at,
        "cwd": "/repo",
        "displayName": id,
        "id": id,
        "lifecycle": lifecycle,
        "parentId": parent_id,
        "permission": {"narrowed": true, "policy": "on-request"},
        "revision": 2,
        "updatedAt": updated_at,
    });
    if let Some(label) = output_label {
        snapshot["result"] = serde_json::json!({
            "summary": "done",
            "fileRefs": [{"label": label, "path": format!("/agent/{id}/output.log")}],
        });
    }
    snapshot.to_string()
}

fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

type TerminalAgentFixture<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>);

fn seed_sql(now: &str, agents: &[TerminalAgentFixture<'_>]) -> String {
    let session_path = sql_literal(SESSION_PATH);
    let mut statements = String::from("BEGIN IMMEDIATE;");
    let updated_at_sql = sql_literal(now);
    for (id, lifecycle, updated_at, parent_id, output_label) in agents {
        let id_sql = sql_literal(id);
        let data = sql_literal(&agent_json(id, lifecycle, updated_at, *parent_id, *output_label));
        statements.push_str(&format!(
            "INSERT INTO multi_agent_agents (session_path, agent_id, data, updated_at) VALUES ({session_path}, {id_sql}, {data}, {updated_at_sql});"
        ));
    }
    statements.push_str(&format!(
        "INSERT INTO multi_agent_runtime_owners (session_path, agent_id, process_identity, owner_session_id, owner_agent_id) VALUES ({session_path}, 'expired_completed', NULL, 'owner', NULL);"
    ));
    statements.push_str(&format!(
        "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, delivered_at, attempt_count, updated_at) VALUES ({session_path}, 'expired_completed', 2, 'completed', 'delivered', {updated_at_sql}, 0, {updated_at_sql});"
    ));
    statements.push_str(&format!(
        "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, attempt_count, updated_at) VALUES ({session_path}, 'old_undelivered_outbox', 2, 'completed', 'pending', 0, {updated_at_sql});"
    ));
    statements.push_str("COMMIT;");
    statements
}

fn expected_agent_ids(state: &JsValue) -> Vec<String> {
    let mut ids: Vec<_> = state["agents"]
        .as_array()
        .expect("persisted agent list")
        .iter()
        .map(|agent| {
            agent["id"]
                .as_string()
                .expect("agent ID")
                .to_utf8()
                .expect("ASCII fixture ID")
        })
        .collect();
    ids.sort();
    ids
}

fn native_agent_ids(db: &str) -> Vec<String> {
    let state = read_multi_agent_state(db, SESSION_PATH)
        .unwrap()
        .expect("persisted multi-agent state");
    let mut ids: Vec<_> = state
        .agents
        .iter()
        .map(|agent| {
            agent
                .get("id")
                .and_then(JsValue::as_string)
                .expect("agent ID")
                .to_utf8()
                .expect("ASCII fixture ID")
        })
        .collect();
    ids.sort();
    ids
}

fn count_rows(db: &JsString, table: &str, agent_id: &str) -> i64 {
    with_control_db(db, |connection| {
        Ok(connection.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE session_path = ? AND agent_id = ?"),
            rusqlite::params![SESSION_PATH, agent_id],
            |row| row.get(0),
        )?)
    })
    .unwrap()
}

#[test]
fn terminal_agent_retention_matches_the_frozen_control_db_opener() {
    let now = pi_js_compat::date::js_now_millis() as i64;
    let old = pi_coding_agent::utils::iso_time::format_iso_millis(now - 25 * HOUR_MS);
    let recent = pi_coding_agent::utils::iso_time::format_iso_millis(now - 23 * HOUR_MS);
    let live = pi_coding_agent::utils::iso_time::format_iso_millis(now - HOUR_MS);
    let now_iso = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let agents = [
        ("expired_completed", "completed", old.as_str(), None, None),
        ("expired_failed", "failed", old.as_str(), None, None),
        ("expired_aborted", "aborted", old.as_str(), None, None),
        ("recent_completed", "completed", recent.as_str(), None, None),
        ("old_running", "running", old.as_str(), None, None),
        ("old_job_output", "completed", old.as_str(), None, Some("Bash output")),
        ("old_undelivered_outbox", "completed", old.as_str(), None, None),
        ("old_parent_of_active", "completed", old.as_str(), None, None),
        (
            "active_child",
            "running",
            live.as_str(),
            Some("old_parent_of_active"),
            None,
        ),
        ("old_parent_of_terminal", "completed", old.as_str(), None, None),
        (
            "expired_child",
            "completed",
            old.as_str(),
            Some("old_parent_of_terminal"),
            None,
        ),
    ];
    let sql = seed_sql(&now_iso, &agents);
    let expected = [
        "active_child",
        "old_job_output",
        "old_parent_of_active",
        "old_running",
        "old_undelivered_outbox",
        "recent_completed",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let (_rust_directory, rust_db) = temp();
    read_multi_agent_state(&rust_db, SESSION_PATH).unwrap();
    with_control_db(&JsString::from(rust_db.as_str()), |connection| {
        connection.execute_batch(&sql)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(native_agent_ids(&rust_db), expected);
    assert_eq!(
        expected_agent_ids(&call(&mut ts, "readMultiAgentState", json!([rust_db, SESSION_PATH]))),
        expected
    );
    assert_eq!(
        count_rows(
            &JsString::from(rust_db.as_str()),
            "multi_agent_runtime_owners",
            "expired_completed"
        ),
        0
    );
    assert_eq!(
        count_rows(
            &JsString::from(rust_db.as_str()),
            "multi_agent_terminal_outbox",
            "expired_completed"
        ),
        0
    );
    assert_eq!(
        count_rows(
            &JsString::from(rust_db.as_str()),
            "multi_agent_terminal_outbox",
            "old_undelivered_outbox"
        ),
        1
    );

    let (_ts_directory, ts_db) = temp();
    call(&mut ts, "readMultiAgentState", json!([ts_db, SESSION_PATH]));
    let seeded = ts.request(&json!({"id":2,"steps":[{"op":"fixtureExec","args":[ts_db,sql]}]}));
    assert_eq!(seeded["output"][0]["ok"], json!(true), "{seeded:?}");
    let ts_ids = expected_agent_ids(&call(&mut ts, "readMultiAgentState", json!([ts_db, SESSION_PATH])));
    assert_eq!(ts_ids, expected);
    assert_eq!(native_agent_ids(&ts_db), expected);
    assert_eq!(
        count_rows(
            &JsString::from(ts_db.as_str()),
            "multi_agent_runtime_owners",
            "expired_completed"
        ),
        0
    );
    assert_eq!(
        count_rows(
            &JsString::from(ts_db.as_str()),
            "multi_agent_terminal_outbox",
            "expired_completed"
        ),
        0
    );
    assert_eq!(
        count_rows(
            &JsString::from(ts_db.as_str()),
            "multi_agent_terminal_outbox",
            "old_undelivered_outbox"
        ),
        1
    );
}
