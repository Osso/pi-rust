use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::AgentSnapshot;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    CreateFailedMultiAgentChildInput, CreateFailedMultiAgentChildResult,
    CreateMultiAgentChildWithRuntimeOwnershipInput, CreateMultiAgentChildWithRuntimeOwnershipResult,
    MultiAgentRuntimeOwnerIdentity, bootstrap_multi_agent_agent, create_failed_multi_agent_child,
    create_multi_agent_child_with_runtime_ownership, read_multi_agent_agent, read_multi_agent_runtime_ownership,
    with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::{Value, json};

const SESSION_PATH: &str = "/child-creation.jsonl";
fn fixture_time() -> &'static str {
    static NOW: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(pi_coding_agent::utils::iso_time::now_iso_string);
    NOW.as_str()
}
const OUTBOX_QUERY: &str = r#"
    SELECT session_path, agent_id, terminal_revision, event_kind, status,
           claim_id, claimed_at, delivered_at, attempt_count, last_error, updated_at
    FROM multi_agent_terminal_outbox
    WHERE session_path = ? AND agent_id = ?
    ORDER BY rowid
"#;
const OWNER_QUERY: &str = r#"
    SELECT session_path, agent_id, process_identity, owner_session_id, owner_agent_id
    FROM multi_agent_runtime_owners
    WHERE session_path = ? AND agent_id = ?
"#;

fn agent_data(agent_id: &str, parent_id: &str, lifecycle: &str, revision: u64) -> Value {
    json!({
        "id": agent_id,
        "parentId": parent_id,
        "displayName": format!("{agent_id} fixture"),
        "agentType": "worker",
        "lifecycle": lifecycle,
        "revision": revision,
        "createdAt": fixture_time(),
        "updatedAt": fixture_time(),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
        "customState": {"retained": ["one", {"two": true}]}
    })
}

fn parent_data(lifecycle: &str) -> Value {
    agent_data("parent", "main", lifecycle, 1)
}

fn source_call(source: &mut oracle::TsOracle, function: &str, args: Value) -> Result<Value, String> {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "call", "args": [function, args]}]
    }));
    assert_eq!(response["ok"], true, "{response}");
    let output = &response["output"][0];
    if output["ok"] == true {
        Ok(output["value"].clone())
    } else {
        Err(output["error"]["message"].as_str().unwrap().to_owned())
    }
}

fn seed_parent(source: &mut oracle::TsOracle, source_path: &str, native_path: &JsString, lifecycle: &str) {
    let parent = parent_data(lifecycle);
    assert!(
        source_call(
            source,
            "bootstrapMultiAgentAgent",
            json!([source_path, SESSION_PATH, "parent", parent.clone()])
        )
        .is_ok()
    );
    bootstrap_multi_agent_agent(
        native_path,
        SESSION_PATH,
        &JsString::from("parent"),
        &JsValue::from(parent),
    )
    .unwrap();
    assert_eq!(
        source_call(
            source,
            "readMultiAgentAgent",
            json!([source_path, SESSION_PATH, "parent"])
        )
        .unwrap()["lifecycle"],
        lifecycle
    );
    assert_eq!(native_agent(native_path, "parent")["lifecycle"], lifecycle);
}

fn source_failed_child(source: &mut oracle::TsOracle, database_path: &str, agent: &Value) -> Result<Value, String> {
    source_call(
        source,
        "createFailedMultiAgentChild",
        json!([database_path, {"agent": agent, "nowIso": fixture_time(), "sessionPath": SESSION_PATH}]),
    )
}

