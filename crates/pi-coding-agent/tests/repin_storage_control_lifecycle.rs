use super::repin_storage_history as oracle;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    AgentDetails, CommitMultiAgentLifecycleMutationInput, CommitMultiAgentLifecycleMutationResult,
    CommitMultiAgentTerminalMutationInput, CommitMultiAgentTerminalMutationResult,
    CreateMultiAgentChildWithRuntimeOwnershipInput, CreateMultiAgentChildWithRuntimeOwnershipResult,
    DetachedCancellation, MultiAgentRuntimeOwnerIdentity, commit_multi_agent_lifecycle_mutation,
    commit_multi_agent_terminal_mutation, create_multi_agent_child_with_runtime_ownership, read_multi_agent_agent,
    with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::{Value, json};

const SESSION_PATH: &str = "/lifecycle.jsonl";
fn fixture_time(seconds_later: usize) -> &'static str {
    static TIMES: std::sync::LazyLock<[String; 4]> = std::sync::LazyLock::new(|| {
        let now = pi_js_compat::date::js_now_millis() as i64;
        [0, 1_000, 2_000, 3_000].map(|offset| pi_coding_agent::utils::iso_time::format_iso_millis(now + offset))
    });
    &TIMES[seconds_later]
}
const OUTBOX_QUERY: &str = r#"
    SELECT session_path, agent_id, terminal_revision, event_kind, status,
           claim_id, claimed_at, delivered_at, attempt_count, last_error, updated_at
    FROM multi_agent_terminal_outbox
    WHERE session_path = ? AND agent_id = ?
    ORDER BY rowid
"#;
const MAILBOX_QUERY: &str = r#"
    SELECT session_path, message_id, data, updated_at
    FROM multi_agent_mailbox_messages
    WHERE session_path = ? AND message_id LIKE ?
    ORDER BY rowid
"#;

fn owner() -> MultiAgentRuntimeOwnerIdentity {
    MultiAgentRuntimeOwnerIdentity {
        session_id: "lifecycle-owner".into(),
        agent_id: None,
    }
}

