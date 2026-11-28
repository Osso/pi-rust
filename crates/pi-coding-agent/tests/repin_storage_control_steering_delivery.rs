use super::repin_storage_history as oracle;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    CommitMultiAgentDetachMarkInput, CommitMultiAgentDetachMarkResult, CommitMultiAgentSteeringDeliveryInput,
    CommitMultiAgentSteeringDeliveryResult, MultiAgentRuntimeOwnerIdentity, RuntimeMailboxAddress,
    RuntimeMailboxRegistrationOptions, commit_multi_agent_detach_mark, commit_multi_agent_steering_delivery,
    read_multi_agent_agent, read_runtime_mailbox_message, register_runtime_mailbox_listener,
    take_runtime_mailbox_messages_for_delivery, with_control_db,
};
use pi_js_compat::js_json::{self, JsString};
use serde_json::{Value, json};

const SESSION_PATH: &str = "/steering-delivery.jsonl";
fn fixture_time(seconds_later: usize) -> &'static str {
    static TIMES: std::sync::LazyLock<[String; 2]> = std::sync::LazyLock::new(|| {
        let now = pi_js_compat::date::js_now_millis() as i64;
        [0, 1_000].map(|offset| pi_coding_agent::utils::iso_time::format_iso_millis(now + offset))
    });
    &TIMES[seconds_later]
}
const OWNER_SESSION: &str = "steering-owner";
const AGENT_QUERY: &str = "SELECT data, updated_at FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?";
const MESSAGE_QUERY: &str = "SELECT session_path, message_id, data, updated_at FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ?";

struct Fixture {
    _directory: tempfile::TempDir,
    source_db: String,
    native_db_text: String,
    native_db: JsString,
    source: oracle::TsOracle,
    process_identity: ProcessIdentity,
    owner: MultiAgentRuntimeOwnerIdentity,
}

#[derive(Clone)]
struct SteeringRequest {
    agent_id: String,
    message_id: String,
    requested_lifecycle: String,
    updated_at: String,
    owner: MultiAgentRuntimeOwnerIdentity,
}

#[derive(Clone)]
struct DetachRequest {
    agent_id: String,
    updated_at: String,
    owner: MultiAgentRuntimeOwnerIdentity,
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let source_db = directory.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_db_text = directory.path().join("native.sqlite").to_str().unwrap().to_owned();
    let native_db = JsString::from(native_db_text.as_str());
    let source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let process_identity = read_process_identity(std::process::id()).unwrap();
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: OWNER_SESSION.into(),
        agent_id: None,
    };
    Fixture {
        _directory: directory,
        source_db,
        native_db_text,
        native_db,
        source,
        process_identity,
        owner,
    }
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

fn source_exec(source: &mut oracle::TsOracle, database_path: &str, sql: &str) {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureExec", "args": [database_path, sql]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
}

fn source_query_rows(source: &mut oracle::TsOracle, database_path: &str, sql: &str, parameters: Value) -> Vec<Value> {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureSql", "args": [database_path, sql, parameters]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    response["output"][0]["value"].as_array().unwrap().clone()
}

fn native_json<T: serde::Serialize>(value: &T) -> Value {
    js_json::to_value(value).unwrap().to_serde().unwrap()
}

fn agent_data(agent_id: &str) -> Value {
    json!({
        "id": agent_id,
        "parentId": "main",
        "displayName": format!("{agent_id} fixture"),
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": fixture_time(0),
        "updatedAt": fixture_time(0),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
        "detached": false,
        "currentActivity": {
            "phase": "tool",
            "startedAt": fixture_time(0),
            "toolCallId": "call-1",
            "toolName": "fixture",
            "detail": "working"
        },
        "customState": {"preserve": ["one", {"two": true}]}
    })
}

fn seed_agent(fixture: &mut Fixture, database_path: &str, agent_id: &str) -> Value {
    source_call(
        &mut fixture.source,
        "createMultiAgentChildWithRuntimeOwnership",
        json!([database_path, {
            "sessionPath": SESSION_PATH,
            "agentId": agent_id,
            "processIdentity": &fixture.process_identity,
            "owner": &fixture.owner,
            "nowIso": fixture_time(0),
            "agent": agent_data(agent_id)
        }]),
    )
    .unwrap()
}

