use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::SteeringCheckpoint;
use pi_coding_agent::core::runtime_process::ProcessIdentity;
use pi_coding_agent::core::session_control_db::{
    CommitMultiAgentSteeringMutationInput, CommitMultiAgentSteeringMutationResult, MultiAgentRuntimeOwnerIdentity,
    RuntimeMailboxAddress, commit_multi_agent_steering_mutation, get_multi_agent_mailbox_message_status,
    get_runtime_process_instance_id, list_runtime_mailbox_messages, read_multi_agent_agent,
    upsert_multi_agent_mailbox_message, with_control_db,
};
use pi_js_compat::js_json::{self, JsString, JsValue};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

const SESSION_PATH: &str = "/steering-parity.jsonl";
const OWNER_SESSION: &str = "steering-supervisor";
const AGENT_SESSION: &str = "steering-child-session";
fn fixture_time(seconds_later: usize) -> &'static str {
    static TIMES: std::sync::LazyLock<[String; 2]> = std::sync::LazyLock::new(|| {
        let now = pi_js_compat::date::js_now_millis() as i64;
        [0, 1_000].map(|offset| pi_coding_agent::utils::iso_time::format_iso_millis(now + offset))
    });
    &TIMES[seconds_later]
}
const AGENT_QUERY: &str = "SELECT data, updated_at FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?";
const MESSAGE_QUERY: &str =
    "SELECT data, updated_at FROM multi_agent_mailbox_messages WHERE session_path = ? AND message_id = ?";
const COUNTER_QUERY: &str = "SELECT next_message_number FROM multi_agent_counters_v2 WHERE session_path = ?";

struct Fixture {
    _directory: tempfile::TempDir,
    source_path: String,
    native_path: JsString,
    native_path_text: String,
    source: oracle::TsOracle,
    source_identity: ProcessIdentity,
    native_identity: ProcessIdentity,
    owner: MultiAgentRuntimeOwnerIdentity,
    recipient: RuntimeMailboxAddress,
}

#[derive(Clone)]
struct SteeringRequest {
    agent_id: String,
    body: String,
    file_refs: Option<Value>,
    from_agent_id: String,
    from_user: Option<bool>,
    owner: MultiAgentRuntimeOwnerIdentity,
    recipient: RuntimeMailboxAddress,
    requested_lifecycle: String,
    target_checkpoint: Option<String>,
    thread_id: Option<String>,
    updated_at: String,
}