fn agent_data(agent_id: &str, parent_id: &str) -> Value {
    json!({
        "id": agent_id,
        "parentId": parent_id,
        "displayName": format!("{agent_id} fixture"),
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": fixture_time(0),
        "updatedAt": fixture_time(0),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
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
    serde_json::from_value(response["output"][0]["value"].clone()).unwrap()
}

fn source_agent_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    source_query_rows(
        source,
        database_path,
        "SELECT data, updated_at FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?",
        json!([SESSION_PATH, agent_id]),
    )
}

fn native_agent_rows(database_path: &JsString, agent_id: &str) -> Vec<Value> {
    with_control_db(database_path, |db| {
        let mut statement =
            db.prepare("SELECT data, updated_at FROM multi_agent_agents WHERE session_path = ? AND agent_id = ?")?;
        let rows = statement
            .query_map([SESSION_PATH, agent_id], |row| {
                Ok(json!({
                    "data": row.get::<_, String>(0)?,
                    "updated_at": row.get::<_, String>(1)?
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .unwrap()
}

fn source_agent_data(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> String {
    source_agent_rows(source, database_path, agent_id)[0]["data"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn native_agent_data(database_path: &JsString, agent_id: &str) -> String {
    native_agent_rows(database_path, agent_id)[0]["data"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn source_outbox_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    source_query_rows(source, database_path, OUTBOX_QUERY, json!([SESSION_PATH, agent_id]))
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

fn source_mailbox_rows(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str) -> Vec<Value> {
    source_query_rows(
        source,
        database_path,
        MAILBOX_QUERY,
        json!([SESSION_PATH, format!("detached-cancel:{agent_id}:%")]),
    )
}

fn native_mailbox_rows(database_path: &JsString, agent_id: &str) -> Vec<Value> {
    let pattern = format!("detached-cancel:{agent_id}:%");
    with_control_db(database_path, |db| {
        let mut statement = db.prepare(MAILBOX_QUERY)?;
        let rows = statement
            .query_map([SESSION_PATH, pattern.as_str()], |row| {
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

fn native_agent(database_path: &JsString, agent_id: &str) -> Value {
    serde_json::to_value(
        read_multi_agent_agent(database_path, SESSION_PATH, JsString::from(agent_id))
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

fn source_create_child(
    source: &mut oracle::TsOracle,
    database_path: &str,
    agent: &Value,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Result<Value, String> {
    source_call(
        source,
        "createMultiAgentChildWithRuntimeOwnership",
        json!([database_path, {
            "sessionPath": SESSION_PATH,
            "agentId": agent["id"],
            "agent": agent,
            "nowIso": fixture_time(0),
            "processIdentity": identity,
            "owner": owner
        }]),
    )
}

fn native_create_child(
    database_path: &JsString,
    agent: &Value,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) -> Result<Value, String> {
    let agent_snapshot = from_value(&JsValue::from(agent.clone())).unwrap();
    match create_multi_agent_child_with_runtime_ownership(
        database_path,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: SESSION_PATH.into(),
            agent_id: agent["id"].as_str().unwrap().into(),
            process_identity: identity.clone(),
            owner: owner.clone(),
            now_iso: fixture_time(0).to_owned(),
            agent: agent_snapshot,
        },
    ) {
        Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership }) => Ok(json!({
            "ok": true,
            "agent": serde_json::to_value(agent.as_ref()).unwrap(),
            "ownership": serde_json::to_value(ownership.as_ref()).unwrap()
        })),
        Ok(CreateMultiAgentChildWithRuntimeOwnershipResult::Err { error }) => {
            Ok(json!({"ok": false, "error": error.as_str()}))
        }
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn seed_pair(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    agent_id: &str,
    parent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) {
    let agent = agent_data(agent_id, parent_id);
    let source_result = source_create_child(source, source_path, &agent, identity, owner);
    let native_result = native_create_child(native_path, &agent, identity, owner);
    assert_eq!(source_result, native_result, "create {agent_id}");
    assert_eq!(source_result.as_ref().unwrap()["ok"], true, "create {agent_id}");
}

#[derive(Clone, Copy)]
struct CancellationSpec<'a> {
    output_label: &'a str,
    reason: Option<&'a str>,
    suppress_terminal_notification: Option<bool>,
}

#[derive(Clone, Copy)]
struct LifecycleMutation<'a> {
    requested_lifecycle: &'a str,
    updated_at: &'a str,
    cancellation: Option<CancellationSpec<'a>>,
}

fn lifecycle_mutation<'a>(
    requested_lifecycle: &'a str,
    updated_at: &'a str,
    cancellation: Option<CancellationSpec<'a>>,
) -> LifecycleMutation<'a> {
    LifecycleMutation {
        requested_lifecycle,
        updated_at,
        cancellation,
    }
}

fn source_lifecycle(
    source: &mut oracle::TsOracle,
    database_path: &str,
    agent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    mutation: &LifecycleMutation<'_>,
) -> Result<Value, String> {
    let mut input = json!({
        "sessionPath": SESSION_PATH,
        "agentId": agent_id,
        "processIdentity": identity,
        "owner": owner,
        "requestedLifecycle": mutation.requested_lifecycle,
        "updatedAt": mutation.updated_at
    });
    if let Some(cancellation) = mutation.cancellation {
        input["detachedCancellation"] = source_cancellation(cancellation);
    }
    source_call(
        source,
        "commitMultiAgentLifecycleMutation",
        json!([database_path, input]),
    )
}

fn native_lifecycle(
    database_path: &JsString,
    agent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    mutation: &LifecycleMutation<'_>,
) -> Result<Value, String> {
    match commit_multi_agent_lifecycle_mutation(
        database_path,
        &CommitMultiAgentLifecycleMutationInput {
            session_path: SESSION_PATH.into(),
            agent_id: agent_id.into(),
            process_identity: identity.clone(),
            owner: owner.clone(),
            requested_lifecycle: mutation.requested_lifecycle.to_owned(),
            updated_at: mutation.updated_at.to_owned(),
            detached_cancellation: mutation.cancellation.map(native_cancellation),
        },
    ) {
        Ok(CommitMultiAgentLifecycleMutationResult::Ok { agent }) => {
            let agent = JsValue::Object(agent);
            let agent: Value = serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&agent)).unwrap();
            Ok(json!({"ok": true, "agent": agent}))
        }
        Ok(CommitMultiAgentLifecycleMutationResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

#[derive(Clone)]
struct TerminalDetails {
    error: Option<Value>,
    result: Option<Value>,
}

#[derive(Clone)]
struct TerminalMutation<'a> {
    terminal_lifecycle: &'a str,
    event_kind: &'a str,
    updated_at: &'a str,
    details: Option<TerminalDetails>,
}

fn terminal_mutation<'a>(
    terminal_lifecycle: &'a str,
    event_kind: &'a str,
    updated_at: &'a str,
    details: Option<TerminalDetails>,
) -> TerminalMutation<'a> {
    TerminalMutation {
        terminal_lifecycle,
        event_kind,
        updated_at,
        details,
    }
}

fn source_terminal(
    source: &mut oracle::TsOracle,
    database_path: &str,
    agent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    mutation: &TerminalMutation<'_>,
) -> Result<Value, String> {
    let mut input = json!({
        "sessionPath": SESSION_PATH,
        "agentId": agent_id,
        "processIdentity": identity,
        "owner": owner,
        "terminalLifecycle": mutation.terminal_lifecycle,
        "eventKind": mutation.event_kind,
        "updatedAt": mutation.updated_at
    });
    if let Some(details) = &mutation.details {
        input["agentDetails"] = source_terminal_details(details);
    }
    source_call(
        source,
        "commitMultiAgentTerminalMutation",
        json!([database_path, input]),
    )
}

fn native_terminal(
    database_path: &JsString,
    agent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    mutation: &TerminalMutation<'_>,
) -> Result<Value, String> {
    match commit_multi_agent_terminal_mutation(
        database_path,
        &CommitMultiAgentTerminalMutationInput {
            session_path: SESSION_PATH.into(),
            agent_id: agent_id.into(),
            process_identity: identity.clone(),
            owner: owner.clone(),
            terminal_lifecycle: mutation.terminal_lifecycle.to_owned(),
            event_kind: mutation.event_kind.to_owned(),
            agent_details: native_terminal_details(mutation.details.as_ref()),
            updated_at: mutation.updated_at.to_owned(),
        },
    ) {
        Ok(CommitMultiAgentTerminalMutationResult::Ok { terminal_revision }) => {
            Ok(json!({"ok": true, "terminalRevision": terminal_revision}))
        }
        Ok(CommitMultiAgentTerminalMutationResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Err(error) => Err(error.message().to_utf8().unwrap()),
    }
}

fn source_update_lifecycle(source: &mut oracle::TsOracle, database_path: &str, agent_id: &str, lifecycle: &str) {
    let sql = format!(
        "UPDATE multi_agent_agents SET data=json_set(data,'$.lifecycle','{lifecycle}') WHERE session_path='{SESSION_PATH}' AND agent_id='{agent_id}'"
    );
    source_exec(source, database_path, &sql);
}

fn native_update_lifecycle(database_path: &JsString, agent_id: &str, lifecycle: &str) {
    with_control_db(database_path, |db| {
        db.execute(
            "UPDATE multi_agent_agents SET data=json_set(data,'$.lifecycle',?) WHERE session_path=? AND agent_id=?",
            [lifecycle, SESSION_PATH, agent_id],
        )?;
        Ok(())
    })
    .unwrap();
}

fn assert_agent_cross_reads(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    native_path_text: &str,
    agent_id: &str,
) {
    let source_reads_source = source_call(
        source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(
        native_agent(&JsString::from(source_path), agent_id),
        source_reads_source
    );
    let source_reads_native = source_call(
        source,
        "readMultiAgentAgent",
        json!([native_path_text, SESSION_PATH, agent_id]),
    )
    .unwrap();
    assert_eq!(native_agent(native_path, agent_id), source_reads_native);
}

fn expected_outbox(agent_id: &str, terminal_revision: i64, event_kind: &str, updated_at: &str) -> Vec<Value> {
    vec![json!({
        "session_path": SESSION_PATH,
        "agent_id": agent_id,
        "terminal_revision": terminal_revision,
        "event_kind": event_kind,
        "status": "pending",
        "claim_id": null,
        "claimed_at": null,
        "delivered_at": null,
        "attempt_count": 0,
        "last_error": null,
        "updated_at": updated_at
    })]
}

fn assert_outbox_cross_reads(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    native_path_text: &str,
    agent_id: &str,
    expected: &[Value],
) {
    assert_eq!(source_outbox_rows(source, source_path, agent_id), expected);
    assert_eq!(native_outbox_rows(native_path, agent_id), expected);
    assert_eq!(source_outbox_rows(source, native_path_text, agent_id), expected);
    assert_eq!(native_outbox_rows(&JsString::from(source_path), agent_id), expected);
}

fn source_cancellation(spec: CancellationSpec<'_>) -> Value {
    let mut cancellation = json!({"outputLabel": spec.output_label});
    if let Some(reason) = spec.reason {
        cancellation["reason"] = json!(reason);
    }
    if let Some(suppress) = spec.suppress_terminal_notification {
        cancellation["suppressTerminalNotification"] = json!(suppress);
    }
    cancellation
}

fn native_cancellation(spec: CancellationSpec<'_>) -> DetachedCancellation {
    DetachedCancellation {
        output_label: spec.output_label.into(),
        reason: spec.reason.map(JsString::from),
        suppress_terminal_notification: spec.suppress_terminal_notification,
    }
}

fn source_terminal_details(details: &TerminalDetails) -> Value {
    let mut value = serde_json::Map::new();
    if let Some(error) = &details.error {
        value.insert("error".to_owned(), error.clone());
    }
    if let Some(result) = &details.result {
        value.insert("result".to_owned(), result.clone());
    }
    Value::Object(value)
}

fn native_terminal_details(details: Option<&TerminalDetails>) -> AgentDetails {
    let Some(details) = details else {
        return AgentDetails::default();
    };
    AgentDetails {
        error: details.error.as_ref().map(|value| JsValue::from(value.clone())),
        result: details.result.as_ref().map(|value| JsValue::from(value.clone())),
    }
}

fn lifecycle_transition_allowed(current: &str, requested: &str) -> bool {
    const ALLOWED: &[(&str, &str)] = &[
        ("running", "waiting_for_input"),
        ("running", "steering_pending"),
        ("running", "cancelling"),
        ("running", "completed"),
        ("running", "failed"),
        ("running", "aborted"),
        ("waiting_for_input", "running"),
        ("waiting_for_input", "steering_pending"),
        ("waiting_for_input", "cancelling"),
        ("waiting_for_input", "completed"),
        ("waiting_for_input", "aborted"),
        ("steering_pending", "running"),
        ("steering_pending", "cancelling"),
        ("steering_pending", "failed"),
        ("steering_pending", "aborted"),
        ("cancelling", "failed"),
        ("cancelling", "aborted"),
    ];
    current == requested || ALLOWED.contains(&(current, requested))
}

fn terminal_transition_allowed(current: &str, requested: &str) -> bool {
    if requested == "completed" {
        matches!(current, "running" | "waiting_for_input")
    } else {
        matches!(
            current,
            "running" | "waiting_for_input" | "steering_pending" | "cancelling"
        )
    }
}

#[test]
fn lifecycle_transition_matrix_matches_source_for_all_states() {
    const STATES: [&str; 8] = [
        "running",
        "waiting_for_input",
        "steering_pending",
        "cancelling",
        "completed",
        "failed",
        "aborted",
        "future_state",
    ];
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let native_path_text = native_path.to_utf8().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();

    for (current_index, current) in STATES.iter().enumerate() {
        for (requested_index, requested) in STATES.iter().enumerate() {
            let agent_id = format!("lifecycle-{current_index}-{requested_index}");
            seed_pair(
                &mut source,
                &source_path,
                &native_path,
                &agent_id,
                "main",
                &identity,
                &owner,
            );
            source_update_lifecycle(&mut source, &source_path, &agent_id, current);
            native_update_lifecycle(&native_path, &agent_id, current);
            let before_source = source_agent_rows(&mut source, &source_path, &agent_id);
            let before_native = native_agent_rows(&native_path, &agent_id);
            assert_eq!(before_source, before_native, "initial {current} state");

            let mutation = lifecycle_mutation(requested, fixture_time(1), None);
            let source_result = source_lifecycle(&mut source, &source_path, &agent_id, &identity, &owner, &mutation);
            let native_result = native_lifecycle(&native_path, &agent_id, &identity, &owner, &mutation);
            assert_eq!(native_result, source_result, "{current} -> {requested}");

            let transition_allowed = lifecycle_transition_allowed(current, requested);
            if transition_allowed {
                let result = source_result.as_ref().unwrap();
                assert_eq!(result["ok"], true, "{current} -> {requested}");
                assert_eq!(result["agent"]["lifecycle"], *requested);
                assert_eq!(result["agent"]["revision"], if current == requested { 1 } else { 2 });
                assert_eq!(
                    result["agent"]["updatedAt"],
                    if current == requested {
                        fixture_time(0)
                    } else {
                        fixture_time(1)
                    }
                );
            } else {
                assert_eq!(
                    source_result,
                    Ok(json!({"ok": false, "error": "invalid_transition"})),
                    "{current} -> {requested}"
                );
            }

            let after_source = source_agent_rows(&mut source, &source_path, &agent_id);
            let after_native = native_agent_rows(&native_path, &agent_id);
            assert_eq!(after_source, after_native, "stored {current} -> {requested}");
            assert_eq!(
                source_outbox_rows(&mut source, &source_path, &agent_id),
                Vec::<Value>::new(),
                "lifecycle writes do not create terminal outbox records"
            );
            assert!(native_outbox_rows(&native_path, &agent_id).is_empty());
            if !transition_allowed {
                assert_eq!(after_source, before_source, "rejected {current} -> {requested}");
            }
            if *current != "future_state" {
                assert_agent_cross_reads(&mut source, &source_path, &native_path, &native_path_text, &agent_id);
            }
        }
    }
}

#[test]
fn lifecycle_missing_agent_and_wrong_owner_refusals_preserve_state() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();

    let missing_mutation = lifecycle_mutation("waiting_for_input", fixture_time(1), None);
    let source_missing = source_lifecycle(
        &mut source,
        &source_path,
        "missing-agent",
        &identity,
        &owner,
        &missing_mutation,
    );
    let native_missing = native_lifecycle(&native_path, "missing-agent", &identity, &owner, &missing_mutation);
    let missing_result = Ok(json!({"ok": false, "error": "agent_not_found"}));
    assert_eq!(source_missing, missing_result);
    assert_eq!(native_missing, source_missing);

    seed_pair(
        &mut source,
        &source_path,
        &native_path,
        "wrong-owner",
        "main",
        &identity,
        &owner,
    );
    let before_source = source_agent_rows(&mut source, &source_path, "wrong-owner");
    let before_native = native_agent_rows(&native_path, "wrong-owner");
    let wrong_owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "different-owner".into(),
        agent_id: None,
    };
    let mutation = lifecycle_mutation("waiting_for_input", fixture_time(1), None);
    let source_result = source_lifecycle(
        &mut source,
        &source_path,
        "wrong-owner",
        &identity,
        &wrong_owner,
        &mutation,
    );
    let native_result = native_lifecycle(&native_path, "wrong-owner", &identity, &wrong_owner, &mutation);
    let mismatch = Ok(json!({"ok": false, "error": "mutation_mismatch"}));
    assert_eq!(source_result, mismatch);
    assert_eq!(native_result, source_result);
    assert_eq!(
        source_agent_rows(&mut source, &source_path, "wrong-owner"),
        before_source
    );
    assert_eq!(native_agent_rows(&native_path, "wrong-owner"), before_native);
    assert!(source_outbox_rows(&mut source, &source_path, "wrong-owner").is_empty());
    assert!(native_outbox_rows(&native_path, "wrong-owner").is_empty());
}

#[test]
fn detached_cancellation_wire_and_repeated_suppression_match_source() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let native_path_text = native_path.to_utf8().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();

    for (index, reason) in [Some("stop requested"), None].into_iter().enumerate() {
        let agent_id = format!("cancel-{index}");
        seed_pair(
            &mut source,
            &source_path,
            &native_path,
            &agent_id,
            "main",
            &identity,
            &owner,
        );
        let first_mutation = lifecycle_mutation(
            "cancelling",
            fixture_time(1),
            Some(CancellationSpec {
                output_label: "Bash output",
                reason,
                suppress_terminal_notification: None,
            }),
        );
        let first_source = source_lifecycle(&mut source, &source_path, &agent_id, &identity, &owner, &first_mutation);
        let first_native = native_lifecycle(&native_path, &agent_id, &identity, &owner, &first_mutation);
        assert_eq!(first_source.as_ref().unwrap()["ok"], true);
        assert_eq!(first_source, first_native);
        assert_eq!(first_source.as_ref().unwrap()["agent"]["lifecycle"], "cancelling");
        assert_eq!(first_source.as_ref().unwrap()["agent"]["revision"], 2);
        assert_eq!(first_source.as_ref().unwrap()["agent"]["updatedAt"], fixture_time(1));
        let cancelled_data = source_agent_data(&mut source, &source_path, &agent_id);
        assert_eq!(cancelled_data, native_agent_data(&native_path, &agent_id));
        let source_messages = source_mailbox_rows(&mut source, &source_path, &agent_id);
        let native_messages = native_mailbox_rows(&native_path, &agent_id);
        assert_eq!(source_messages.len(), 1);
        assert_eq!(native_messages, source_messages);
        assert_eq!(
            source_mailbox_rows(&mut source, &native_path_text, &agent_id),
            source_messages,
            "TypeScript must read the Rust-written cancel command"
        );
        assert_eq!(
            native_mailbox_rows(&JsString::from(source_path.as_str()), &agent_id),
            source_messages,
            "Rust must read the TypeScript-written cancel command"
        );
        assert_agent_cross_reads(&mut source, &source_path, &native_path, &native_path_text, &agent_id);
        assert!(source_outbox_rows(&mut source, &source_path, &agent_id).is_empty());
        assert!(native_outbox_rows(&native_path, &agent_id).is_empty());

        assert_detached_cancel_wire(&source_messages, &agent_id, &owner, &identity, reason);
        let no_second_mutation = lifecycle_mutation(
            "cancelling",
            fixture_time(2),
            Some(CancellationSpec {
                output_label: "Bash output",
                reason: Some("duplicate"),
                suppress_terminal_notification: None,
            }),
        );
        let no_second_source = source_lifecycle(
            &mut source,
            &source_path,
            &agent_id,
            &identity,
            &owner,
            &no_second_mutation,
        );
        let no_second_native = native_lifecycle(&native_path, &agent_id, &identity, &owner, &no_second_mutation);
        assert_eq!(no_second_source, no_second_native);
        assert_eq!(no_second_source.as_ref().unwrap()["agent"]["revision"], 2);
        assert_eq!(
            no_second_source.as_ref().unwrap()["agent"]["updatedAt"],
            fixture_time(1)
        );
        assert_eq!(source_agent_data(&mut source, &source_path, &agent_id), cancelled_data);
        assert_eq!(native_agent_data(&native_path, &agent_id), cancelled_data);
        assert_eq!(
            source_mailbox_rows(&mut source, &source_path, &agent_id),
            source_messages
        );
        assert_eq!(native_mailbox_rows(&native_path, &agent_id), source_messages);

        assert_repeated_cancellation_suppression(
            &mut source,
            &source_path,
            &native_path,
            &agent_id,
            &identity,
            &owner,
            &source_messages,
        );
    }
}

fn assert_repeated_cancellation_suppression(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    agent_id: &str,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    source_messages: &[Value],
) {
    let suppression_mutation = lifecycle_mutation(
        "cancelling",
        fixture_time(2),
        Some(CancellationSpec {
            output_label: "Bash output",
            reason: None,
            suppress_terminal_notification: Some(true),
        }),
    );
    let suppressed_source = source_lifecycle(source, source_path, agent_id, identity, owner, &suppression_mutation);
    let suppressed_native = native_lifecycle(native_path, agent_id, identity, owner, &suppression_mutation);
    assert_eq!(suppressed_source, suppressed_native);
    assert_eq!(suppressed_source.as_ref().unwrap()["agent"]["revision"], 3);
    assert_eq!(
        suppressed_source.as_ref().unwrap()["agent"]["updatedAt"],
        fixture_time(2)
    );
    assert_eq!(
        suppressed_source.as_ref().unwrap()["agent"]["suppressTerminalNotification"],
        true
    );
    let suppressed_data = source_agent_data(source, source_path, agent_id);
    assert_eq!(suppressed_data, native_agent_data(native_path, agent_id));
    assert_eq!(source_mailbox_rows(source, source_path, agent_id), source_messages);
    assert_eq!(native_mailbox_rows(native_path, agent_id), source_messages);

    let repeated_suppression_mutation = lifecycle_mutation(
        "cancelling",
        fixture_time(3),
        Some(CancellationSpec {
            output_label: "Bash output",
            reason: None,
            suppress_terminal_notification: Some(true),
        }),
    );
    let repeated_suppression_source = source_lifecycle(
        source,
        source_path,
        agent_id,
        identity,
        owner,
        &repeated_suppression_mutation,
    );
    let repeated_suppression_native =
        native_lifecycle(native_path, agent_id, identity, owner, &repeated_suppression_mutation);
    assert_eq!(repeated_suppression_source, repeated_suppression_native);
    assert_eq!(repeated_suppression_source.as_ref().unwrap()["agent"]["revision"], 3);
    assert_eq!(
        repeated_suppression_source.as_ref().unwrap()["agent"]["updatedAt"],
        fixture_time(2)
    );
    assert_eq!(source_agent_data(source, source_path, agent_id), suppressed_data);
    assert_eq!(native_agent_data(native_path, agent_id), suppressed_data);
    assert_eq!(source_mailbox_rows(source, source_path, agent_id), source_messages);
    assert_eq!(native_mailbox_rows(native_path, agent_id), source_messages);
}

fn assert_detached_cancel_wire(
    source_messages: &[Value],
    agent_id: &str,
    owner: &MultiAgentRuntimeOwnerIdentity,
    identity: &ProcessIdentity,
    reason: Option<&str>,
) {
    let message = serde_json::from_str::<Value>(source_messages[0]["data"].as_str().unwrap()).unwrap();
    let message_id = format!("detached-cancel:{agent_id}:2");
    assert_eq!(message["id"], message_id);
    assert_eq!(message["createdAt"], fixture_time(1));
    assert_eq!(message["fromAgentId"], "main");
    assert_eq!(message["recipientAgentId"], agent_id);
    assert_eq!(message["recipientSessionId"], owner.session_id.to_utf8().unwrap());
    assert_eq!(message["senderAgentId"], Value::Null);
    assert_eq!(message["senderSessionId"], owner.session_id.to_utf8().unwrap());
    assert_eq!(message["status"], "pending");
    assert_eq!(message["toAgentId"], agent_id);
    let body = serde_json::from_str::<Value>(message["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["command"], "cancel");
    assert_eq!(body["identity"]["jobId"], agent_id);
    assert_eq!(body["identity"]["outputLabel"], "Bash output");
    assert_eq!(body["identity"]["owner"], serde_json::to_value(owner).unwrap());
    assert_eq!(
        body["identity"]["processIdentity"],
        serde_json::to_value(identity).unwrap()
    );
    if let Some(reason) = reason {
        assert_eq!(body["reason"], reason);
    } else {
        assert!(body.get("reason").is_none());
    }
}

#[test]
fn terminal_transition_matrix_matches_source_and_persists_every_outbox_column() {
    const CURRENT_STATES: [&str; 8] = [
        "running",
        "waiting_for_input",
        "steering_pending",
        "cancelling",
        "completed",
        "failed",
        "aborted",
        "future_state",
    ];
    const TERMINAL_STATES: [&str; 3] = ["completed", "failed", "aborted"];
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let native_path_text = native_path.to_utf8().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();

    for (current_index, current) in CURRENT_STATES.iter().enumerate() {
        for (terminal_index, terminal_lifecycle) in TERMINAL_STATES.iter().enumerate() {
            let agent_id = format!("terminal-matrix-{current_index}-{terminal_index}");
            seed_pair(
                &mut source,
                &source_path,
                &native_path,
                &agent_id,
                "main",
                &identity,
                &owner,
            );
            source_update_lifecycle(&mut source, &source_path, &agent_id, current);
            native_update_lifecycle(&native_path, &agent_id, current);
            let before_source = source_agent_rows(&mut source, &source_path, &agent_id);
            let before_native = native_agent_rows(&native_path, &agent_id);
            assert_eq!(before_source, before_native, "initial terminal {current}");

            let mutation = terminal_mutation(terminal_lifecycle, terminal_lifecycle, fixture_time(1), None);
            let source_result = source_terminal(&mut source, &source_path, &agent_id, &identity, &owner, &mutation);
            let native_result = native_terminal(&native_path, &agent_id, &identity, &owner, &mutation);
            assert_eq!(native_result, source_result, "{current} -> {terminal_lifecycle}");

            let replay = current == terminal_lifecycle;
            let transition_allowed = terminal_transition_allowed(current, terminal_lifecycle);
            let expected_result = if replay {
                json!({"ok": true, "terminalRevision": 1})
            } else if transition_allowed {
                json!({"ok": true, "terminalRevision": 2})
            } else {
                json!({"ok": false, "error": "invalid_transition"})
            };
            assert_eq!(source_result, Ok(expected_result), "{current} -> {terminal_lifecycle}");

            let after_source = source_agent_rows(&mut source, &source_path, &agent_id);
            let after_native = native_agent_rows(&native_path, &agent_id);
            assert_eq!(
                after_source, after_native,
                "stored terminal {current} -> {terminal_lifecycle}"
            );
            if replay || !transition_allowed {
                assert_eq!(
                    after_source, before_source,
                    "unchanged {current} -> {terminal_lifecycle}"
                );
                assert!(source_outbox_rows(&mut source, &source_path, &agent_id).is_empty());
                assert!(native_outbox_rows(&native_path, &agent_id).is_empty());
            } else {
                let stored = serde_json::from_str::<Value>(after_source[0]["data"].as_str().unwrap()).unwrap();
                assert_eq!(stored["lifecycle"], *terminal_lifecycle);
                assert_eq!(stored["revision"], 2);
                assert_eq!(stored["updatedAt"], fixture_time(1));
                assert!(stored.get("currentActivity").is_none());
                let expected = expected_outbox(&agent_id, 2, terminal_lifecycle, fixture_time(1));
                assert_outbox_cross_reads(
                    &mut source,
                    &source_path,
                    &native_path,
                    &native_path_text,
                    &agent_id,
                    &expected,
                );
            }
            if *current != "future_state" {
                assert_agent_cross_reads(&mut source, &source_path, &native_path, &native_path_text, &agent_id);
            }
        }
    }
}

#[test]
fn terminal_details_and_replay_match_source() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let native_path_text = native_path.to_utf8().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();
    let agent_id = "terminal-details";
    seed_pair(
        &mut source,
        &source_path,
        &native_path,
        agent_id,
        "main",
        &identity,
        &owner,
    );

    let error = json!({"message": "fixture failed", "code": "FIXTURE"});
    let result = json!({
        "summary": "fixture result",
        "durationMs": 41,
        "fileRefs": [{"path": "/fixture/result.txt", "label": "Result"}]
    });
    let details = TerminalDetails {
        error: Some(error.clone()),
        result: Some(result.clone()),
    };
    let mutation = terminal_mutation("failed", "failed", fixture_time(1), Some(details.clone()));
    let source_result = source_terminal(&mut source, &source_path, agent_id, &identity, &owner, &mutation);
    let native_result = native_terminal(&native_path, agent_id, &identity, &owner, &mutation);
    assert_eq!(source_result, Ok(json!({"ok": true, "terminalRevision": 2})));
    assert_eq!(native_result, source_result);

    let agent_bytes = source_agent_data(&mut source, &source_path, agent_id);
    assert_eq!(agent_bytes, native_agent_data(&native_path, agent_id));
    assert_stored_terminal_details(&agent_bytes, &error, &result);
    assert_agent_cross_reads(&mut source, &source_path, &native_path, &native_path_text, agent_id);

    let expected = expected_outbox(agent_id, 2, "failed", fixture_time(1));
    assert_outbox_cross_reads(
        &mut source,
        &source_path,
        &native_path,
        &native_path_text,
        agent_id,
        &expected,
    );

    let replay_mutation = terminal_mutation("failed", "failed", fixture_time(3), Some(details.clone()));
    let replay_source = source_terminal(&mut source, &source_path, agent_id, &identity, &owner, &replay_mutation);
    let replay_native = native_terminal(&native_path, agent_id, &identity, &owner, &replay_mutation);
    assert_eq!(replay_source, source_result);
    assert_eq!(replay_native, replay_source);
    assert_eq!(source_agent_data(&mut source, &source_path, agent_id), agent_bytes);
    assert_eq!(native_agent_data(&native_path, agent_id), agent_bytes);
    assert_outbox_cross_reads(
        &mut source,
        &source_path,
        &native_path,
        &native_path_text,
        agent_id,
        &expected,
    );

    let mut changed_result = result.clone();
    changed_result["fileRefs"][0]["path"] = json!("/fixture/changed.txt");
    let changed_details = TerminalDetails {
        error: Some(error.clone()),
        result: Some(changed_result),
    };
    let mismatch_mutation = terminal_mutation("failed", "failed", fixture_time(1), Some(changed_details));
    let mismatch_source = source_terminal(
        &mut source,
        &source_path,
        agent_id,
        &identity,
        &owner,
        &mismatch_mutation,
    );
    let mismatch_native = native_terminal(&native_path, agent_id, &identity, &owner, &mismatch_mutation);
    let mismatch = Ok(json!({"ok": false, "error": "mutation_mismatch"}));
    assert_eq!(mismatch_source, mismatch);
    assert_eq!(mismatch_native, mismatch_source);
    assert_eq!(source_agent_data(&mut source, &source_path, agent_id), agent_bytes);
    assert_eq!(native_agent_data(&native_path, agent_id), agent_bytes);
    assert_outbox_cross_reads(
        &mut source,
        &source_path,
        &native_path,
        &native_path_text,
        agent_id,
        &expected,
    );

    let no_details = terminal_mutation("failed", "failed", fixture_time(1), None);
    let no_details_source = source_terminal(&mut source, &source_path, agent_id, &identity, &owner, &no_details);
    let no_details_native = native_terminal(&native_path, agent_id, &identity, &owner, &no_details);
    assert_eq!(no_details_source, source_result);
    assert_eq!(no_details_native, no_details_source);
    assert_eq!(source_agent_data(&mut source, &source_path, agent_id), agent_bytes);
    assert_eq!(native_agent_data(&native_path, agent_id), agent_bytes);
}

fn assert_stored_terminal_details(agent_bytes: &str, error: &Value, result: &Value) {
    let stored = serde_json::from_str::<Value>(agent_bytes).unwrap();
    assert_eq!(stored["lifecycle"], "failed");
    assert_eq!(stored["revision"], 2);
    assert_eq!(stored["updatedAt"], fixture_time(1));
    assert!(stored.get("currentActivity").is_none());
    assert_eq!(stored["error"], *error);
    assert_eq!(stored["result"], *result);
}

#[test]
fn terminal_missing_owner_and_descendant_refusals_preserve_state() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let identity = read_process_identity(std::process::id()).unwrap();
    let owner = owner();
    let agent_id = "terminal-owner-mismatch";
    seed_pair(
        &mut source,
        &source_path,
        &native_path,
        agent_id,
        "main",
        &identity,
        &owner,
    );

    let missing_mutation = terminal_mutation("completed", "completed", fixture_time(1), None);
    let missing_source = source_terminal(
        &mut source,
        &source_path,
        "missing-terminal-agent",
        &identity,
        &owner,
        &missing_mutation,
    );
    let missing_native = native_terminal(
        &native_path,
        "missing-terminal-agent",
        &identity,
        &owner,
        &missing_mutation,
    );
    let missing = Ok(json!({"ok": false, "error": "agent_not_found"}));
    assert_eq!(missing_source, missing);
    assert_eq!(missing_native, missing_source);
    assert!(source_agent_rows(&mut source, &source_path, "missing-terminal-agent").is_empty());
    assert!(native_agent_rows(&native_path, "missing-terminal-agent").is_empty());
    assert!(source_outbox_rows(&mut source, &source_path, "missing-terminal-agent").is_empty());
    assert!(native_outbox_rows(&native_path, "missing-terminal-agent").is_empty());

    let before_owner_source = source_agent_rows(&mut source, &source_path, agent_id);
    let before_owner_native = native_agent_rows(&native_path, agent_id);
    let wrong_owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "not-the-owner".into(),
        agent_id: None,
    };
    let owner_mismatch_mutation = terminal_mutation("failed", "failed", fixture_time(1), None);
    let owner_mismatch_source = source_terminal(
        &mut source,
        &source_path,
        agent_id,
        &identity,
        &wrong_owner,
        &owner_mismatch_mutation,
    );
    let owner_mismatch_native = native_terminal(
        &native_path,
        agent_id,
        &identity,
        &wrong_owner,
        &owner_mismatch_mutation,
    );
    let owner_mismatch = Ok(json!({"ok": false, "error": "mutation_mismatch"}));
    assert_eq!(owner_mismatch_source, owner_mismatch);
    assert_eq!(owner_mismatch_native, owner_mismatch_source);
    assert_eq!(
        source_agent_rows(&mut source, &source_path, agent_id),
        before_owner_source
    );
    assert_eq!(native_agent_rows(&native_path, agent_id), before_owner_native);
    assert!(source_outbox_rows(&mut source, &source_path, agent_id).is_empty());
    assert!(native_outbox_rows(&native_path, agent_id).is_empty());

    assert_terminal_descendant_refusal(&mut source, &source_path, &native_path, &identity, &owner);
}

fn assert_terminal_descendant_refusal(
    source: &mut oracle::TsOracle,
    source_path: &str,
    native_path: &JsString,
    identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
) {
    for (agent_id, parent_id) in [
        ("descendant-root", "main"),
        ("descendant-middle", "descendant-root"),
        ("descendant-leaf", "descendant-middle"),
    ] {
        seed_pair(source, source_path, native_path, agent_id, parent_id, identity, owner);
    }
    let root_before_source = source_agent_rows(source, source_path, "descendant-root");
    let root_before_native = native_agent_rows(native_path, "descendant-root");
    let descendant_mutation = terminal_mutation("failed", "failed", fixture_time(1), None);
    let descendant_source = source_terminal(
        source,
        source_path,
        "descendant-root",
        identity,
        owner,
        &descendant_mutation,
    );
    let descendant_native = native_terminal(native_path, "descendant-root", identity, owner, &descendant_mutation);
    let descendant_error = Ok(json!({"ok": false, "error": "invalid_transition"}));
    assert_eq!(descendant_source, descendant_error);
    assert_eq!(descendant_native, descendant_source);
    assert_eq!(
        source_agent_rows(source, source_path, "descendant-root"),
        root_before_source
    );
    assert_eq!(native_agent_rows(native_path, "descendant-root"), root_before_native);
    assert!(source_outbox_rows(source, source_path, "descendant-root").is_empty());
    assert!(native_outbox_rows(native_path, "descendant-root").is_empty());
}