fn seed_agent_pair(fixture: &mut Fixture, agent_id: &str) {
    let source_path = fixture.source_db.clone();
    let native_path = fixture.native_db_text.clone();
    let source = seed_agent(fixture, &source_path, agent_id);
    let native = seed_agent(fixture, &native_path, agent_id);
    assert_eq!(source, native, "seed {agent_id}");
    assert_eq!(source["ok"], true, "seed {agent_id}");
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, agent_id),
        native_agent_rows(&fixture.native_db, agent_id)
    );
}

fn steer_message(agent_id: &str, message_id: &str) -> Value {
    json!({
        "recipient": {"sessionId": format!("{agent_id}-session"), "agentId": agent_id},
        "sender": {"sessionId": OWNER_SESSION, "agentId": null},
        "kind": "steer",
        "storeRef": {"sessionPath": SESSION_PATH, "messageId": message_id},
        "message": {
            "id": message_id,
            "fromAgentId": "main",
            "toAgentId": agent_id,
            "kind": "steer",
            "status": "pending",
            "createdAt": fixture_time(0),
            "updatedAt": fixture_time(0),
            "body": "change course"
        }
    })
}

fn enqueue_steer(fixture: &mut Fixture, database_path: &str, agent_id: &str, message_id: &str) -> i64 {
    source_call(
        &mut fixture.source,
        "enqueueStoredRuntimeMailboxMessage",
        json!([database_path, steer_message(agent_id, message_id)]),
    )
    .unwrap()
    .as_i64()
    .unwrap()
}

fn seed_steer_pair(fixture: &mut Fixture, agent_id: &str, message_id: &str) -> i64 {
    let source_path = fixture.source_db.clone();
    let native_path = fixture.native_db_text.clone();
    let source = enqueue_steer(fixture, &source_path, agent_id, message_id);
    let native = enqueue_steer(fixture, &native_path, agent_id, message_id);
    assert_eq!(source, native, "seed message {message_id}");
    let source_rows = source_message_rows(&mut fixture.source, &fixture.source_db, message_id);
    let native_rows = native_message_rows(&fixture.native_db, message_id);
    assert_eq!(
        message_rows_without_update_time(&source_rows),
        message_rows_without_update_time(&native_rows)
    );
    source
}

fn source_agent_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    source_query_rows(source, database_path, AGENT_QUERY, json!([SESSION_PATH, agent_id]))
}