fn native_failed_child(database_path: &JsString, agent: &Value) -> Result<Value, String> {
    let agent: AgentSnapshot = from_value(&JsValue::from(agent.clone())).unwrap();
    match create_failed_multi_agent_child(
        database_path,
        &CreateFailedMultiAgentChildInput {
            agent,
            now_iso: fixture_time().to_owned(),
            session_path: SESSION_PATH.into(),
        },
    ) {
        Ok(CreateFailedMultiAgentChildResult::Ok { agent }) => Ok(json!({
            "ok": true,
            "agent": serde_json::to_value(agent.as_ref()).unwrap()
        })),
        Ok(CreateFailedMultiAgentChildResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn source_running_child(
    source: &mut oracle::TsOracle,
    database_path: &str,
    agent_id: &str,
    agent: &Value,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Result<Value, String> {
    source_call(
        source,
        "createMultiAgentChildWithRuntimeOwnership",
        json!([database_path, {
            "sessionPath": SESSION_PATH,
            "agentId": agent_id,
            "agent": agent,
            "nowIso": fixture_time(),
            "processIdentity": identity,
            "owner": owner
        }]),
    )
}

fn native_running_child(
    database_path: &JsString,
    agent_id: &str,
    agent: &Value,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Result<Value, String> {
    let agent_snapshot: AgentSnapshot = from_value(&JsValue::from(agent.clone())).unwrap();
    match create_multi_agent_child_with_runtime_ownership(
        database_path,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: SESSION_PATH.into(),
            agent_id: agent_id.into(),
            process_identity: identity.clone(),
            owner: owner.clone(),
            now_iso: fixture_time().to_owned(),
            agent: agent_snapshot,
        },
    ) {
        Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership }) => Ok(json!({
            "ok": true,
            "agent": serde_json::to_value(agent.as_ref()).unwrap(),
            "ownership": serde_json::to_value(ownership).unwrap()
        })),
        Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error }) => {
            Ok(json!({"ok": false, "error": error.as_str()}))
        }
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn source_agent_data(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> String {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureSql", "args": [
            database_path,
            "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            [SESSION_PATH, agent_id]
        ]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    response["output"][0]["value"][0]["data"].as_str().unwrap().to_owned()
}

fn native_agent_data(database_path: &JsString, agent_id: &str) -> String {
    with_control_db(database_path, |db| {
        Ok(db.query_row(
            "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
            [SESSION_PATH, agent_id],
            |row| row.get::<_, String>(0),
        )?)
    })
    .unwrap()
}

fn source_outbox_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureSql", "args": [database_path, OUTBOX_QUERY, [SESSION_PATH, agent_id]]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    serde_json::from_value(response["output"][0]["value"].clone()).unwrap()
}

fn native_outbox_rows(database_path: &JsString, agent_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let mut statement = db.prepare(OUTBOX_QUERY)?;
        let rows = statement
            .query_map([SESSION_PATH, agent_id], |row| {
                Ok(json!({
                    "session_path": row.get::<_, String>(0)?,
                    "agent_id": row.get::<_, String>(1)?,
                    "terminal_revision": row.get::<_, i64>(2)?,
                    "event_kind": row.get::<_, String>(3)?,
                    "status": row.get::<_, String>(4)?,
                    "claim_id": row.get::<_, Option<String>>(5)?,
                    "claimed_at": row.get::<_, Option<String>>(6)?,
                    "delivered_at": row.get::<_, Option<String>>(7)?,
                    "attempt_count": row.get::<_, i64>(8)?,
                    "last_error": row.get::<_, Option<String>>(9)?,
                    "updated_at": row.get::<_, String>(10)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .unwrap()
}

fn source_owner_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureSql", "args": [database_path, OWNER_QUERY, [SESSION_PATH, agent_id]]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    serde_json::from_value(response["output"][0]["value"].clone()).unwrap()
}

fn native_owner_rows(database_path: &JsString, agent_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let mut statement = db.prepare(OWNER_QUERY)?;
        let rows = statement
            .query_map([SESSION_PATH, agent_id], |row| {
                Ok(json!({
                    "session_path": row.get::<_, String>(0)?,
                    "agent_id": row.get::<_, String>(1)?,
                    "process_identity": row.get::<_, Option<String>>(2)?,
                    "owner_session_id": row.get::<_, Option<String>>(3)?,
                    "owner_agent_id": row.get::<_, Option<String>>(4)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .unwrap()
}

fn native_agent(database_path: &JsString, agent_id: &str) -> Value {
    serde_json::to_value(
        read_multi_agent_agent(database_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

fn native_ownership(database_path: &JsString, agent_id: &str) -> Value {
    serde_json::to_value(
        read_multi_agent_runtime_ownership(database_path, SESSION_PATH, &JsString::from(agent_id)).unwrap(),
    )
    .unwrap()
}

fn assert_child_absent(source: &mut oracle::TsOracle, source_path: &str, native_path: &JsString, agent_id: &str) {
    assert!(
        source_call(
            source,
            "readMultiAgentAgent",
            json!([source_path, SESSION_PATH, agent_id])
        )
        .unwrap()
        .is_null()
    );
    assert!(
        read_multi_agent_agent(native_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .is_none()
    );
    assert!(
        source_call(
            source,
            "readMultiAgentRuntimeOwnership",
            json!([source_path, SESSION_PATH, agent_id])
        )
        .unwrap()
        .is_null()
    );
    assert!(native_ownership(native_path, agent_id).is_null());
    assert!(source_outbox_rows(source, source_path, agent_id).is_empty());
    assert!(native_outbox_rows(native_path, agent_id).is_empty());
}

#[test]
fn failed_child_creation_matches_source_and_persists_terminal_outbox() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();
    let native_path_text = native_path.to_utf8().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let agent = agent_data("failed-child", "main", "failed", 1);
    let source_result = source_failed_child(&mut source, source_path, &agent);
    let native_result = native_failed_child(&native_path, &agent);
    assert_eq!(source_result, Ok(json!({"ok": true, "agent": agent})));
    assert_eq!(native_result, source_result);
    assert_eq!(
        source_agent_data(&mut source, source_path, "failed-child"),
        native_agent_data(&native_path, "failed-child"),
        "failed-child JSON bytes must match"
    );
    let source_agent = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, "failed-child"]),
    )
    .unwrap();
    assert_eq!(native_agent(&JsString::from(source_path), "failed-child"), source_agent);
    assert_eq!(
        source_call(
            &mut source,
            "readMultiAgentAgent",
            json!([native_path, SESSION_PATH, "failed-child"]),
        )
        .unwrap(),
        native_agent(&native_path, "failed-child"),
        "frozen TypeScript must read the Rust-written row"
    );
    assert!(
        source_call(
            &mut source,
            "readMultiAgentRuntimeOwnership",
            json!([source_path, SESSION_PATH, "failed-child"])
        )
        .unwrap()
        .is_null()
    );
    assert!(native_ownership(&native_path, "failed-child").is_null());
    assert!(source_owner_rows(&mut source, source_path, "failed-child").is_empty());
    assert!(native_owner_rows(&native_path, "failed-child").is_empty());

    let expected_outbox = vec![json!({
        "session_path": SESSION_PATH,
        "agent_id": "failed-child",
        "terminal_revision": 1,
        "event_kind": "failed",
        "status": "pending",
        "claim_id": null,
        "claimed_at": null,
        "delivered_at": null,
        "attempt_count": 0,
        "last_error": null,
        "updated_at": fixture_time()
    })];
    let source_outbox = source_outbox_rows(&mut source, source_path, "failed-child");
    let native_outbox = native_outbox_rows(&native_path, "failed-child");
    assert_eq!(source_outbox, expected_outbox);
    assert_eq!(native_outbox, source_outbox);
    assert_eq!(
        source_outbox_rows(&mut source, &native_path_text, "failed-child"),
        expected_outbox,
        "frozen TypeScript must read the Rust-written outbox row"
    );
    assert_eq!(
        native_outbox_rows(&JsString::from(source_path), "failed-child"),
        expected_outbox,
        "Rust must read the frozen-source outbox row"
    );

    let duplicate_source = source_failed_child(&mut source, source_path, &agent);
    let duplicate_native = native_failed_child(&native_path, &agent);
    let duplicate_result = json!({"ok": false, "error": "agent_exists"});
    assert_eq!(duplicate_source, Ok(duplicate_result.clone()));
    assert_eq!(duplicate_native, duplicate_source);
    assert_eq!(
        source_agent_data(&mut source, source_path, "failed-child"),
        native_agent_data(&native_path, "failed-child")
    );
    assert_eq!(
        source_outbox_rows(&mut source, source_path, "failed-child"),
        expected_outbox
    );
    assert_eq!(native_outbox_rows(&native_path, "failed-child"), expected_outbox);

    assert_failed_child_refusals(&mut source, source_path, &native_path);
}

fn assert_failed_child_refusals(source: &mut oracle::TsOracle, source_path: &str, native_path: &JsString) {
    let missing_parent = agent_data("orphan-failed-child", "absent-parent", "failed", 1);
    let missing_source = source_failed_child(source, source_path, &missing_parent);
    let missing_native = native_failed_child(native_path, &missing_parent);
    let missing_result = json!({"ok": false, "error": "parent_not_found"});
    assert_eq!(missing_source, Ok(missing_result.clone()));
    assert_eq!(missing_native, missing_source);
    assert_child_absent(source, source_path, native_path, "orphan-failed-child");

    let invalid_revision = agent_data("invalid-failed-child", "parent", "failed", 2);
    let source_error = source_failed_child(source, source_path, &invalid_revision).unwrap_err();
    let native_error = native_failed_child(native_path, &invalid_revision).unwrap_err();
    assert_eq!(source_error, "Failed child creation requires failed revision 1");
    assert_eq!(native_error, source_error);
    assert_child_absent(source, source_path, native_path, "invalid-failed-child");

    let invalid_lifecycle = agent_data("invalid-failed-lifecycle", "parent", "completed", 1);
    let source_error = source_failed_child(source, source_path, &invalid_lifecycle).unwrap_err();
    let native_error = native_failed_child(native_path, &invalid_lifecycle).unwrap_err();
    assert_eq!(source_error, "Failed child creation requires failed revision 1");
    assert_eq!(native_error, source_error);
    assert_child_absent(source, source_path, native_path, "invalid-failed-lifecycle");

    let no_parent = agent_data("no-parent-failed-child", "", "failed", 1);
    let source_result = source_failed_child(source, source_path, &no_parent);
    let native_result = native_failed_child(native_path, &no_parent);
    let missing_result = json!({"ok": false, "error": "parent_not_found"});
    assert_eq!(source_result, Ok(missing_result.clone()));
    assert_eq!(native_result, source_result);
    assert_child_absent(source, source_path, native_path, "no-parent-failed-child");

    seed_parent(source, source_path, native_path, "completed");
    let terminal_parent_child = agent_data("terminal-parent-child", "parent", "failed", 1);
    let terminal_source = source_failed_child(source, source_path, &terminal_parent_child);
    let terminal_native = native_failed_child(native_path, &terminal_parent_child);
    assert_eq!(terminal_source, Ok(missing_result.clone()));
    assert_eq!(terminal_native, terminal_source);
    assert_child_absent(source, source_path, native_path, "terminal-parent-child");
}

#[test]
fn running_child_creation_matches_source_and_persists_ownership() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let native_path_text = native_path.to_utf8().unwrap();
    seed_parent(&mut source, source_path, &native_path, "waiting_for_input");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "child-creation-owner".into(),
        agent_id: None,
    };

    let agent = agent_data("running-child", "parent", "running", 1);
    let source_result = source_running_child(&mut source, source_path, "running-child", &agent, &identity, &owner);
    let native_result = native_running_child(&native_path, "running-child", &agent, &identity, &owner);
    assert_eq!(source_result.as_ref().unwrap()["ok"], true);
    assert_eq!(native_result, source_result);
    assert_running_child_cross_reads(&mut source, source_path, &native_path, &native_path_text);

    let agent_before_duplicate = source_agent_data(&mut source, source_path, "running-child");
    let owner_before_duplicate = source_owner_rows(&mut source, source_path, "running-child");
    let duplicate_source = source_running_child(&mut source, source_path, "running-child", &agent, &identity, &owner);
    let duplicate_native = native_running_child(&native_path, "running-child", &agent, &identity, &owner);
    let duplicate_result = json!({"ok": false, "error": "agent_exists"});
    assert_eq!(duplicate_source, Ok(duplicate_result));
    assert_eq!(duplicate_native, duplicate_source);
    assert_eq!(
        source_agent_data(&mut source, source_path, "running-child"),
        agent_before_duplicate
    );
    assert_eq!(native_agent_data(&native_path, "running-child"), agent_before_duplicate);
    assert_eq!(
        source_owner_rows(&mut source, source_path, "running-child"),
        owner_before_duplicate
    );
    assert_eq!(native_owner_rows(&native_path, "running-child"), owner_before_duplicate);

    assert_running_child_refusals(&mut source, source_path, &native_path, &identity, &owner);
}

fn assert_running_child_refusals(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) {
    let missing_parent = agent_data("orphan-running-child", "absent-parent", "running", 1);
    let missing_source = source_running_child(
        source,
        source_path,
        "orphan-running-child",
        &missing_parent,
        identity,
        owner,
    );
    let missing_native = native_running_child(native_path, "orphan-running-child", &missing_parent, identity, owner);
    let missing_result = json!({"ok": false, "error": "parent_not_found"});
    assert_eq!(missing_source, Ok(missing_result.clone()));
    assert_eq!(missing_native, missing_source);
    assert_child_absent(source, source_path, native_path, "orphan-running-child");

    let invalid_revision = agent_data("invalid-running-child", "parent", "running", 2);
    let source_error = source_running_child(
        source,
        source_path,
        "invalid-running-child",
        &invalid_revision,
        identity,
        owner,
    )
    .unwrap_err();
    let native_error =
        native_running_child(native_path, "invalid-running-child", &invalid_revision, identity, owner).unwrap_err();
    assert_eq!(source_error, "Child runtime ownership requires running revision 1");
    assert_eq!(native_error, source_error);
    assert_child_absent(source, source_path, native_path, "invalid-running-child");

    let invalid_lifecycle = agent_data("invalid-running-lifecycle", "parent", "waiting_for_input", 1);
    let source_error = source_running_child(
        source,
        source_path,
        "invalid-running-lifecycle",
        &invalid_lifecycle,
        identity,
        owner,
    )
    .unwrap_err();
    let native_error = native_running_child(
        native_path,
        "invalid-running-lifecycle",
        &invalid_lifecycle,
        identity,
        owner,
    )
    .unwrap_err();
    assert_eq!(source_error, "Child runtime ownership requires running revision 1");
    assert_eq!(native_error, source_error);
    assert_child_absent(source, source_path, native_path, "invalid-running-lifecycle");

    let no_parent = agent_data("no-parent-running-child", "", "running", 1);
    let source_result = source_running_child(
        source,
        source_path,
        "no-parent-running-child",
        &no_parent,
        identity,
        owner,
    );
    let native_result = native_running_child(native_path, "no-parent-running-child", &no_parent, identity, owner);
    assert_eq!(source_result, Ok(missing_result));
    assert_eq!(native_result, source_result);
    assert_child_absent(source, source_path, native_path, "no-parent-running-child");

    let mismatched_id = agent_data("payload-id", "parent", "running", 1);
    let source_error =
        source_running_child(source, source_path, "identity-id", &mismatched_id, identity, owner).unwrap_err();
    let native_error = native_running_child(native_path, "identity-id", &mismatched_id, identity, owner).unwrap_err();
    assert_eq!(
        source_error,
        "Child agent payload ID does not match runtime ownership identity"
    );
    assert_eq!(native_error, source_error);
    assert_child_absent(source, source_path, native_path, "identity-id");
}

fn assert_running_child_cross_reads(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    native_path_text: &str,
) {
    assert_eq!(
        source_agent_data(source, source_path, "running-child"),
        native_agent_data(native_path, "running-child"),
        "running-child JSON bytes must match"
    );
    assert_eq!(
        source_call(
            source,
            "readMultiAgentAgent",
            json!([source_path, SESSION_PATH, "running-child"]),
        )
        .unwrap(),
        native_agent(&JsString::from(source_path), "running-child")
    );
    assert_eq!(
        source_call(
            source,
            "readMultiAgentAgent",
            json!([native_path, SESSION_PATH, "running-child"]),
        )
        .unwrap(),
        native_agent(native_path, "running-child"),
        "frozen TypeScript must read the Rust-written row"
    );
    assert_eq!(
        source_call(
            source,
            "readMultiAgentRuntimeOwnership",
            json!([source_path, SESSION_PATH, "running-child"]),
        )
        .unwrap(),
        native_ownership(&JsString::from(source_path), "running-child")
    );
    assert_eq!(
        source_call(
            source,
            "readMultiAgentRuntimeOwnership",
            json!([native_path, SESSION_PATH, "running-child"]),
        )
        .unwrap(),
        native_ownership(native_path, "running-child"),
        "frozen TypeScript must read Rust-written ownership"
    );
    let source_owner = source_owner_rows(source, source_path, "running-child");
    let native_owner = native_owner_rows(native_path, "running-child");
    assert_eq!(source_owner.len(), 1);
    assert_eq!(
        native_owner, source_owner,
        "persisted process-identity bytes must match"
    );
    assert_eq!(
        source_owner_rows(source, native_path_text, "running-child"),
        native_owner_rows(native_path, "running-child"),
        "frozen TypeScript must read Rust-written ownership bytes"
    );
    assert_eq!(
        native_owner_rows(&JsString::from(source_path), "running-child"),
        source_owner,
        "Rust must read frozen-source ownership bytes"
    );
    assert!(source_outbox_rows(source, source_path, "running-child").is_empty());
    assert!(native_outbox_rows(native_path, "running-child").is_empty());
}
