use super::repin_storage_history as oracle;
use pi_coding_agent::core::session_control_db::{
    ControlDbErrorKind, RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, list_runtime_mailbox_listeners,
    read_session_health, register_runtime_mailbox_listener, register_temporary_runtime_mailbox_waiter,
    take_runtime_mailbox_messages_for_delivery, with_control_db,
};
use pi_js_compat::{
    abort::AbortReason,
    callback_error::CallbackError,
    js_json::{JsString, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TemporaryMailboxListenerSnapshot {
    session_id: String,
    agent_id_key: String,
    pid: u32,
    runtime_instance_id: String,
    session_path: Option<String>,
    session_path_asserted_at: Option<String>,
    updated_at: String,
}

fn read_temporary_mailbox_listener_rows(path: &JsString) -> Vec<TemporaryMailboxListenerSnapshot> {
    with_control_db(path, |db| {
        let mut statement = db.prepare(
            "SELECT recipient_session_id AS sessionId, recipient_agent_id_key AS agentIdKey, pid, runtime_instance_id AS runtimeInstanceId, session_path AS sessionPath, session_path_asserted_at AS sessionPathAssertedAt, updated_at AS updatedAt FROM runtime_mailbox_listeners ORDER BY recipient_agent_id_key ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(TemporaryMailboxListenerSnapshot {
                session_id: row.get(0)?,
                agent_id_key: row.get(1)?,
                pid: row.get(2)?,
                runtime_instance_id: row.get(3)?,
                session_path: row.get(4)?,
                session_path_asserted_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .expect("read temporary mailbox listeners")
}

type TemporaryMailboxListenerIdentity = (String, String, String, Option<String>, Option<String>);

fn temporary_listener_identity(rows: &[TemporaryMailboxListenerSnapshot]) -> Vec<TemporaryMailboxListenerIdentity> {
    rows.iter()
        .map(|row| {
            let runtime_instance_id = if row.runtime_instance_id == "replacement" {
                "replacement"
            } else {
                "<runtime-instance>"
            };
            (
                row.session_id.clone(),
                row.agent_id_key.clone(),
                runtime_instance_id.to_owned(),
                row.session_path.clone(),
                row.session_path_asserted_at.clone(),
            )
        })
        .collect()
}

fn assert_temporary_listener_rows_are_persisted(rows: &[TemporaryMailboxListenerSnapshot]) {
    for row in rows {
        assert!(row.pid > 0);
        assert!(!row.runtime_instance_id.is_empty());
        assert!(!row.updated_at.is_empty());
        assert_eq!(row.session_path, None);
        assert_eq!(row.session_path_asserted_at, None);
    }
}

#[test]
fn eligibility_rejection_preserves_original_error_and_leaves_all_rows_unclaimed() {
    let root = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    for throw_at in [1, 2] {
        let source_db = root.path().join(format!("source{throw_at}.sqlite"));
        let native_db = JsString::from(root.path().join(format!("native{throw_at}.sqlite")).to_str().unwrap());
        let mut steps = vec![json!({"op":"registerSelf","args":[source_db,recipient,null]})];
        for db in [json!(source_db), json!(native_db)] {
            for index in 0..3 {
                steps.push(json!({"op":"call","args":["enqueueStoredRuntimeMailboxMessage",[db,{"recipient":recipient,"sender":{"sessionId":"sender","agentId":null},"kind":"message","storeRef":{"sessionPath":"/fixture/source.jsonl","messageId":format!("m{index}")},"message":{"id":format!("m{index}"),"fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":format!("message {index}")}}]]}));
            }
        }
        steps.push(json!({"op":"takeThrow","args":[source_db,recipient,throw_at]}));
        let response = source.request(&json!({"id":1,"steps":steps}));
        let expected = &response["output"].as_array().unwrap().last().unwrap()["value"];
        register_runtime_mailbox_listener(&native_db, &recipient, std::process::id(), None, Default::default())
            .unwrap();
        let calls = AtomicUsize::new(0);
        let result = take_runtime_mailbox_messages_for_delivery(
            &native_db,
            &recipient,
            |_| {
                let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
                if call == throw_at {
                    Err(CallbackError::from(
                        NativeNodeError::from_constructor(NativeErrorClass::TypeError, "eligibility failed")
                            .with_property("code", JsValue::String("FIXTURE".into())),
                    ))
                } else {
                    Ok(true)
                }
            },
            20,
        );
        let error = CallbackError::from(result.unwrap_err()).thrown_value();
        let error = match error {
            AbortReason::Error(error) | AbortReason::DomException(error) => error.value(),
            AbortReason::Value(value) => value,
        };
        assert_eq!(
            JsValue::from(json!({"calls":calls.load(Ordering::SeqCst),"ok":false,"error":error})),
            JsValue::from(expected.clone())
        );
        let pending = with_control_db(&native_db, |db| {
            Ok(db.query_row(
                "SELECT COUNT(*) FROM multi_agent_mailbox_messages WHERE json_extract(data,'$.status')='pending'",
                [],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .unwrap();
        assert_eq!(pending, 3, "predicate failure must not claim an earlier eligible row");
    }
}

#[test]
fn live_runtime_owner_replacement_refusal_matches_frozen_and_preserves_state() {
    use pi_coding_agent::core::runtime_process::ProcessIdentity;
    use pi_coding_agent::core::session_control_db::{read_runtime_mailbox_listener, read_session_health};
    use std::sync::Arc;

    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let recipient = RuntimeMailboxAddress {
        session_id: "live-owner-refusal".into(),
        agent_id: None,
    };
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let registration = source.request(&json!({
        "id": 1,
        "steps": [{"op":"registerSelf","args":[source_db,recipient,null]}]
    }));
    assert_eq!(registration["output"][0]["ok"], json!(true), "{registration}");
    let owner_wire = registration["output"][0]["value"].as_str().unwrap().to_owned();
    let owner: ProcessIdentity =
        pi_js_compat::js_json::from_value(&pi_js_compat::js_json::parse_lossless(&owner_wire).unwrap()).unwrap();
    let source_before = source.request(&json!({
        "id": 2,
        "steps": [
            {"op":"call","args":["readRuntimeMailboxListener",[source_db,recipient]]},
            {"op":"call","args":["readSessionHealth",[source_db,"live-owner-refusal"]]}
        ]
    }));

    register_runtime_mailbox_listener(
        &native_db,
        &recipient,
        owner.pid,
        None,
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(owner_wire),
            ..Default::default()
        },
    )
    .unwrap();
    let native_before = (
        read_runtime_mailbox_listener(&native_db, &recipient).unwrap(),
        read_session_health(&native_db, &recipient.session_id).unwrap(),
    );

    let source_refusal = source.request(&json!({
        "id": 3,
        "steps": [
            {"op":"registerLiveOwner","args":[source_db,recipient,std::process::id(),"replacement"]},
            {"op":"call","args":["readRuntimeMailboxListener",[source_db,recipient]]},
            {"op":"call","args":["readSessionHealth",[source_db,"live-owner-refusal"]]}
        ]
    }));
    assert_eq!(source_refusal["output"][0]["ok"], json!(true), "{source_refusal}");
    assert_eq!(source_refusal["output"][0]["value"]["calls"], json!(1));
    assert_eq!(source_refusal["output"][0]["value"]["ok"], json!(false));
    assert_eq!(
        source_refusal["output"][1]["value"],
        source_before["output"][0]["value"]
    );
    assert_eq!(
        source_refusal["output"][2]["value"],
        source_before["output"][1]["value"]
    );
    let source_error = source_refusal["output"][0]["value"]["error"]["message"]
        .as_str()
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let callback_calls = Arc::clone(&calls);
    let native_refusal = register_runtime_mailbox_listener(
        &native_db,
        &recipient,
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some("replacement".into()),
            is_runtime_process_alive: Some(Arc::new(move |_| {
                callback_calls.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(native_refusal.message(), source_error);
    assert_eq!(
        source_refusal["output"][0]["value"]["isSessionOpenElsewhere"],
        json!(true)
    );
    assert_eq!(native_refusal.kind(), ControlDbErrorKind::SessionOpenElsewhere);
    assert_eq!(
        (
            read_runtime_mailbox_listener(&native_db, &recipient).unwrap(),
            read_session_health(&native_db, &recipient.session_id).unwrap(),
        ),
        native_before
    );
}

#[test]
fn temporary_runtime_mailbox_waiters_match_frozen_agent_scope_and_cleanup_identity() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let session_id = JsString::from("temporary-session");
    let first = RuntimeMailboxAddress {
        session_id: session_id.clone(),
        agent_id: Some("lookup-one".into()),
    };
    let second = RuntimeMailboxAddress {
        session_id: session_id.clone(),
        agent_id: Some("lookup-two".into()),
    };
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_response = source.request(&json!({
        "id": 1,
        "steps": [{"op":"temporaryWaiterPair","args":[source_db,session_id,"lookup-one","lookup-two"]}]
    }));
    assert_eq!(source_response["output"][0]["ok"], json!(true), "{source_response:?}");
    let source_value = &source_response["output"][0]["value"];
    let source_before: Vec<TemporaryMailboxListenerSnapshot> =
        serde_json::from_value(source_value["before"].clone()).expect("source listener rows");
    let source_after_first: Vec<TemporaryMailboxListenerSnapshot> =
        serde_json::from_value(source_value["afterFirst"].clone()).expect("source rows after first cleanup");
    let source_after_second: Vec<TemporaryMailboxListenerSnapshot> =
        serde_json::from_value(source_value["afterSecond"].clone()).expect("source rows after replacement cleanup");

    let unregister_first = register_temporary_runtime_mailbox_waiter(&native_db, &first).unwrap();
    let unregister_second = register_temporary_runtime_mailbox_waiter(&native_db, &second).unwrap();
    let duplicate = register_temporary_runtime_mailbox_waiter(&native_db, &first)
        .err()
        .expect("duplicate temporary route must fail");
    assert_eq!(duplicate.kind(), ControlDbErrorKind::General);
    assert_eq!(
        duplicate.message().to_utf8().unwrap(),
        source_value["duplicateError"]["message"].as_str().unwrap()
    );
    let native_before = read_temporary_mailbox_listener_rows(&native_db);
    assert_eq!(list_runtime_mailbox_listeners(&native_db).unwrap().len(), 2);
    unregister_first().unwrap();
    let native_after_first = read_temporary_mailbox_listener_rows(&native_db);
    assert_eq!(list_runtime_mailbox_listeners(&native_db).unwrap().len(), 1);
    register_runtime_mailbox_listener(
        &native_db,
        &second,
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some("replacement".into()),
            ..Default::default()
        },
    )
    .unwrap();
    unregister_second().unwrap();
    let native_after_second = read_temporary_mailbox_listener_rows(&native_db);
    assert_eq!(list_runtime_mailbox_listeners(&native_db).unwrap().len(), 1);

    for rows in [
        &source_before,
        &source_after_first,
        &source_after_second,
        &native_before,
        &native_after_first,
        &native_after_second,
    ] {
        assert_temporary_listener_rows_are_persisted(rows);
    }
    assert_eq!(source_before.len(), 2);
    assert_eq!(source_after_first.len(), 1);
    assert_eq!(source_after_second.len(), 1);
    let source_pid = source_value["processId"].as_f64().unwrap() as u32;
    assert!(source_before.iter().all(|row| row.pid == source_pid));
    assert!(source_before.iter().all(|row| row.runtime_instance_id != "replacement"));
    assert!(native_before.iter().all(|row| row.pid == std::process::id()));
    assert!(native_before.iter().all(|row| row.runtime_instance_id != "replacement"));
    assert_eq!(native_before.len(), 2);
    assert_eq!(native_after_first.len(), 1);
    assert_eq!(native_after_second.len(), 1);
    assert_eq!(
        temporary_listener_identity(&source_before),
        temporary_listener_identity(&native_before)
    );
    assert_eq!(
        temporary_listener_identity(&source_after_first),
        temporary_listener_identity(&native_after_first)
    );
    assert_eq!(
        temporary_listener_identity(&source_after_second),
        temporary_listener_identity(&native_after_second)
    );
    assert_eq!(source_after_first[0].agent_id_key, "lookup-two");
    assert_eq!(source_after_second[0].runtime_instance_id, "replacement");
    assert_eq!(native_after_second[0].runtime_instance_id, "replacement");
    assert!(source_value["health"].is_null());
    assert!(read_session_health(&native_db, &session_id).unwrap().is_none());
}

#[test]
fn runtime_replacement_probe_rejection_preserves_listener_state_and_original_error() {
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxRegistrationOptions, read_runtime_mailbox_listener, read_session_health,
    };
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response=source.request(&json!({"id":1,"steps":[{"op":"registerSelf","args":[source_db,recipient,null]},{"op":"registerThrow","args":[source_db,recipient]}]}));
    let expected = &response["output"][1]["value"];
    register_runtime_mailbox_listener(&native_db, &recipient, std::process::id(), None, Default::default()).unwrap();
    let before = read_runtime_mailbox_listener(&native_db, &recipient).unwrap();
    let health_before = read_session_health(&native_db, &recipient.session_id).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&calls);
    let result = register_runtime_mailbox_listener(
        &native_db,
        &recipient,
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions {
            is_mailbox_store_ref_accepted: None,
            runtime_instance_id: Some("replacement".into()),
            reconcile_runtime_replacement: None,
            is_runtime_process_alive: Some(Arc::new(move |_| {
                called.fetch_add(1, Ordering::SeqCst);
                Err(CallbackError::from(
                    NativeNodeError::from_constructor(NativeErrorClass::TypeError, "runtime probe failed")
                        .with_property("code", JsValue::String("FIXTURE".into())),
                ))
            })),
        },
    );
    let error = CallbackError::from(result.unwrap_err()).thrown_value();
    let error = match error {
        AbortReason::Error(error) | AbortReason::DomException(error) => error.value(),
        AbortReason::Value(value) => value,
    };
    assert_eq!(
        JsValue::from(json!({"calls":calls.load(Ordering::SeqCst),"ok":false,"error":error})),
        JsValue::from(expected.clone())
    );
    assert_eq!(read_runtime_mailbox_listener(&native_db, &recipient).unwrap(), before);
    assert_eq!(
        read_session_health(&native_db, &recipient.session_id).unwrap(),
        health_before
    );
}
