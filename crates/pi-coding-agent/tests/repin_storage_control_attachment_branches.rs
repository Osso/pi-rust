use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::AgentSnapshot;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    AcquireAttachedRuntimeOwnershipInput, AcquireAttachedRuntimeOwnershipResult, CreateMultiAgentAttachmentInput,
    CreateMultiAgentAttachmentResult, MultiAgentRuntimeOwnerIdentity, RuntimeMailboxAddress,
    SupervisorRuntimeOwnership, acquire_attached_runtime_ownership, bootstrap_multi_agent_agent,
    create_multi_agent_attachment, get_runtime_process_instance_id, read_multi_agent_agent,
    read_multi_agent_runtime_ownership, register_runtime_mailbox_listener,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::{Value, json};

const SESSION_PATH: &str = "/main.jsonl";
fn fixture_time() -> &'static str {
    static NOW: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(pi_coding_agent::utils::iso_time::now_iso_string);
    NOW.as_str()
}

struct AttachmentCase {
    label: &'static str,
    agent: Value,
    command_id: &'static str,
    parent: Option<Value>,
    seed_existing: bool,
    expected: Result<Value, String>,
}

fn attached_agent(parent_id: &str) -> Value {
    json!({
        "id": "child",
        "parentId": parent_id,
        "displayName": "Attached child",
        "agentType": "worker",
        "origin": "attached",
        "lifecycle": "waiting_for_input",
        "revision": 1,
        "createdAt": fixture_time(),
        "updatedAt": fixture_time(),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true}
    })
}