fn process_identity(value: &str) -> ProcessIdentity {
    js_json::from_value(&js_json::parse_lossless(value).unwrap()).unwrap()
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let source_path = directory.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path_text = directory.path().join("native.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(native_path_text.as_str());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: OWNER_SESSION.into(),
        agent_id: None,
    };
    let sender = RuntimeMailboxAddress {
        session_id: OWNER_SESSION.into(),
        agent_id: None,
    };
    let recipient = RuntimeMailboxAddress {
        session_id: AGENT_SESSION.into(),
        agent_id: Some("child".into()),
    };
    let sender_registration = source.request(&json!({
        "id": 1,
        "steps": [{"op": "registerSelf", "args": [&source_path, &sender, SESSION_PATH]}]
    }));
    assert_eq!(sender_registration["output"][0]["ok"], true, "{sender_registration}");
    let source_identity_text = sender_registration["output"][0]["value"].as_str().unwrap();
    let recipient_registration = source.request(&json!({
        "id": 1,
        "steps": [{"op": "registerSelf", "args": [&source_path, &recipient, null]}]
    }));
    assert_eq!(
        recipient_registration["output"][0]["ok"], true,
        "{recipient_registration}"
    );
    assert_eq!(recipient_registration["output"][0]["value"], source_identity_text);
    let source_identity = process_identity(source_identity_text);

    let native_identity = process_identity(get_runtime_process_instance_id().unwrap());
    register_native_listener(&native_path, &sender, Some(SESSION_PATH));
    register_native_listener(&native_path, &recipient, None);

    Fixture {
        _directory: directory,
        source_path,
        native_path,
        native_path_text,
        source,
        source_identity,
        native_identity,
        owner,
        recipient,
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

fn execute_both(fixture: &mut Fixture, sql: &str) {
    source_exec(&mut fixture.source, &fixture.source_path, sql);
    with_control_db(&fixture.native_path, |db| {
        db.execute_batch(sql)?;
        Ok(())
    })
    .unwrap();
}

fn register_source_listener(
    source: &mut oracle::TsOracle,
    database_path: &str,
    recipient: &RuntimeMailboxAddress,
    session_path: Option<&str>,
) {
    let session_path = session_path.map_or(Value::Null, |path| json!(path));
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "registerSelf", "args": [database_path, recipient, session_path]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
}

fn source_query_rows(source: &mut oracle::TsOracle, database_path: &str, sql: &str, params: Value) -> Vec<Value> {
    let response = source.request(&json!({
        "id": 1,
        "steps": [{"op": "fixtureSql", "args": [database_path, sql, params]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    response["output"][0]["value"].as_array().unwrap().clone()
}

fn register_native_listener(database_path: &JsString, recipient: &RuntimeMailboxAddress, session_path: Option<&str>) {
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        database_path,
        recipient,
        std::process::id(),
        session_path.map(JsString::from).as_ref(),
        Default::default(),
    )
    .unwrap();
}

fn agent_data() -> Value {
    json!({
        "id": "child",
        "parentId": "main",
        "displayName": "Steering target",
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": fixture_time(0),
        "updatedAt": fixture_time(0),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
        "transcript": {"sessionId": AGENT_SESSION},
        "customState": {"keep": [1, "two"]}
    })
}

fn seed_agent(
    source: &mut oracle::TsOracle,
    database_path: &str,
    process_identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Value {
    source_call(
        source,
        "createMultiAgentChildWithRuntimeOwnership",
        json!([database_path, {
            "sessionPath": SESSION_PATH,
            "agentId": "child",
            "processIdentity": process_identity,
            "owner": owner,
            "nowIso": fixture_time(0),
            "agent": agent_data()
        }]),
    )
    .unwrap()
}

fn seed_agent_pair(fixture: &mut Fixture) {
    let source_path = fixture.source_path.clone();
    let native_path = fixture.native_path_text.clone();
    let source = seed_agent(
        &mut fixture.source,
        &source_path,
        &fixture.source_identity,
        &fixture.owner,
    );
    let native = seed_agent(
        &mut fixture.source,
        &native_path,
        &fixture.native_identity,
        &fixture.owner,
    );
    assert_eq!(source["ok"], true);
    assert_eq!(native["ok"], true);
    assert_eq!(
        agent_rows(&mut fixture.source, &source_path),
        native_agent_rows(&fixture.native_path)
    );
}

fn default_request(fixture: &Fixture) -> SteeringRequest {
    SteeringRequest {
        agent_id: "child".to_owned(),
        body: "Review these files and resume after the tool result.".to_owned(),
        file_refs: None,
        from_agent_id: "supervisor".to_owned(),
        from_user: None,
        owner: fixture.owner.clone(),
        recipient: fixture.recipient.clone(),
        requested_lifecycle: "steering_pending".to_owned(),
        target_checkpoint: None,
        thread_id: None,
        updated_at: fixture_time(1).to_owned(),
    }
}

fn source_steering(fixture: &mut Fixture, request: &SteeringRequest) -> Result<Value, String> {
    let mut input = json!({
        "sessionPath": SESSION_PATH,
        "agentId": request.agent_id,
        "processIdentity": &fixture.source_identity,
        "owner": &request.owner,
        "requestedLifecycle": request.requested_lifecycle,
        "updatedAt": request.updated_at,
        "body": request.body,
        "fromAgentId": request.from_agent_id,
        "recipient": &request.recipient
    });
    if let Some(file_refs) = &request.file_refs {
        input["fileRefs"] = file_refs.clone();
    }
    if let Some(from_user) = request.from_user {
        input["fromUser"] = json!(from_user);
    }
    if let Some(checkpoint) = &request.target_checkpoint {
        input["targetCheckpoint"] = json!(checkpoint);
    }
    if let Some(thread_id) = &request.thread_id {
        input["threadId"] = json!(thread_id);
    }
    source_call(
        &mut fixture.source,
        "commitMultiAgentSteeringMutation",
        json!([fixture.source_path, input]),
    )
}

fn native_steering(fixture: &Fixture, request: &SteeringRequest) -> Result<Value, String> {
    let target_checkpoint = request.target_checkpoint.as_deref().map(|checkpoint| match checkpoint {
        "next_model_call" => SteeringCheckpoint::NextModelCall,
        "after_tool_result" => SteeringCheckpoint::AfterToolResult,
        "when_waiting" => SteeringCheckpoint::WhenWaiting,
        other => panic!("unsupported test checkpoint {other}"),
    });
    let input = CommitMultiAgentSteeringMutationInput {
        session_path: SESSION_PATH.into(),
        agent_id: request.agent_id.as_str().into(),
        process_identity: fixture.native_identity.clone(),
        owner: request.owner.clone(),
        requested_lifecycle: request.requested_lifecycle.clone(),
        updated_at: request.updated_at.clone(),
        body: request.body.as_str().into(),
        file_refs: request.file_refs.as_ref().map(|value| JsValue::from(value.clone())),
        from_agent_id: request.from_agent_id.as_str().into(),
        from_user: request.from_user,
        recipient: request.recipient.clone(),
        target_checkpoint,
        thread_id: request.thread_id.as_deref().map(JsString::from),
    };
    match commit_multi_agent_steering_mutation(&fixture.native_path, &input) {
        Ok(CommitMultiAgentSteeringMutationResult::Ok { agent, message }) => Ok(json!({
            "ok": true,
            "agent": js_json::to_value(agent.as_ref()).unwrap(),
            "message": js_json::to_value(message.as_ref()).unwrap()
        })),
        Ok(CommitMultiAgentSteeringMutationResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn agent_rows(source: &mut oracle::TsOracle, database_path: &str) -> Vec<Value> {
    source_query_rows(source, database_path, AGENT_QUERY, json!([SESSION_PATH, "child"]))
}

fn native_agent_rows(database_path: &JsString) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let row = db
            .query_row(AGENT_QUERY, [SESSION_PATH, "child"], |row| {
                Ok(json!({"data": row.get::<_, String>(0)?, "updated_at": row.get::<_, String>(1)?}))
            })
            .optional()?;
        Ok(row.into_iter().collect::<Vec<_>>())
    })
    .unwrap()
}

fn message_rows(source: &mut oracle::TsOracle, database_path: &str, message_id: &str) -> Vec<Value> {
    source_query_rows(source, database_path, MESSAGE_QUERY, json!([SESSION_PATH, message_id]))
}

fn native_message_rows(database_path: &JsString, message_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let row = db
            .query_row(MESSAGE_QUERY, [SESSION_PATH, message_id], |row| {
                Ok(json!({"data": row.get::<_, String>(0)?, "updated_at": row.get::<_, String>(1)?}))
            })
            .optional()?;
        Ok(row.into_iter().collect::<Vec<_>>())
    })
    .unwrap()
}

fn counter_rows(source: &mut oracle::TsOracle, database_path: &str) -> Vec<Value> {
    source_query_rows(source, database_path, COUNTER_QUERY, json!([SESSION_PATH]))
}

fn native_counter_rows(database_path: &JsString) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let row = db
            .query_row(COUNTER_QUERY, [SESSION_PATH], |row| {
                Ok(json!({"next_message_number": row.get::<_, i64>(0)?}))
            })
            .optional()?;
        Ok(row.into_iter().collect::<Vec<_>>())
    })
    .unwrap()
}

fn native_agent_value(database_path: &JsString) -> Value {
    let agent = read_multi_agent_agent(database_path, SESSION_PATH, JsString::from("child"))
        .unwrap()
        .unwrap();
    js_json::to_value(&agent).unwrap().to_serde().unwrap()
}

fn assert_cross_reads(fixture: &mut Fixture, message_id: &str) {
    let source_native_agent = source_call(
        &mut fixture.source,
        "readMultiAgentAgent",
        json!([fixture.native_path_text, SESSION_PATH, "child"]),
    )
    .unwrap();
    assert_eq!(native_agent_value(&fixture.native_path), source_native_agent);

    let source_native_message = source_call(
        &mut fixture.source,
        "getMultiAgentMailboxMessageStatus",
        json!([fixture.native_path_text, SESSION_PATH, message_id]),
    )
    .unwrap();
    let native_source_message = get_multi_agent_mailbox_message_status(
        JsString::from(fixture.source_path.as_str()),
        SESSION_PATH,
        &JsString::from(message_id),
    )
    .unwrap()
    .map(|message| Value::String(message.to_utf8().unwrap()))
    .unwrap();
    assert_eq!(native_source_message, source_native_message);

    let source_runtime_from_native = source_call(
        &mut fixture.source,
        "listRuntimeMailboxMessages",
        json!([&fixture.native_path_text]),
    )
    .unwrap();
    let native_runtime_from_source =
        list_runtime_mailbox_messages(JsString::from(fixture.source_path.as_str())).unwrap();
    assert_eq!(
        source_runtime_from_native,
        js_json::to_value(&native_runtime_from_source)
            .unwrap()
            .to_serde()
            .unwrap()
    );
}

fn assert_refusal_matches_source(fixture: &mut Fixture, request: &SteeringRequest, error: &str) {
    let source_before = agent_rows(&mut fixture.source, &fixture.source_path);
    let native_before = native_agent_rows(&fixture.native_path);
    let source_counter_before = counter_rows(&mut fixture.source, &fixture.source_path);
    let native_counter_before = native_counter_rows(&fixture.native_path);
    assert_eq!(source_before, native_before);
    assert_eq!(source_counter_before, native_counter_before);
    let source_result = source_steering(fixture, request).unwrap();
    let native_result = native_steering(fixture, request).unwrap();
    let expected = json!({"ok": false, "error": error});
    assert_eq!(source_result, expected);
    assert_eq!(native_result, expected);
    assert_eq!(agent_rows(&mut fixture.source, &fixture.source_path), source_before);
    assert_eq!(native_agent_rows(&fixture.native_path), native_before);
    assert_eq!(
        counter_rows(&mut fixture.source, &fixture.source_path),
        source_counter_before
    );
    assert_eq!(native_counter_rows(&fixture.native_path), native_counter_before);
    assert!(message_rows(&mut fixture.source, &fixture.source_path, "message_1").is_empty());
    assert!(native_message_rows(&fixture.native_path, "message_1").is_empty());
}

#[test]
fn steering_mutation_persists_source_equivalent_optional_message_fields() {
    let mut fixture = fixture();
    seed_agent_pair(&mut fixture);
    let request = SteeringRequest {
        file_refs: Some(json!([
            {"path": "/fixture/src/main.rs", "label": "Implementation"},
            {"path": "/fixture/tests/steering.rs"}
        ])),
        target_checkpoint: Some("after_tool_result".to_owned()),
        thread_id: Some("review-thread-7".to_owned()),
        from_user: Some(true),
        ..default_request(&fixture)
    };

    let source_result = source_steering(&mut fixture, &request).unwrap();
    let native_result = native_steering(&fixture, &request).unwrap();
    assert_eq!(source_result, native_result);
    assert_eq!(source_result["ok"], true);
    assert_eq!(source_result["agent"]["lifecycle"], "steering_pending");
    assert_eq!(source_result["agent"]["revision"], 2);
    assert_eq!(source_result["message"]["id"], "message_1");
    assert_eq!(source_result["message"]["body"], request.body);
    assert_eq!(source_result["message"]["fromAgentId"], "supervisor");
    assert_eq!(source_result["message"]["fromUser"], true);
    assert_eq!(source_result["message"]["toAgentId"], "child");
    assert_eq!(
        &source_result["message"]["fileRefs"],
        request.file_refs.as_ref().unwrap()
    );
    assert_eq!(source_result["message"]["targetCheckpoint"], "after_tool_result");
    assert_eq!(source_result["message"]["threadId"], "review-thread-7");

    let source_agent_rows = agent_rows(&mut fixture.source, &fixture.source_path);
    let native_agent_rows = native_agent_rows(&fixture.native_path);
    assert_eq!(source_agent_rows, native_agent_rows);
    let source_message_rows = message_rows(&mut fixture.source, &fixture.source_path, "message_1");
    let native_message_rows = native_message_rows(&fixture.native_path, "message_1");
    assert_eq!(source_message_rows, native_message_rows);
    assert_eq!(source_message_rows.len(), 1);
    let stored_message: Value = serde_json::from_str(source_message_rows[0]["data"].as_str().unwrap()).unwrap();
    assert_eq!(&stored_message["fileRefs"], request.file_refs.as_ref().unwrap());
    assert_eq!(stored_message["targetCheckpoint"], "after_tool_result");
    assert_eq!(stored_message["threadId"], "review-thread-7");
    assert_eq!(stored_message["fromUser"], true);
    assert_eq!(stored_message["id"], "message_1");
    assert_eq!(source_message_rows[0]["updated_at"], fixture_time(1));

    let source_counter = source_query_rows(
        &mut fixture.source,
        &fixture.source_path,
        COUNTER_QUERY,
        json!([SESSION_PATH]),
    );
    let native_counter = with_control_db(&fixture.native_path, |db| {
        Ok(db.query_row(COUNTER_QUERY, [SESSION_PATH], |row| row.get::<_, i64>(0))?)
    })
    .unwrap();
    assert_eq!(source_counter, vec![json!({"next_message_number": 2})]);
    assert_eq!(native_counter, 2);
    assert_cross_reads(&mut fixture, "message_1");
}

#[test]
fn persisted_from_user_marker_rejects_non_true_values_like_frozen_source() {
    let mut fixture = fixture();
    let payload = json!({
        "id": "invalid-user-marker",
        "fromAgentId": "supervisor",
        "toAgentId": "child",
        "kind": "steer",
        "status": "pending",
        "body": "typed text",
        "fromUser": false
    });
    let source_result = source_call(
        &mut fixture.source,
        "upsertMultiAgentMailboxMessage",
        json!([&fixture.source_path, SESSION_PATH, "invalid-user-marker", &payload]),
    );
    let native_result = upsert_multi_agent_mailbox_message(
        &fixture.native_path,
        SESSION_PATH,
        JsString::from("invalid-user-marker"),
        &JsValue::from(payload),
    );

    let source_error = source_result.expect_err("frozen source rejects a false marker");
    let native_error = native_result.expect_err("Rust rejects a false marker");
    assert_eq!(native_error.message().to_utf8().unwrap(), source_error);
    assert!(message_rows(&mut fixture.source, &fixture.source_path, "invalid-user-marker").is_empty());
    assert!(native_message_rows(&fixture.native_path, "invalid-user-marker").is_empty());
}

#[test]
fn steering_mutation_refusals_match_source_and_preserve_state() {
    let mut fixture = fixture();
    seed_agent_pair(&mut fixture);
    let sender = RuntimeMailboxAddress {
        session_id: OWNER_SESSION.into(),
        agent_id: None,
    };
    let wrong_pid = fixture
        .source_identity
        .pid
        .max(fixture.native_identity.pid)
        .saturating_add(1);

    let mut request = default_request(&fixture);
    request.agent_id = "missing-agent".to_owned();
    assert_refusal_matches_source(&mut fixture, &request, "agent_not_found");

    let mut request = default_request(&fixture);
    request.requested_lifecycle = "running".to_owned();
    assert_refusal_matches_source(&mut fixture, &request, "invalid_transition");

    let mut request = default_request(&fixture);
    request.from_agent_id = "forged-sender".to_owned();
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");

    assert_sender_identity_refusals(&mut fixture, &sender, wrong_pid);
    let wrong_recipient_agent = RuntimeMailboxAddress {
        session_id: AGENT_SESSION.into(),
        agent_id: Some("other-child".into()),
    };
    register_source_listener(&mut fixture.source, &fixture.source_path, &wrong_recipient_agent, None);
    register_native_listener(&fixture.native_path, &wrong_recipient_agent, None);
    let mut request = default_request(&fixture);
    request.recipient = wrong_recipient_agent;
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");

    let wrong_recipient_session = RuntimeMailboxAddress {
        session_id: "other-child-session".into(),
        agent_id: Some("child".into()),
    };
    register_source_listener(
        &mut fixture.source,
        &fixture.source_path,
        &wrong_recipient_session,
        None,
    );
    register_native_listener(&fixture.native_path, &wrong_recipient_session, None);
    let mut request = default_request(&fixture);
    request.recipient = wrong_recipient_session;
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");

    let sql = format!(
        "UPDATE runtime_mailbox_listeners SET pid = {wrong_pid} WHERE recipient_session_id = '{AGENT_SESSION}' AND recipient_agent_id_key = 'child'"
    );
    execute_both(&mut fixture, &sql);
    let request = default_request(&fixture);
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");
    register_source_listener(&mut fixture.source, &fixture.source_path, &fixture.recipient, None);
    register_native_listener(&fixture.native_path, &fixture.recipient, None);

    execute_both(
        &mut fixture,
        "DELETE FROM runtime_mailbox_listeners WHERE recipient_session_id = 'steering-child-session' AND recipient_agent_id_key = 'child'",
    );
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");
    register_source_listener(&mut fixture.source, &fixture.source_path, &fixture.recipient, None);
    register_native_listener(&fixture.native_path, &fixture.recipient, None);

    execute_both(
        &mut fixture,
        "UPDATE multi_agent_agents SET data = json_set(data, '$.parentId', 'other-parent') WHERE session_path = '/steering-parity.jsonl' AND agent_id = 'child'",
    );
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");

    execute_both(
        &mut fixture,
        "DELETE FROM runtime_mailbox_listeners WHERE recipient_session_id = 'steering-supervisor' AND recipient_agent_id_key = ''",
    );
    assert_refusal_matches_source(&mut fixture, &request, "mutation_mismatch");
}

fn assert_sender_identity_refusals(fixture: &mut Fixture, sender: &RuntimeMailboxAddress, wrong_pid: u32) {
    let wrong_owner_sender = RuntimeMailboxAddress {
        session_id: "wrong-owner".into(),
        agent_id: None,
    };
    register_source_listener(
        &mut fixture.source,
        &fixture.source_path,
        &wrong_owner_sender,
        Some(SESSION_PATH),
    );
    register_native_listener(&fixture.native_path, &wrong_owner_sender, Some(SESSION_PATH));
    let mut request = default_request(fixture);
    request.owner.session_id = "wrong-owner".into();
    assert_refusal_matches_source(fixture, &request, "mutation_mismatch");

    execute_both(
        fixture,
        "UPDATE runtime_mailbox_listeners SET session_path = '/untrusted-session.jsonl' WHERE recipient_session_id = 'steering-supervisor' AND recipient_agent_id_key = ''",
    );
    let request = default_request(fixture);
    assert_refusal_matches_source(fixture, &request, "mutation_mismatch");
    register_source_listener(&mut fixture.source, &fixture.source_path, sender, Some(SESSION_PATH));
    register_native_listener(&fixture.native_path, sender, Some(SESSION_PATH));

    let sql = format!(
        "UPDATE runtime_mailbox_listeners SET pid = {wrong_pid} WHERE recipient_session_id = '{OWNER_SESSION}' AND recipient_agent_id_key = ''"
    );
    execute_both(fixture, &sql);
    assert_refusal_matches_source(fixture, &request, "mutation_mismatch");
    register_source_listener(&mut fixture.source, &fixture.source_path, sender, Some(SESSION_PATH));
    register_native_listener(&fixture.native_path, sender, Some(SESSION_PATH));

    execute_both(
        fixture,
        "UPDATE runtime_mailbox_listeners SET runtime_instance_id = 'not-this-runtime' WHERE recipient_session_id = 'steering-supervisor' AND recipient_agent_id_key = ''",
    );
    assert_refusal_matches_source(fixture, &request, "mutation_mismatch");
    register_source_listener(&mut fixture.source, &fixture.source_path, sender, Some(SESSION_PATH));
    register_native_listener(&fixture.native_path, sender, Some(SESSION_PATH));
}

fn install_update_probe(fixture: &mut Fixture, ignored_attempts: i64) {
    let sql = format!(
        "CREATE TABLE fixture_update_attempts (attempts INTEGER NOT NULL, ignore_limit INTEGER NOT NULL); INSERT INTO fixture_update_attempts VALUES (0, {ignored_attempts}); CREATE TRIGGER fixture_ignore_steering BEFORE UPDATE ON multi_agent_agents WHEN OLD.agent_id = 'child' AND (SELECT attempts < ignore_limit FROM fixture_update_attempts) BEGIN UPDATE fixture_update_attempts SET attempts = attempts + 1; SELECT RAISE(IGNORE); END"
    );
    source_exec(&mut fixture.source, &fixture.source_path, &sql);
    with_control_db(&fixture.native_path, |db| {
        db.execute_batch(&sql)?;
        Ok(())
    })
    .unwrap();
}

fn update_attempts(fixture: &mut Fixture) -> (i64, i64) {
    let source = source_query_rows(
        &mut fixture.source,
        &fixture.source_path,
        "SELECT attempts FROM fixture_update_attempts",
        json!([]),
    );
    let native = with_control_db(&fixture.native_path, |db| {
        db.query_row("SELECT attempts FROM fixture_update_attempts", [], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(Into::into)
    })
    .unwrap();
    (source[0]["attempts"].as_i64().unwrap(), native)
}

#[test]
fn steering_mutation_retries_one_compare_failure_and_stops_after_three() {
    for (ignored_attempts, expected_ok) in [(1, true), (3, false)] {
        let mut fixture = fixture();
        seed_agent_pair(&mut fixture);
        install_update_probe(&mut fixture, ignored_attempts);
        let request = default_request(&fixture);
        let source_result = source_steering(&mut fixture, &request).unwrap();
        let native_result = native_steering(&fixture, &request).unwrap();
        assert_eq!(source_result, native_result);
        assert_eq!(source_result["ok"], expected_ok);
        assert_eq!(update_attempts(&mut fixture), (ignored_attempts, ignored_attempts));
        if expected_ok {
            assert_eq!(source_result["agent"]["revision"], 2);
            assert_eq!(source_result["message"]["id"], "message_1");
            assert_eq!(
                message_rows(&mut fixture.source, &fixture.source_path, "message_1").len(),
                1
            );
            assert_eq!(native_message_rows(&fixture.native_path, "message_1").len(), 1);
            assert_cross_reads(&mut fixture, "message_1");
        } else {
            assert_eq!(source_result["error"], "mutation_mismatch");
            assert_eq!(
                agent_rows(&mut fixture.source, &fixture.source_path),
                native_agent_rows(&fixture.native_path)
            );
            assert!(counter_rows(&mut fixture.source, &fixture.source_path).is_empty());
            assert!(native_counter_rows(&fixture.native_path).is_empty());
            assert!(message_rows(&mut fixture.source, &fixture.source_path, "message_1").is_empty());
            assert!(native_message_rows(&fixture.native_path, "message_1").is_empty());
        }
    }
}
