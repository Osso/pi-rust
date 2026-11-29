use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::AgentSnapshot;
use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipInput, CreateMultiAgentChildWithRuntimeOwnershipResult,
    MultiAgentRuntimeOwnerIdentity, bootstrap_multi_agent_agent, create_multi_agent_child_with_runtime_ownership,
    read_multi_agent_agent, read_multi_agent_runtime_ownership, with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::{Value, json};

const SESSION_PATH: &str = "/bootstrap.jsonl";
const SAFE_TIME: &str = "2099-01-02T03:04:05.000Z";

fn agent_data(agent_id: &str, display_name: &str) -> Value {
    json!({
        "id": agent_id,
        "parentId": "main",
        "displayName": display_name,
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": SAFE_TIME,
        "updatedAt": SAFE_TIME,
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
        "customState": {"keys": ["first", {"retained": true}]}
    })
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

fn source_agent_data(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> String {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{
            "op": "fixtureSql",
            "args": [
                database_path,
                "SELECT data FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
                [SESSION_PATH, agent_id]
            ]
        }]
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

#[test]
fn bootstrap_persists_exact_agent_json_and_cross_reads_both_directions() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();
    let agent_id = "bootstrap-agent";
    let data = agent_data(agent_id, "Bootstrap fixture");
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    assert!(
        source_call(
            &mut source,
            "bootstrapMultiAgentAgent",
            json!([source_path, SESSION_PATH, agent_id, data.clone()])
        )
        .is_ok()
    );
    let native_reads_source = JsValue::from(json!(
        read_multi_agent_agent(source_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .unwrap()
    ));
    let source_reads_source = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(native_reads_source, JsValue::from(source_reads_source));

    bootstrap_multi_agent_agent(
        &native_path,
        SESSION_PATH,
        &JsString::from(agent_id),
        &JsValue::from(data.clone()),
    )
    .unwrap();
    let source_reads_native = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([native_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    let native_reads_native = JsValue::from(json!(
        read_multi_agent_agent(&native_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .unwrap()
    ));
    assert_eq!(native_reads_native, JsValue::from(source_reads_native));
    assert_eq!(
        source_agent_data(&mut source, source_path, agent_id),
        native_agent_data(&native_path, agent_id),
        "source and Rust bootstrap must persist the same JSON bytes"
    );

    let mut updated_data = data;
    updated_data["displayName"] = json!("Updated bootstrap fixture");
    assert!(
        source_call(
            &mut source,
            "bootstrapMultiAgentAgent",
            json!([source_path, SESSION_PATH, agent_id, updated_data.clone()])
        )
        .is_ok()
    );
    bootstrap_multi_agent_agent(
        &native_path,
        SESSION_PATH,
        &JsString::from(agent_id),
        &JsValue::from(updated_data),
    )
    .unwrap();
    assert_eq!(
        source_agent_data(&mut source, source_path, agent_id),
        native_agent_data(&native_path, agent_id),
        "source and Rust bootstrap must update the same JSON bytes"
    );
    let source_reads_updated = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    let native_reads_updated = JsValue::from(json!(
        read_multi_agent_agent(&native_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .unwrap()
    ));
    assert_eq!(native_reads_updated, JsValue::from(source_reads_updated));
}

#[test]
fn bootstrap_owned_row_error_matches_source_and_preserves_agent_and_owner() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();
    let agent_id = "owned-bootstrap-agent";
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "bootstrap-owner".into(),
        agent_id: None,
    };
    let initial = agent_data(agent_id, "Process-owned agent");
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_created = source_call(
        &mut source,
        "createMultiAgentChildWithRuntimeOwnership",
        json!([
            source_path,
            {
                "sessionPath": SESSION_PATH,
                "agentId": agent_id,
                "agent": initial.clone(),
                "nowIso": SAFE_TIME,
                "processIdentity": identity.clone(),
                "owner": owner.clone()
            }
        ]),
    )
    .unwrap();
    assert_eq!(source_created["ok"], true, "{source_created}");

    let initial_agent: AgentSnapshot = from_value(&JsValue::from(initial)).unwrap();
    let native_created = create_multi_agent_child_with_runtime_ownership(
        &native_path,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            agent: initial_agent,
            agent_id: agent_id.into(),
            session_path: SESSION_PATH.into(),
            process_identity: identity,
            owner,
            now_iso: SAFE_TIME.to_owned(),
        },
    )
    .unwrap();
    assert!(matches!(
        native_created,
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));

    let source_agent_before = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    let source_owner_before = source_call(
        &mut source,
        "readMultiAgentRuntimeOwnership",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    let native_agent_before = native_agent(&native_path, agent_id);
    let native_owner_before = native_ownership(&native_path, agent_id);
    assert_eq!(
        JsValue::from(native_agent_before.clone()),
        JsValue::from(source_agent_before.clone())
    );
    assert_eq!(
        JsValue::from(native_owner_before.clone()),
        JsValue::from(source_owner_before.clone())
    );

    assert_owned_bootstrap_rejected(&mut source, source_path, &native_path, agent_id);
    let source_agent_after = source_call(
        &mut source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    let source_owner_after = source_call(
        &mut source,
        "readMultiAgentRuntimeOwnership",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(source_agent_after, source_agent_before);
    assert_eq!(source_owner_after, source_owner_before);
    assert_eq!(native_agent(&native_path, agent_id), native_agent_before);
    assert_eq!(native_ownership(&native_path, agent_id), native_owner_before);
}

fn assert_owned_bootstrap_rejected(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    agent_id: &str,
) {
    let replacement = agent_data(agent_id, "Must not replace process-owned agent");
    let source_error = source_call(
        source,
        "bootstrapMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id, replacement.clone()]),
    )
    .unwrap_err();
    let native_error = bootstrap_multi_agent_agent(
        native_path,
        SESSION_PATH,
        &JsString::from(agent_id),
        &JsValue::from(replacement),
    )
    .unwrap_err()
    .message()
    .to_utf8()
    .unwrap();
    let expected = format!("Generic agent upsert cannot mutate process-owned lifecycle row {SESSION_PATH}#{agent_id}");
    assert_eq!(source_error, expected);
    assert_eq!(native_error, source_error);

    assert_eq!(
        source_agent_data(source, source_path, agent_id),
        native_agent_data(native_path, agent_id)
    );
}