fn native_agent_rows(database_path: &JsString, agent_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let mut statement = db.prepare(AGENT_QUERY)?;
        let rows = statement
            .query_map([SESSION_PATH, agent_id], |row| {
                Ok(json!({"data": row.get::<_, String>(0)?, "updated_at": row.get::<_, String>(1)?}))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .unwrap()
}

fn source_message_rows(source: &mut oracle::TsOracle, database_path: &str, message_id: &str) -> Vec<Value> {
    source_query_rows(source, database_path, MESSAGE_QUERY, json!([SESSION_PATH, message_id]))
}

fn native_message_rows(database_path: &JsString, message_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let mut statement = db.prepare(MESSAGE_QUERY)?;
        let rows = statement
            .query_map([SESSION_PATH, message_id], |row| {
                Ok(json!({
                    "session_path": row.get::<_, String>(0)?,
                    "message_id": row.get::<_, String>(1)?,
                    "data": row.get::<_, String>(2)?,
                    "updated_at": row.get::<_, String>(3)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .unwrap()
}

fn message_rows_without_update_time(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            json!({
                "session_path": row["session_path"],
                "message_id": row["message_id"],
                "data": row["data"]
            })
        })
        .collect()
}

fn native_agent_value(database_path: &JsString, agent_id: &str) -> Value {
    let agent = read_multi_agent_agent(database_path, SESSION_PATH, JsString::from(agent_id))
        .unwrap()
        .expect("fixture agent exists");
    native_json(&agent)
}

fn assert_agent_cross_reads(fixture: &mut Fixture, agent_id: &str) {
    let source_agent = source_call(
        &mut fixture.source,
        "readMultiAgentAgent",
        json!([fixture.source_db, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(
        native_agent_value(&JsString::from(fixture.source_db.as_str()), agent_id),
        source_agent
    );

    let source_native = source_call(
        &mut fixture.source,
        "readMultiAgentAgent",
        json!([fixture.native_db_text, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(native_agent_value(&fixture.native_db, agent_id), source_native);
}

fn source_steering(fixture: &mut Fixture, request: &SteeringRequest) -> Result<Value, String> {
    source_call(
        &mut fixture.source,
        "commitMultiAgentSteeringDelivery",
        json!([fixture.source_db.as_str(), {
            "sessionPath": SESSION_PATH,
            "agentId": request.agent_id,
            "processIdentity": &fixture.process_identity,
            "owner": &request.owner,
            "requestedLifecycle": request.requested_lifecycle,
            "updatedAt": request.updated_at,
            "messageId": request.message_id
        }]),
    )
}

fn native_steering(fixture: &Fixture, database_path: &JsString, request: &SteeringRequest) -> Result<Value, String> {
    let input = CommitMultiAgentSteeringDeliveryInput {
        session_path: SESSION_PATH.into(),
        agent_id: request.agent_id.as_str().into(),
        process_identity: fixture.process_identity.clone(),
        owner: request.owner.clone(),
        requested_lifecycle: request.requested_lifecycle.clone(),
        updated_at: request.updated_at.clone(),
        message_id: request.message_id.as_str().into(),
    };
    match commit_multi_agent_steering_delivery(database_path, &input) {
        Ok(CommitMultiAgentSteeringDeliveryResult::Ok { agent, message }) => Ok(json!({
            "ok": true,
            "agent": native_json(agent.as_ref()),
            "message": native_json(message.as_ref())
        })),
        Ok(CommitMultiAgentSteeringDeliveryResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn source_detach(fixture: &mut Fixture, request: &DetachRequest) -> Result<Value, String> {
    source_call(
        &mut fixture.source,
        "commitMultiAgentDetachMark",
        json!([fixture.source_db.as_str(), {
            "sessionPath": SESSION_PATH,
            "agentId": request.agent_id,
            "processIdentity": &fixture.process_identity,
            "owner": &request.owner,
            "updatedAt": request.updated_at
        }]),
    )
}

fn native_detach(fixture: &Fixture, database_path: &JsString, request: &DetachRequest) -> Result<Value, String> {
    let input = CommitMultiAgentDetachMarkInput {
        agent_id: request.agent_id.as_str().into(),
        owner: request.owner.clone(),
        process_identity: fixture.process_identity.clone(),
        session_path: SESSION_PATH.into(),
        updated_at: request.updated_at.clone(),
    };
    match commit_multi_agent_detach_mark(database_path, &input) {
        Ok(CommitMultiAgentDetachMarkResult::Ok { agent }) => {
            Ok(json!({"ok": true, "agent": native_json(agent.as_ref())}))
        }
        Ok(CommitMultiAgentDetachMarkResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn assert_steering_refusal(fixture: &mut Fixture, request: &SteeringRequest, expected_error: &str) {
    let source_agent_before = source_agent_rows(&mut fixture.source, &fixture.source_db, &request.agent_id);
    let native_agent_before = native_agent_rows(&fixture.native_db, &request.agent_id);
    let source_message_before = source_message_rows(&mut fixture.source, &fixture.source_db, &request.message_id);
    let native_message_before = native_message_rows(&fixture.native_db, &request.message_id);
    assert_eq!(source_agent_before, native_agent_before);
    assert_eq!(
        message_rows_without_update_time(&source_message_before),
        message_rows_without_update_time(&native_message_before)
    );

    let source_result = source_steering(fixture, request).unwrap();
    let native_result = native_steering(fixture, &fixture.native_db, request).unwrap();
    let expected = json!({"ok": false, "error": expected_error});
    assert_eq!(source_result, expected);
    assert_eq!(native_result, expected);
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, &request.agent_id),
        source_agent_before
    );
    assert_eq!(
        native_agent_rows(&fixture.native_db, &request.agent_id),
        native_agent_before
    );
    assert_eq!(
        source_message_rows(&mut fixture.source, &fixture.source_db, &request.message_id),
        source_message_before
    );
    assert_eq!(
        native_message_rows(&fixture.native_db, &request.message_id),
        native_message_before
    );
}

fn assert_detach_refusal(fixture: &mut Fixture, request: &DetachRequest, expected_error: &str) {
    let source_before = source_agent_rows(&mut fixture.source, &fixture.source_db, &request.agent_id);
    let native_before = native_agent_rows(&fixture.native_db, &request.agent_id);
    assert_eq!(source_before, native_before);

    let expected = json!({"ok": false, "error": expected_error});
    assert_eq!(source_detach(fixture, request).unwrap(), expected);
    assert_eq!(native_detach(fixture, &fixture.native_db, request).unwrap(), expected);
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, &request.agent_id),
        source_before
    );
    assert_eq!(native_agent_rows(&fixture.native_db, &request.agent_id), native_before);
}

fn set_agent_lifecycle(fixture: &mut Fixture, agent_id: &str, lifecycle: &str) {
    let sql = format!(
        "UPDATE multi_agent_agents SET data = json_set(data, '$.lifecycle', '{lifecycle}') WHERE session_path = '{SESSION_PATH}' AND agent_id = '{agent_id}'"
    );
    source_exec(&mut fixture.source, &fixture.source_db.clone(), &sql);
    source_exec(&mut fixture.source, &fixture.native_db_text.clone(), &sql);
}

fn set_message_field(fixture: &mut Fixture, message_id: &str, field: &str, value: &str) {
    let sql = format!(
        "UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.{field}', '{value}') WHERE session_path = '{SESSION_PATH}' AND message_id = '{message_id}'"
    );
    source_exec(&mut fixture.source, &fixture.source_db.clone(), &sql);
    source_exec(&mut fixture.source, &fixture.native_db_text.clone(), &sql);
}

#[test]
fn direct_steering_delivery_matches_source_and_deletes_the_message() {
    let mut fixture = fixture();
    seed_agent_pair(&mut fixture, "direct-steer");
    let source_id = seed_steer_pair(&mut fixture, "direct-steer", "direct-message");
    let request = SteeringRequest {
        agent_id: "direct-steer".to_owned(),
        message_id: "direct-message".to_owned(),
        requested_lifecycle: "running".to_owned(),
        updated_at: fixture_time(1).to_owned(),
        owner: fixture.owner.clone(),
    };

    let source_result = source_steering(&mut fixture, &request).unwrap();
    let native_result = native_steering(&fixture, &fixture.native_db, &request).unwrap();
    assert_eq!(source_result, native_result);
    assert_eq!(source_result["ok"], true);
    assert_eq!(source_result["agent"]["revision"], 2);
    assert_eq!(source_result["agent"]["lifecycle"], "running");
    assert_eq!(source_result["message"]["status"], "pending");
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, "direct-steer"),
        native_agent_rows(&fixture.native_db, "direct-steer")
    );
    assert_eq!(
        source_message_rows(&mut fixture.source, &fixture.source_db, "direct-message"),
        Vec::<Value>::new()
    );
    assert_eq!(
        native_message_rows(&fixture.native_db, "direct-message"),
        Vec::<Value>::new()
    );
    assert_eq!(
        source_call(
            &mut fixture.source,
            "readRuntimeMailboxMessage",
            json!([fixture.source_db, source_id])
        )
        .unwrap(),
        Value::Null
    );
    assert_eq!(
        read_runtime_mailbox_message(&fixture.native_db, source_id).unwrap(),
        None
    );
    assert_agent_cross_reads(&mut fixture, "direct-steer");
}

#[test]
fn steering_refusal_branches_match_source_and_preserve_rows() {
    let mut fixture = fixture();
    let owner = fixture.owner.clone();

    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "missing-agent".to_owned(),
            message_id: "missing-agent-message".to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "agent_not_found",
    );

    seed_agent_pair(&mut fixture, "owner-refusal");
    seed_steer_pair(&mut fixture, "owner-refusal", "owner-message");
    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "owner-refusal".to_owned(),
            message_id: "owner-message".to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: MultiAgentRuntimeOwnerIdentity {
                session_id: "wrong-owner".into(),
                agent_id: None,
            },
        },
        "mutation_mismatch",
    );

    seed_agent_pair(&mut fixture, "transition-refusal");
    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "transition-refusal".to_owned(),
            message_id: "transition-message-absent".to_owned(),
            requested_lifecycle: "not-a-lifecycle".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "invalid_transition",
    );

    seed_agent_pair(&mut fixture, "message-refusal");
    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "message-refusal".to_owned(),
            message_id: "absent-message".to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "message_not_found",
    );

    seed_agent_pair(&mut fixture, "wrong-kind");
    seed_steer_pair(&mut fixture, "wrong-kind", "wrong-kind-message");
    set_message_field(&mut fixture, "wrong-kind-message", "kind", "question");
    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "wrong-kind".to_owned(),
            message_id: "wrong-kind-message".to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "message_not_found",
    );

    seed_agent_pair(&mut fixture, "wrong-recipient");
    seed_steer_pair(&mut fixture, "wrong-recipient", "wrong-recipient-message");
    set_message_field(&mut fixture, "wrong-recipient-message", "toAgentId", "another-agent");
    assert_steering_refusal(
        &mut fixture,
        &SteeringRequest {
            agent_id: "wrong-recipient".to_owned(),
            message_id: "wrong-recipient-message".to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "message_not_found",
    );
}

#[test]
fn detach_mark_matches_source_and_is_idempotent() {
    let mut fixture = fixture();
    let owner = fixture.owner.clone();
    seed_agent_pair(&mut fixture, "detach-success");
    let request = DetachRequest {
        agent_id: "detach-success".to_owned(),
        updated_at: fixture_time(1).to_owned(),
        owner: fixture.owner.clone(),
    };

    let source_first = source_detach(&mut fixture, &request).unwrap();
    let native_first = native_detach(&fixture, &fixture.native_db, &request).unwrap();
    assert_eq!(source_first, native_first);
    assert_eq!(source_first["ok"], true);
    assert_eq!(source_first["agent"]["detached"], true);
    assert_eq!(source_first["agent"]["revision"], 2);
    let source_after_first = source_agent_rows(&mut fixture.source, &fixture.source_db, "detach-success");
    let native_after_first = native_agent_rows(&fixture.native_db, "detach-success");
    assert_eq!(source_after_first, native_after_first);

    assert_eq!(source_detach(&mut fixture, &request).unwrap(), source_first);
    assert_eq!(
        native_detach(&fixture, &fixture.native_db, &request).unwrap(),
        native_first
    );
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, "detach-success"),
        source_after_first
    );
    assert_eq!(
        native_agent_rows(&fixture.native_db, "detach-success"),
        native_after_first
    );
    assert_agent_cross_reads(&mut fixture, "detach-success");

    assert_detach_refusal(
        &mut fixture,
        &DetachRequest {
            agent_id: "missing-detach".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "agent_not_found",
    );

    seed_agent_pair(&mut fixture, "detach-owner-refusal");
    assert_detach_refusal(
        &mut fixture,
        &DetachRequest {
            agent_id: "detach-owner-refusal".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: MultiAgentRuntimeOwnerIdentity {
                session_id: "wrong-owner".into(),
                agent_id: None,
            },
        },
        "mutation_mismatch",
    );

    seed_agent_pair(&mut fixture, "detach-transition-refusal");
    set_agent_lifecycle(&mut fixture, "detach-transition-refusal", "completed");
    assert_detach_refusal(
        &mut fixture,
        &DetachRequest {
            agent_id: "detach-transition-refusal".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: owner.clone(),
        },
        "invalid_transition",
    );
}

fn install_retry_probes(fixture: &mut Fixture, cases: &[(&str, i64)]) {
    let setup = r#"
        CREATE TABLE fixture_update_attempts (
            agent_id TEXT PRIMARY KEY NOT NULL,
            attempts INTEGER NOT NULL,
            ignore_limit INTEGER NOT NULL
        );
        CREATE TRIGGER fixture_ignore_agent_update
        BEFORE UPDATE ON multi_agent_agents
        WHEN EXISTS (
            SELECT 1 FROM fixture_update_attempts
            WHERE agent_id = OLD.agent_id AND attempts < ignore_limit
        )
        BEGIN
            UPDATE fixture_update_attempts SET attempts = attempts + 1 WHERE agent_id = OLD.agent_id;
            SELECT RAISE(IGNORE);
        END;
    "#;
    let values = cases
        .iter()
        .map(|(agent_id, ignored_attempts)| format!("('{agent_id}', 0, {ignored_attempts})"))
        .collect::<Vec<_>>()
        .join(", ");
    let insert = format!("INSERT INTO fixture_update_attempts (agent_id, attempts, ignore_limit) VALUES {values}");
    let source_path = fixture.source_db.clone();
    let native_path = fixture.native_db_text.clone();
    source_exec(&mut fixture.source, &source_path, setup);
    source_exec(&mut fixture.source, &source_path, &insert);
    source_exec(&mut fixture.source, &native_path, setup);
    source_exec(&mut fixture.source, &native_path, &insert);
}

fn assert_retry_attempts(fixture: &mut Fixture, agent_id: &str, expected_attempts: i64) {
    let sql = "SELECT attempts FROM fixture_update_attempts WHERE agent_id = ?";
    let source = source_query_rows(&mut fixture.source, &fixture.source_db, sql, json!([agent_id]));
    let native = with_control_db(&fixture.native_db, |db| {
        let attempts = db.query_row(sql, [agent_id], |row| row.get::<_, i64>(0))?;
        Ok(attempts)
    })
    .unwrap();
    assert_eq!(source, vec![json!({"attempts": expected_attempts})]);
    assert_eq!(native, expected_attempts);
}

#[test]
fn steering_and_detach_cas_retries_match_the_source_attempt_limit() {
    let mut fixture = fixture();
    for agent_id in [
        "steer-retry-once",
        "steer-retry-exhaust",
        "detach-retry-once",
        "detach-retry-exhaust",
    ] {
        seed_agent_pair(&mut fixture, agent_id);
    }
    seed_steer_pair(&mut fixture, "steer-retry-once", "steer-retry-once-message");
    seed_steer_pair(&mut fixture, "steer-retry-exhaust", "steer-retry-exhaust-message");

    install_retry_probes(
        &mut fixture,
        &[
            ("steer-retry-once", 1),
            ("steer-retry-exhaust", 3),
            ("detach-retry-once", 1),
            ("detach-retry-exhaust", 3),
        ],
    );

    for (agent_id, message_id, expected_ok, attempts) in [
        ("steer-retry-once", "steer-retry-once-message", true, 1),
        ("steer-retry-exhaust", "steer-retry-exhaust-message", false, 3),
    ] {
        let request = SteeringRequest {
            agent_id: agent_id.to_owned(),
            message_id: message_id.to_owned(),
            requested_lifecycle: "running".to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: fixture.owner.clone(),
        };
        let source_result = source_steering(&mut fixture, &request).unwrap();
        let native_result = native_steering(&fixture, &fixture.native_db, &request).unwrap();
        assert_eq!(source_result, native_result);
        assert_eq!(source_result["ok"], expected_ok);
        if expected_ok {
            assert_eq!(source_result["agent"]["revision"], 2);
            assert!(source_message_rows(&mut fixture.source, &fixture.source_db, message_id).is_empty());
            assert!(native_message_rows(&fixture.native_db, message_id).is_empty());
        } else {
            assert_eq!(source_result["error"], "mutation_mismatch");
            assert_eq!(
                source_agent_rows(&mut fixture.source, &fixture.source_db, agent_id)[0]["data"],
                native_agent_rows(&fixture.native_db, agent_id)[0]["data"]
            );
            let source_rows = source_message_rows(&mut fixture.source, &fixture.source_db, message_id);
            let native_rows = native_message_rows(&fixture.native_db, message_id);
            assert_eq!(
                message_rows_without_update_time(&source_rows),
                message_rows_without_update_time(&native_rows)
            );
        }
        assert_retry_attempts(&mut fixture, agent_id, attempts);
    }

    for (agent_id, expected_ok, attempts) in [("detach-retry-once", true, 1), ("detach-retry-exhaust", false, 3)] {
        let request = DetachRequest {
            agent_id: agent_id.to_owned(),
            updated_at: fixture_time(1).to_owned(),
            owner: fixture.owner.clone(),
        };
        let source_result = source_detach(&mut fixture, &request).unwrap();
        let native_result = native_detach(&fixture, &fixture.native_db, &request).unwrap();
        assert_eq!(source_result, native_result);
        assert_eq!(source_result["ok"], expected_ok);
        if expected_ok {
            assert_eq!(source_result["agent"]["detached"], true);
            assert_eq!(source_result["agent"]["revision"], 2);
        } else {
            assert_eq!(source_result["error"], "mutation_mismatch");
            assert_eq!(
                source_agent_rows(&mut fixture.source, &fixture.source_db, agent_id)[0]["data"],
                native_agent_rows(&fixture.native_db, agent_id)[0]["data"]
            );
        }
        assert_retry_attempts(&mut fixture, agent_id, attempts);
    }
}

#[test]
fn steering_message_compare_failure_rolls_back_source_and_rust_state() {
    let mut fixture = fixture();
    seed_agent_pair(&mut fixture, "rollback-steer");
    seed_steer_pair(&mut fixture, "rollback-steer", "rollback-message");
    let trigger = format!(
        "CREATE TRIGGER fixture_steering_message_race AFTER UPDATE ON multi_agent_agents BEGIN UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.body', 'raced') WHERE session_path = '{SESSION_PATH}' AND message_id = 'rollback-message'; END"
    );
    source_exec(&mut fixture.source, &fixture.source_db.clone(), &trigger);
    source_exec(&mut fixture.source, &fixture.native_db_text.clone(), &trigger);
    let source_agent_before = source_agent_rows(&mut fixture.source, &fixture.source_db, "rollback-steer");
    let native_agent_before = native_agent_rows(&fixture.native_db, "rollback-steer");
    let source_message_before = source_message_rows(&mut fixture.source, &fixture.source_db, "rollback-message");
    let native_message_before = native_message_rows(&fixture.native_db, "rollback-message");

    let request = SteeringRequest {
        agent_id: "rollback-steer".to_owned(),
        message_id: "rollback-message".to_owned(),
        requested_lifecycle: "running".to_owned(),
        updated_at: fixture_time(1).to_owned(),
        owner: fixture.owner.clone(),
    };
    let source_error = source_steering(&mut fixture, &request).unwrap_err();
    let native_error = native_steering(&fixture, &fixture.native_db, &request).unwrap_err();
    assert_eq!(source_error, native_error);
    assert_eq!(
        source_error,
        format!("Steering message changed during delivery {SESSION_PATH}#rollback-message")
    );
    assert_eq!(
        source_agent_rows(&mut fixture.source, &fixture.source_db, "rollback-steer"),
        source_agent_before
    );
    assert_eq!(
        native_agent_rows(&fixture.native_db, "rollback-steer"),
        native_agent_before
    );
    assert_eq!(
        source_message_rows(&mut fixture.source, &fixture.source_db, "rollback-message"),
        source_message_before
    );
    assert_eq!(
        native_message_rows(&fixture.native_db, "rollback-message"),
        native_message_before
    );
}

fn source_take_all(source: &mut oracle::TsOracle, database_path: &str, recipient: &RuntimeMailboxAddress) -> Value {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "takeAll", "args": [database_path, recipient, 1]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    response["output"][0]["value"].clone()
}

fn native_runtime_message(database_path: &JsString, message_id: i64) -> Value {
    read_runtime_mailbox_message(database_path, message_id)
        .unwrap()
        .as_ref()
        .map(native_json)
        .unwrap_or(Value::Null)
}

fn normalize_delivery_fields(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "updatedAt" | "updated_at" | "claimedAt" | "claimantProcessIdentity"
                    )
                })
                .map(|(key, value)| (key.clone(), normalize_delivery_fields(value)))
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.iter().map(normalize_delivery_fields).collect()),
        _ => value.clone(),
    }
}