fn parent_agent(lifecycle: &str) -> Value {
    json!({
        "id": "parent",
        "parentId": "main",
        "displayName": "Parent",
        "agentType": "worker",
        "origin": "spawned",
        "lifecycle": lifecycle,
        "revision": 1,
        "createdAt": fixture_time(),
        "updatedAt": fixture_time(),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true}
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

fn source_create_attachment(
    source: &mut oracle::TsOracle,
    database_path: &str,
    agent: &Value,
    command_id: &str,
) -> Result<Value, String> {
    source_call(
        source,
        "createMultiAgentAttachment",
        json!([
            database_path,
            {
                "agent": agent,
                "agentId": command_id,
                "nowIso": fixture_time(),
                "sessionPath": SESSION_PATH
            }
        ]),
    )
}

fn native_create_attachment(database_path: &JsString, agent: &Value, command_id: &str) -> Result<Value, String> {
    let agent: AgentSnapshot = from_value(&JsValue::from(agent.clone())).unwrap();
    let input = CreateMultiAgentAttachmentInput {
        agent,
        agent_id: command_id.into(),
        now_iso: fixture_time().to_owned(),
        session_path: SESSION_PATH.into(),
    };
    match create_multi_agent_attachment(database_path, &input) {
        Err(error) => Err(error.message().to_utf8().unwrap()),
        Ok(CreateMultiAgentAttachmentResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Ok(CreateMultiAgentAttachmentResult::Ok { agent }) => Ok(json!({
            "ok": true,
            "agent": serde_json::to_value(agent.as_ref()).unwrap()
        })),
    }
}

fn source_agent_exists(source: &mut oracle::TsOracle, database_path: &str) -> bool {
    !source_call(
        source,
        "readMultiAgentAgent",
        json!([database_path, SESSION_PATH, "child"]),
    )
    .unwrap()
    .is_null()
}

fn native_agent_exists(database_path: &JsString) -> bool {
    read_multi_agent_agent(database_path, SESSION_PATH, JsString::from("child"))
        .unwrap()
        .is_some()
}

fn assert_attachment_case_matches_source(source: &mut oracle::TsOracle, case: AttachmentCase) {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();

    if let Some(parent) = &case.parent {
        let parent_id = parent["id"].as_str().unwrap();
        assert!(
            source_call(
                source,
                "bootstrapMultiAgentAgent",
                json!([source_path, SESSION_PATH, parent_id, parent])
            )
            .is_ok()
        );
        let parent_data = JsValue::from(parent.clone());
        bootstrap_multi_agent_agent(&native_path, SESSION_PATH, &JsString::from(parent_id), &parent_data).unwrap();
        assert_eq!(
            source_call(
                source,
                "readMultiAgentAgent",
                json!([source_path, SESSION_PATH, parent_id])
            )
            .unwrap()["lifecycle"],
            parent["lifecycle"]
        );
        let stored = read_multi_agent_agent(&native_path, SESSION_PATH, JsString::from(parent_id))
            .unwrap()
            .expect("seeded parent remains present");
        assert_eq!(serde_json::to_value(stored).unwrap()["lifecycle"], parent["lifecycle"]);
    }

    if case.seed_existing {
        let source_seed = source_create_attachment(source, source_path, &case.agent, case.command_id);
        let native_seed = native_create_attachment(&native_path, &case.agent, case.command_id);
        assert!(source_seed.is_ok(), "{}: {source_seed:?}", case.label);
        assert!(native_seed.is_ok(), "{}: {native_seed:?}", case.label);
    }

    let source_result = source_create_attachment(source, source_path, &case.agent, case.command_id);
    let native_result = native_create_attachment(&native_path, &case.agent, case.command_id);
    assert_eq!(source_result, case.expected, "{} source result", case.label);
    assert_eq!(native_result, source_result, "{} Rust result", case.label);
    assert_eq!(
        source_agent_exists(source, source_path),
        case.seed_existing,
        "{} source row state",
        case.label
    );
    assert_eq!(
        native_agent_exists(&native_path),
        case.seed_existing,
        "{} Rust row state",
        case.label
    );
}

#[test]
fn attachment_validation_and_parent_results_match_frozen_source() {
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut wrong_origin = attached_agent("main");
    wrong_origin["origin"] = json!("spawned");
    let mut wrong_lifecycle = attached_agent("main");
    wrong_lifecycle["lifecycle"] = json!("running");
    let mut wrong_revision = attached_agent("main");
    wrong_revision["revision"] = json!(2);
    let missing_parent = attached_agent("absent");
    let mut not_narrowed = attached_agent("parent");
    not_narrowed["permission"]["narrowed"] = json!(false);
    let mut different_policy = attached_agent("parent");
    different_policy["permission"]["policy"] = json!("unrestricted");

    let cases = vec![
        AttachmentCase {
            label: "command identity mismatch",
            agent: attached_agent("main"),
            command_id: "other",
            parent: None,
            seed_existing: false,
            expected: Err("Attached agent payload ID does not match command identity".to_owned()),
        },
        AttachmentCase {
            label: "wrong origin",
            agent: wrong_origin,
            command_id: "child",
            parent: None,
            seed_existing: false,
            expected: Err("Attached agent creation requires waiting_for_input revision 1".to_owned()),
        },
        AttachmentCase {
            label: "wrong lifecycle",
            agent: wrong_lifecycle,
            command_id: "child",
            parent: None,
            seed_existing: false,
            expected: Err("Attached agent creation requires waiting_for_input revision 1".to_owned()),
        },
        AttachmentCase {
            label: "wrong revision",
            agent: wrong_revision,
            command_id: "child",
            parent: None,
            seed_existing: false,
            expected: Err("Attached agent creation requires waiting_for_input revision 1".to_owned()),
        },
        AttachmentCase {
            label: "missing parent",
            agent: missing_parent,
            command_id: "child",
            parent: None,
            seed_existing: false,
            expected: Ok(json!({"ok": false, "error": "parent_not_found"})),
        },
        AttachmentCase {
            label: "inactive parent",
            agent: attached_agent("parent"),
            command_id: "child",
            parent: Some(parent_agent("completed")),
            seed_existing: false,
            expected: Ok(json!({"ok": false, "error": "parent_not_found"})),
        },
        AttachmentCase {
            label: "parent denies narrowed permission",
            agent: not_narrowed,
            command_id: "child",
            parent: Some(parent_agent("running")),
            seed_existing: false,
            expected: Ok(json!({"ok": false, "error": "permission_broadened"})),
        },
        AttachmentCase {
            label: "parent policy differs",
            agent: different_policy,
            command_id: "child",
            parent: Some(parent_agent("running")),
            seed_existing: false,
            expected: Ok(json!({"ok": false, "error": "permission_broadened"})),
        },
        AttachmentCase {
            label: "agent already exists",
            agent: attached_agent("main"),
            command_id: "child",
            parent: None,
            seed_existing: true,
            expected: Ok(json!({"ok": false, "error": "agent_exists"})),
        },
    ];

    for case in cases {
        assert_attachment_case_matches_source(&mut source, case);
    }
}

fn source_acquire_attached(
    source: &mut oracle::TsOracle,
    database_path: &str,
    process_identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    supervisor_identity: &Value,
) -> Result<Value, String> {
    source_call(
        source,
        "acquireAttachedRuntimeOwnership",
        json!([
            database_path,
            {
                "sessionPath": SESSION_PATH,
                "agentId": "child",
                "processIdentity": process_identity,
                "owner": owner,
                "nowIso": fixture_time(),
                "supervisor": {
                    "sessionId": "supervisor",
                    "agentId": null,
                    "processIdentity": supervisor_identity
                }
            }
        ]),
    )
}

fn native_acquire_attached(
    database_path: &JsString,
    process_identity: &ProcessIdentity,
    owner: &MultiAgentRuntimeOwnerIdentity,
    supervisor_identity: &ProcessIdentity,
) -> Result<Value, String> {
    let input = AcquireAttachedRuntimeOwnershipInput {
        session_path: SESSION_PATH.into(),
        agent_id: "child".into(),
        process_identity: process_identity.clone(),
        owner: owner.clone(),
        now_iso: fixture_time().to_owned(),
        supervisor: SupervisorRuntimeOwnership {
            session_id: "supervisor".into(),
            agent_id: None,
            process_identity: supervisor_identity.clone(),
        },
    };
    match acquire_attached_runtime_ownership(database_path, &input) {
        Err(error) => Err(error.message().to_utf8().unwrap()),
        Ok(AcquireAttachedRuntimeOwnershipResult::Err { error }) => Ok(json!({"ok": false, "error": error.as_str()})),
        Ok(AcquireAttachedRuntimeOwnershipResult::Ok { agent, ownership }) => Ok(json!({
            "ok": true,
            "agent": serde_json::to_value(agent.as_ref()).unwrap(),
            "ownership": serde_json::to_value(ownership.as_ref()).unwrap()
        })),
    }
}

#[test]
fn attached_runtime_does_not_replace_a_different_live_owner() {
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path().join("source.sqlite");
    let native_path = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let source_path = source_path.to_str().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let registration = source.request(&json!({
        "id": 1,
        "steps": [{
            "op": "registerSelf",
            "args": [source_path, {"sessionId": "supervisor", "agentId": null}, SESSION_PATH]
        }]
    }));
    assert_eq!(registration["output"][0]["ok"], true, "{registration}");
    let source_supervisor: Value = serde_json::from_str(registration["output"][0]["value"].as_str().unwrap()).unwrap();
    let native_supervisor: ProcessIdentity = serde_json::from_str(get_runtime_process_instance_id().unwrap()).unwrap();
    let target = read_process_identity(std::process::id()).unwrap();
    let address = RuntimeMailboxAddress {
        session_id: "supervisor".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &native_path,
        &address,
        std::process::id(),
        Some(&JsString::from(SESSION_PATH)),
        Default::default(),
    )
    .unwrap();

    let owner_a = MultiAgentRuntimeOwnerIdentity {
        session_id: "owner-a".into(),
        agent_id: None,
    };
    let owner_b = MultiAgentRuntimeOwnerIdentity {
        session_id: "owner-b".into(),
        agent_id: None,
    };
    let mut wrong_supervisor = native_supervisor.clone();
    wrong_supervisor.incarnation = Some("wrong-instance".into());
    let source_wrong_authority = source_acquire_attached(
        &mut source,
        source_path,
        &target,
        &owner_a,
        &serde_json::to_value(&wrong_supervisor).unwrap(),
    );
    let native_wrong_authority = native_acquire_attached(&native_path, &target, &owner_a, &wrong_supervisor);
    assert_eq!(
        source_wrong_authority,
        Ok(json!({"ok": false, "error": "mutation_mismatch"}))
    );
    assert_eq!(native_wrong_authority, source_wrong_authority);

    let source_missing_agent = source_acquire_attached(&mut source, source_path, &target, &owner_a, &source_supervisor);
    let native_missing_agent = native_acquire_attached(&native_path, &target, &owner_a, &native_supervisor);
    assert_eq!(
        source_missing_agent,
        Ok(json!({"ok": false, "error": "agent_not_found"}))
    );
    assert_eq!(native_missing_agent, source_missing_agent);

    let agent_value = json!({
        "id": "child",
        "parentId": "main",
        "displayName": "Attached child",
        "agentType": "worker",
        "origin": "attached",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": fixture_time(),
        "updatedAt": fixture_time(),
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true}
    });
    assert!(
        source_call(
            &mut source,
            "bootstrapMultiAgentAgent",
            json!([source_path, SESSION_PATH, "child", agent_value.clone()])
        )
        .is_ok()
    );
    let agent_data = JsValue::from(agent_value);
    bootstrap_multi_agent_agent(&native_path, SESSION_PATH, &JsString::from("child"), &agent_data).unwrap();

    let first_source = source_acquire_attached(&mut source, source_path, &target, &owner_a, &source_supervisor);
    let first_native = native_acquire_attached(&native_path, &target, &owner_a, &native_supervisor);
    assert_eq!(first_source, first_native);
    assert_eq!(first_source.as_ref().unwrap()["ok"], true);

    let repeated_source = source_acquire_attached(&mut source, source_path, &target, &owner_a, &source_supervisor);
    let repeated_native = native_acquire_attached(&native_path, &target, &owner_a, &native_supervisor);
    assert_eq!(repeated_source, repeated_native);
    assert_eq!(repeated_source, first_source, "same-owner acquisition is idempotent");

    let held_source = source_acquire_attached(&mut source, source_path, &target, &owner_b, &source_supervisor);
    let held_native = native_acquire_attached(&native_path, &target, &owner_b, &native_supervisor);
    assert_eq!(held_source, Ok(json!({"ok": false, "error": "ownership_held"})));
    assert_eq!(held_native, held_source);

    assert_attached_owner_and_revision(&mut source, source_path, &native_path);
}

fn assert_attached_owner_and_revision(source: &mut oracle::TsOracle, source_path: &str, native_path: &JsString) {
    let source_agent = source_call(
        source,
        "readMultiAgentAgent",
        json!([source_path, SESSION_PATH, "child"]),
    )
    .unwrap();
    let native_agent = JsValue::from(json!(
        read_multi_agent_agent(native_path, SESSION_PATH, JsString::from("child"))
            .unwrap()
            .unwrap()
    ));
    assert_eq!(native_agent, JsValue::from(source_agent));
    assert_eq!(native_agent["revision"], JsValue::from(json!(2)));

    let source_ownership = source_call(
        source,
        "readMultiAgentRuntimeOwnership",
        json!([source_path, SESSION_PATH, "child"]),
    )
    .unwrap();
    let native_ownership = JsValue::from(json!(
        read_multi_agent_runtime_ownership(native_path, SESSION_PATH, &JsString::from("child")).unwrap()
    ));
    assert_eq!(native_ownership, JsValue::from(source_ownership));
    assert_eq!(native_ownership["owner"]["sessionId"], JsValue::from(json!("owner-a")));
}