fn normalize_agent_rows(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let data: Value = serde_json::from_str(row["data"].as_str().unwrap()).unwrap();
            json!({"data": normalize_delivery_fields(&data)})
        })
        .collect()
}

fn normalized_claimed_message_bytes(row: &Value) -> String {
    let raw = row["data"].as_str().unwrap();
    let data: Value = serde_json::from_str(raw).unwrap();
    let mut normalized = raw.to_owned();
    for field in ["claimedAt", "updatedAt"] {
        normalized = normalized.replace(data[field].as_str().unwrap(), "<runtime-time>");
    }
    let claimant = serde_json::to_string(data["claimantProcessIdentity"].as_str().unwrap()).unwrap();
    normalized.replace(&claimant, "\"<runtime-instance>\"")
}

fn assert_claimed_message_row(row: &Value) {
    let data: Value = serde_json::from_str(row["data"].as_str().unwrap()).unwrap();
    assert_eq!(data["status"], "claimed");
    assert_eq!(data["claimedAt"], row["updated_at"]);
    assert_eq!(data["updatedAt"], row["updated_at"]);
    assert!(!data["claimantProcessIdentity"].as_str().unwrap().is_empty());
}

#[test]
fn owned_runtime_steering_delivery_matches_source_and_claims_the_message() {
    let mut fixture = fixture();
    seed_agent_pair(&mut fixture, "owned-steer");
    let source_id = seed_steer_pair(&mut fixture, "owned-steer", "owned-message");
    let recipient = RuntimeMailboxAddress {
        session_id: "owned-steer-session".into(),
        agent_id: Some("owned-steer".into()),
    };
    let source_registration = fixture.source.request(&json!({
        "id": 1,
        "steps": [{"op": "registerSelf", "args": [&fixture.source_db, &recipient, null]}]
    }));
    assert_eq!(source_registration["output"][0]["ok"], true, "{source_registration}");
    register_runtime_mailbox_listener(
        &fixture.native_db,
        &recipient,
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();

    let source_result = source_take_all(&mut fixture.source, &fixture.source_db.clone(), &recipient);
    let native_messages =
        take_runtime_mailbox_messages_for_delivery(&fixture.native_db, &recipient, |_| Ok(true), 1).unwrap();
    let native_result = native_json(&native_messages);
    assert_eq!(
        normalize_delivery_fields(&source_result),
        normalize_delivery_fields(&native_result)
    );
    assert_eq!(source_result[0]["status"], "claimed");
    assert_eq!(native_result[0]["status"], "claimed");
    assert_eq!(source_result[0]["id"], source_id);

    let source_stored_rows = source_message_rows(&mut fixture.source, &fixture.source_db, "owned-message");
    let native_stored_rows = native_message_rows(&fixture.native_db, "owned-message");
    assert_eq!(source_stored_rows.len(), 1);
    assert_eq!(native_stored_rows.len(), 1);
    assert_claimed_message_row(&source_stored_rows[0]);
    assert_claimed_message_row(&native_stored_rows[0]);
    assert_eq!(
        normalized_claimed_message_bytes(&source_stored_rows[0]),
        normalized_claimed_message_bytes(&native_stored_rows[0])
    );

    let source_agent_rows = source_agent_rows(&mut fixture.source, &fixture.source_db, "owned-steer");
    let native_agent_rows = native_agent_rows(&fixture.native_db, "owned-steer");
    assert_eq!(
        normalize_agent_rows(&source_agent_rows),
        normalize_agent_rows(&native_agent_rows)
    );
    let source_message = source_call(
        &mut fixture.source,
        "readRuntimeMailboxMessage",
        json!([fixture.source_db, source_id]),
    )
    .unwrap();
    let native_message = native_runtime_message(&fixture.native_db, source_id);
    assert_eq!(
        normalize_delivery_fields(&source_message),
        normalize_delivery_fields(&native_message)
    );
    assert_eq!(source_message["status"], "claimed");
    assert_agent_cross_reads(&mut fixture, "owned-steer");

    let source_reads_native = source_call(
        &mut fixture.source,
        "readRuntimeMailboxMessage",
        json!([fixture.native_db_text, source_id]),
    )
    .unwrap();
    let native_reads_source = native_runtime_message(&JsString::from(fixture.source_db.as_str()), source_id);
    assert_eq!(
        normalize_delivery_fields(&source_reads_native),
        normalize_delivery_fields(&native_reads_source)
    );
}
