use crate::shared_oracle as oracle;
use crate::shared_repin_fixture_process as fixture_process;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::js_json::encode_node_utf8;
use pi_js_compat::{js_json, js_json as json};
fn step(ts: &mut oracle::TsOracle, op: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":op,"args":args}]}));
    assert_eq!(r["output"][0]["ok"], json!(true), "{r:?}");
    r["output"][0]["value"].clone()
}
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    step(ts, "call", json!([name, args]))
}
fn address() -> RuntimeMailboxAddress {
    RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    }
}
fn input(id: &str) -> Value {
    json!({"recipient":address(),"sender":{"sessionId":"sender","agentId":null},"kind":"message","storeRef":{"sessionPath":"/fixture/source.jsonl","messageId":id},"message":{"id":id,"fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"  hello\n\n"}})
}
fn steer_input(id: &str, target_checkpoint: &str) -> Value {
    let mut data = input(id);
    data["message"]["kind"] = json!("steer");
    data["message"]["targetCheckpoint"] = json!(target_checkpoint);
    data
}
fn registration_options(
    entries: Vec<pi_coding_agent::core::session_manager::SessionEntry>,
) -> RuntimeMailboxRegistrationOptions {
    let is_accepted: std::sync::Arc<RuntimeMailboxAcceptanceCheck> = std::sync::Arc::new(move |store_ref| {
        pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted(&entries, store_ref)
    });
    RuntimeMailboxRegistrationOptions {
        is_mailbox_store_ref_accepted: Some(is_accepted),
        ..Default::default()
    }
}
fn register(db: &str, path: Option<&JsString>) {
    let entries = path
        .map(|path| {
            pi_coding_agent::core::session_manager::SessionManager::open(path, None, None)
                .unwrap()
                .get_entries()
        })
        .unwrap_or_default();
    register_runtime_mailbox_listener(db, &address(), std::process::id(), path, registration_options(entries)).unwrap();
}
#[test]
fn undated_enqueue_retry_after_ts_birth_is_idempotent() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = jiff::Timestamp::now();
    let original_time = now.checked_sub(jiff::Span::new().minutes(1)).unwrap().to_string();
    let retry_time = now.to_string();
    let mut data = input("retry");
    data["message"]["clientTag"] = json!("original");
    let mut original = data.clone();
    original["message"]["updatedAt"] = json!(original_time);
    original["updatedAt"] = json!(original_time);

    let enqueue = "enqueueStoredRuntimeMailboxMessage";
    let id = call(&mut ts, enqueue, json!([db, original]));
    let read_rows = |ts: &mut oracle::TsOracle| {
        let sql = "SELECT rowid, data, updated_at FROM multi_agent_mailbox_messages";
        step(ts, "fixtureSql", json!([db, sql]))
    };
    let original_rows = read_rows(&mut ts);
    assert_eq!(original_rows.as_array().unwrap().len(), 1);
    assert_eq!(original_rows[0]["rowid"], id);
    assert_eq!(original_rows[0]["updated_at"], json!(original_time));

    let mut retry = data;
    retry["message"]["status"] = json!("failed");
    retry["message"]["updatedAt"] = json!(retry_time);
    retry["message"]["error"] = json!("delivery failed");
    retry["updatedAt"] = json!(retry_time);
    let native_retry = js_json::from_value(&retry).unwrap();
    let native_id = enqueue_stored_runtime_mailbox_message(&db, &native_retry).unwrap();
    assert_eq!(json!(native_id), id);
    assert_eq!(read_rows(&mut ts), original_rows, "native retry");
    assert_eq!(call(&mut ts, enqueue, json!([db, retry])), id);
    assert_eq!(read_rows(&mut ts), original_rows, "pinned retry");

    let expected_error = JsString::from("Mailbox message ID collision: /fixture/source.jsonl#retry");
    for (field, value) in [
        ("body", "changed"),
        ("clientTag", "changed"),
        ("createdAt", original_time.as_str()),
    ] {
        let mut collision = retry.clone();
        collision["message"][field] = json!(value);
        let native_input = js_json::from_value(&collision).unwrap();
        let native_error = enqueue_stored_runtime_mailbox_message(&db, &native_input).unwrap_err();
        assert_eq!(native_error.message(), &expected_error, "native {field}");
        assert_eq!(read_rows(&mut ts), original_rows, "native {field} collision");

        let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[enqueue,[db,collision]]}]}));
        let result = &response["output"][0];
        assert_eq!(result["ok"], json!(false), "pinned {field}: {response:?}");
        assert_eq!(
            result["error"]["message"].as_string(),
            Some(&expected_error),
            "pinned {field}"
        );
        assert_eq!(read_rows(&mut ts), original_rows, "pinned {field} collision");
    }
}
#[test]
fn take_claims_and_payload_cas_delivery_deletes_visible_peer_row() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("claim")]),
    )
    .as_f64()
    .unwrap() as i64;
    register(&db, None);
    let messages = take_runtime_mailbox_messages_for_delivery(&db, &address(), |_| Ok(true), 20).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].status, RuntimeMailboxMessageStatus::Claimed);
    let read = read_runtime_mailbox_message_for_delivery(&db, id).unwrap().unwrap();
    assert!(read.payload_valid);
    assert!(!deliver_runtime_mailbox_message(&db, id, Some("stale")).unwrap());
    assert!(read_runtime_mailbox_message(&db, id).unwrap().is_some());
    release_runtime_mailbox_message_claim(&db, id).unwrap();
    assert_eq!(
        call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]))["status"],
        json!("pending")
    );
    claim_runtime_mailbox_messages(&db, &address(), 20).unwrap();
    let read = read_runtime_mailbox_message_for_delivery(&db, id).unwrap().unwrap();
    assert!(deliver_runtime_mailbox_message(&db, id, read.payload_data.as_deref()).unwrap());
    assert!(!deliver_runtime_mailbox_message(&db, id, None).unwrap());
    assert!(call(&mut ts, "readRuntimeMailboxMessage", json!([db, id])).is_null());
}
#[test]
fn pending_runtime_mailbox_check_matches_frozen_without_claiming() {
    use pi_coding_agent::core::multi_agent_store::SteeringCheckpoint;

    let t = tempfile::tempdir().unwrap();
    let source_db = t
        .path()
        .join("source.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut source_ids = Vec::new();
    let mut native_ids = Vec::new();

    for data in [input("ordinary"), steer_input("waiting", "when_waiting")] {
        let source_id = call(
            &mut ts,
            "enqueueStoredRuntimeMailboxMessage",
            json!([source_db.clone(), data.clone()]),
        )
        .as_f64()
        .unwrap() as i64;
        source_ids.push(source_id);
        let native_id =
            enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&data).unwrap()).unwrap();
        native_ids.push(native_id);
    }
    step(&mut ts, "registerSelf", json!([source_db.clone(), address(), null]));
    register(&native_db, None);

    let source_has_pending = step(&mut ts, "hasPendingSteer", json!([source_db.clone(), address()]));
    let native_has_pending = has_pending_runtime_mailbox_message(&native_db, &address(), |message| {
        Ok(message.kind == RuntimeMailboxMessageKind::Steer
            && message.target_checkpoint != Some(SteeringCheckpoint::WhenWaiting))
    })
    .unwrap();
    assert_eq!(source_has_pending, json!(false));
    assert!(!native_has_pending);

    let eligible = steer_input("eligible", "after_tool_result");
    let source_id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([source_db.clone(), eligible.clone()]),
    )
    .as_f64()
    .unwrap() as i64;
    source_ids.push(source_id);
    let native_id =
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&eligible).unwrap()).unwrap();
    native_ids.push(native_id);

    let source_has_pending = step(&mut ts, "hasPendingSteer", json!([source_db.clone(), address()]));
    let native_has_pending = has_pending_runtime_mailbox_message(&native_db, &address(), |message| {
        Ok(message.kind == RuntimeMailboxMessageKind::Steer
            && message.target_checkpoint != Some(SteeringCheckpoint::WhenWaiting))
    })
    .unwrap();
    assert_eq!(source_has_pending, json!(true));
    assert!(native_has_pending);

    for id in source_ids {
        let message = call(&mut ts, "readRuntimeMailboxMessage", json!([source_db.clone(), id]));
        assert_eq!(message["status"], json!("pending"));
        assert!(message.get("claimedAt").is_none());
    }
    for id in native_ids {
        let message = read_runtime_mailbox_message(&native_db, id).unwrap().unwrap();
        assert_eq!(message.status, RuntimeMailboxMessageStatus::Pending);
        assert!(message.claimed_at.is_none());
    }
}
#[test]
fn lifecycle_thread_id_roundtrips_both_ways_and_stays_pending_on_coordination_take() {
    let t = tempfile::tempdir().unwrap();
    let source_db = t
        .path()
        .join("source.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let thread_id = JsString::from("agent-waiting-for-input:child");
    let mut waiting = input("waiting-notice");
    waiting["message"]["kind"] = json!("system");
    waiting["message"]["body"] = json!("Worker is waiting for input.");
    waiting["message"]["threadId"] = js_json::to_value(&thread_id).unwrap();
    let mut ordinary = input("ordinary-message");
    ordinary["message"]["body"] = json!("Ordinary coordination mail");

    let source_waiting_id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([source_db.clone(), waiting.clone()]),
    )
    .as_f64()
    .unwrap() as i64;
    let source_ordinary_id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([source_db.clone(), ordinary.clone()]),
    )
    .as_f64()
    .unwrap() as i64;
    let native_waiting_id =
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&waiting).unwrap()).unwrap();
    let native_ordinary_id =
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&ordinary).unwrap()).unwrap();

    assert_waiting_notice_classification(
        &mut ts,
        &source_db,
        &native_db,
        source_waiting_id,
        native_waiting_id,
        &thread_id,
    );
    assert_ordinary_mail_classification(&mut ts, &source_db, &native_db, source_ordinary_id, native_ordinary_id);
    step(&mut ts, "registerSelf", json!([source_db.clone(), address(), null]));
    register_runtime_mailbox_listener(&native_db, &address(), std::process::id(), None, Default::default()).unwrap();
    let source_taken = step(&mut ts, "takeCoordination", json!([source_db.clone(), address(), 10]));
    assert_eq!(source_taken.as_array().unwrap().len(), 1);
    assert_eq!(source_taken[0]["body"], json!("Ordinary coordination mail"));
    let native_taken = take_runtime_mailbox_messages_for_delivery(
        &native_db,
        &address(),
        |message| Ok(is_runtime_coordination_mailbox_message(message)),
        10,
    )
    .unwrap();
    assert_eq!(native_taken.len(), 1);
    assert_eq!(native_taken[0].body, JsString::from("Ordinary coordination mail"));

    let source_rows = call(&mut ts, "listRuntimeMailboxMessages", json!([source_db]));
    let source_rows = source_rows.as_array().unwrap();
    let source_notice = source_rows
        .iter()
        .find(|message| message["threadId"] == js_json::to_value(&thread_id).unwrap())
        .unwrap();
    let source_ordinary = source_rows
        .iter()
        .find(|message| message["storeRef"]["messageId"] == json!("ordinary-message"))
        .unwrap();
    assert_eq!(source_notice["status"], json!("pending"));
    assert_eq!(source_ordinary["status"], json!("claimed"));

    let native_rows = list_runtime_mailbox_messages(&native_db).unwrap();
    let native_notice = native_rows
        .iter()
        .find(|message| message.thread_id.as_ref() == Some(&thread_id))
        .unwrap();
    let native_ordinary = native_rows
        .iter()
        .find(|message| message.store_ref.message_id == "ordinary-message")
        .unwrap();
    assert_eq!(native_notice.status, RuntimeMailboxMessageStatus::Pending);
    assert_eq!(native_ordinary.status, RuntimeMailboxMessageStatus::Claimed);
}

fn assert_waiting_notice_classification(
    ts: &mut oracle::TsOracle,
    source_db: &str,
    native_db: &str,
    source_waiting_id: i64,
    native_waiting_id: i64,
    thread_id: &JsString,
) {
    let source_written_notice = call(ts, "readRuntimeMailboxMessage", json!([source_db, source_waiting_id]));
    let rust_read_notice = read_runtime_mailbox_message(source_db, source_waiting_id)
        .unwrap()
        .unwrap();
    assert_eq!(source_written_notice["threadId"], js_json::to_value(thread_id).unwrap());
    assert_eq!(rust_read_notice.thread_id.as_ref(), Some(thread_id));
    assert!(!is_runtime_coordination_mailbox_message(&rust_read_notice));
    assert_eq!(
        call(
            ts,
            "isRuntimeCoordinationMailboxMessage",
            json!([source_written_notice.clone()]),
        ),
        json!(false)
    );

    let native_written_notice = read_runtime_mailbox_message(native_db, native_waiting_id)
        .unwrap()
        .unwrap();
    let ts_read_notice = call(ts, "readRuntimeMailboxMessage", json!([native_db, native_waiting_id]));
    assert_eq!(native_written_notice.thread_id.as_ref(), Some(thread_id));
    assert_eq!(ts_read_notice["threadId"], js_json::to_value(thread_id).unwrap());
    assert!(!is_runtime_coordination_mailbox_message(&native_written_notice));
    assert_eq!(
        call(ts, "isRuntimeCoordinationMailboxMessage", json!([ts_read_notice])),
        json!(false)
    );
}

fn assert_ordinary_mail_classification(
    ts: &mut oracle::TsOracle,
    source_db: &str,
    native_db: &str,
    source_ordinary_id: i64,
    native_ordinary_id: i64,
) {
    let source_ordinary = call(ts, "readRuntimeMailboxMessage", json!([source_db, source_ordinary_id]));
    let rust_read_ordinary = read_runtime_mailbox_message(source_db, source_ordinary_id)
        .unwrap()
        .unwrap();
    let native_ordinary = read_runtime_mailbox_message(native_db, native_ordinary_id)
        .unwrap()
        .unwrap();
    let ts_read_ordinary = call(ts, "readRuntimeMailboxMessage", json!([native_db, native_ordinary_id]));
    assert!(source_ordinary.get("threadId").is_none());
    assert!(ts_read_ordinary.get("threadId").is_none());
    assert!(rust_read_ordinary.thread_id.is_none());
    assert!(native_ordinary.thread_id.is_none());
    assert!(is_runtime_coordination_mailbox_message(&rust_read_ordinary));
    assert!(is_runtime_coordination_mailbox_message(&native_ordinary));
    assert_eq!(
        call(ts, "isRuntimeCoordinationMailboxMessage", json!([source_ordinary]),),
        json!(true)
    );
    assert_eq!(
        call(ts, "isRuntimeCoordinationMailboxMessage", json!([ts_read_ordinary]),),
        json!(true)
    );
}
#[test]
fn store_ref_message_id_filters_terminal_lifecycle_notices() {
    let t = tempfile::tempdir().unwrap();
    let source_db = t
        .path()
        .join("source.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut terminal = input("terminal:child");
    terminal["message"]["id"] = json!("ordinary-payload-id");
    terminal["message"]["kind"] = json!("system");
    terminal["message"]["body"] = json!("Child completed.");

    call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([source_db.clone(), terminal.clone()]),
    );
    let rust_source_notice = list_runtime_mailbox_messages(&source_db)
        .unwrap()
        .into_iter()
        .next()
        .expect("source lifecycle message");
    let source_id = rust_source_notice.id;
    let native_id =
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&terminal).unwrap()).unwrap();

    let source_notice = call(
        &mut ts,
        "readRuntimeMailboxMessage",
        json!([source_db.clone(), source_id]),
    );
    assert_eq!(source_notice["storeRef"]["messageId"], json!("terminal:child"));
    assert!(!is_runtime_coordination_mailbox_message(&rust_source_notice));
    assert_eq!(
        call(&mut ts, "isRuntimeCoordinationMailboxMessage", json!([source_notice]),),
        json!(false)
    );

    let native_notice = read_runtime_mailbox_message(&native_db, native_id).unwrap().unwrap();
    let ts_native_notice = call(
        &mut ts,
        "readRuntimeMailboxMessage",
        json!([native_db.clone(), native_id]),
    );
    assert!(!is_runtime_coordination_mailbox_message(&native_notice));
    assert_eq!(
        call(
            &mut ts,
            "isRuntimeCoordinationMailboxMessage",
            json!([ts_native_notice]),
        ),
        json!(false)
    );
}

#[test]
fn session_scoped_mailbox_listing_matches_frozen_both_ways() {
    let t = tempfile::tempdir().unwrap();
    let source_db = t
        .path()
        .join("source.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let own_path = JsString::from("/fixture/own.jsonl");
    let other_path = JsString::from("/fixture/other.jsonl");
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let mut own_pending = input("own-pending");
    own_pending["storeRef"]["sessionPath"] = js_json::to_value(&own_path).unwrap();
    let mut own_failed = input("own-failed");
    own_failed["storeRef"]["sessionPath"] = js_json::to_value(&own_path).unwrap();
    own_failed["message"]["status"] = json!("failed");
    own_failed["message"]["error"] = json!("fixture failure");
    let mut unrelated = input("unrelated");
    unrelated["storeRef"]["sessionPath"] = js_json::to_value(&other_path).unwrap();
    let records = [own_pending, own_failed, unrelated];

    for data in &records {
        call(
            &mut ts,
            "enqueueStoredRuntimeMailboxMessage",
            json!([source_db.clone(), data.clone()]),
        );
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(data).unwrap()).unwrap();
    }

    step(&mut ts, "registerSelf", json!([source_db.clone(), address(), null]));
    register(&native_db, None);
    let source_claimed = call(
        &mut ts,
        "claimRuntimeMailboxMessages",
        json!([source_db.clone(), address(), 1]),
    );
    assert_eq!(source_claimed.as_array().unwrap().len(), 1);
    assert_eq!(
        claim_runtime_mailbox_messages(&native_db, &address(), 1).unwrap().len(),
        1
    );

    let source_rows = call(
        &mut ts,
        "listRuntimeMailboxMessagesForSession",
        json!([source_db.clone(), own_path.clone()]),
    );
    let source_ids = source_rows
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["storeRef"]["messageId"].as_string().unwrap().clone())
        .collect::<Vec<_>>();
    assert_eq!(
        source_ids,
        vec![JsString::from("own-pending"), JsString::from("own-failed")]
    );
    assert_eq!(source_rows[0]["status"], json!("claimed"));
    assert_eq!(source_rows[1]["status"], json!("failed"));

    let rust_rows_from_source = list_runtime_mailbox_messages_for_session(&source_db, own_path.clone()).unwrap();
    assert_eq!(
        rust_rows_from_source
            .iter()
            .map(|message| message.store_ref.message_id.clone())
            .collect::<Vec<_>>(),
        vec![JsString::from("own-pending"), JsString::from("own-failed")]
    );
    assert_eq!(rust_rows_from_source[0].status, RuntimeMailboxMessageStatus::Claimed);
    assert_eq!(rust_rows_from_source[1].status, RuntimeMailboxMessageStatus::Failed);

    let rust_rows = list_runtime_mailbox_messages_for_session(&native_db, own_path.clone()).unwrap();
    let ts_rows_from_native = call(
        &mut ts,
        "listRuntimeMailboxMessagesForSession",
        json!([native_db, own_path]),
    );
    let rust_ids = rust_rows
        .iter()
        .map(|message| message.store_ref.message_id.clone())
        .collect::<Vec<_>>();
    let ts_ids = ts_rows_from_native
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["storeRef"]["messageId"].as_string().unwrap().clone())
        .collect::<Vec<_>>();
    assert_eq!(rust_ids, ts_ids);
    assert_eq!(
        rust_ids,
        vec![JsString::from("own-pending"), JsString::from("own-failed")]
    );
    assert_eq!(rust_rows[0].status, RuntimeMailboxMessageStatus::Claimed);
    assert_eq!(rust_rows[1].status, RuntimeMailboxMessageStatus::Failed);
    assert_eq!(ts_rows_from_native[0]["status"], json!("claimed"));
    assert_eq!(ts_rows_from_native[1]["status"], json!("failed"));
}
#[test]
fn runtime_mailbox_read_projects_kind_status_and_checkpoint_like_frozen() {
    let t = tempfile::tempdir().unwrap();
    let db_path = t.path().join("control.sqlite");
    let db = db_path.to_str().expect("utf-8 test path");
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("projection")]),
    )
    .as_f64()
    .unwrap() as i64;
    let patch_payload = |ts: &mut oracle::TsOracle, patch: &Value| {
        let patch = js_json::stringify_lossless(patch);
        let sql = "UPDATE multi_agent_mailbox_messages SET data=json_patch(data,?) WHERE rowid=? RETURNING rowid";
        assert_eq!(
            step(ts, "fixtureSql", json!([db, sql, [patch, id]])),
            json!([{"rowid": id}])
        );
    };
    let read = "readRuntimeMailboxMessage";
    let known = [
        ("message", "pending", None),
        ("ask", "claimed", None),
        ("reply", "failed", None),
        ("parent_request", "pending", None),
        ("system", "pending", None),
        ("steer", "pending", Some("next_model_call")),
        ("steer", "pending", Some("after_tool_result")),
        ("steer", "pending", Some("when_waiting")),
        ("steer", "pending", None),
    ];
    let cases = known
        .into_iter()
        .map(|fields| (fields, fields))
        .chain([(("通知", "échec", None), ("message", "failed", None))]);
    for ((stored_kind, stored_status, stored_checkpoint), (kind, status, checkpoint)) in cases {
        let patch = json!({"kind": stored_kind, "status": stored_status, "targetCheckpoint": stored_checkpoint});
        patch_payload(&mut ts, &patch);
        let source = call(&mut ts, read, json!([db, id]));
        let native = read_runtime_mailbox_message(db, id).unwrap().unwrap();
        assert_eq!(source["kind"], json!(kind), "{patch:?}");
        assert_eq!(source["status"], json!(status), "{patch:?}");
        assert_eq!(
            source.get("targetCheckpoint").cloned(),
            checkpoint.map(|value| json!(value)),
            "{patch:?}"
        );
        assert_eq!(js_json::to_value(&native).unwrap(), source, "{patch:?}");
    }

    patch_payload(
        &mut ts,
        &json!({"kind":"steer", "status":"pending", "targetCheckpoint":"inconnu"}),
    );
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[read,[db,id]]}]}));
    let result = &response["output"][0];
    assert_eq!(result["ok"], json!(false), "{response:?}");
    let expected =
        JsString::from("Invalid steering checkpoint at multi_agent_mailbox_messages:/fixture/source.jsonl#projection");
    assert_eq!(result["error"]["message"].as_string(), Some(&expected));
    assert_eq!(read_runtime_mailbox_message(db, id).unwrap_err().message(), &expected);
}
#[test]
fn invalid_thread_id_error_matches_frozen_source() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db.clone(), input("invalid-thread")]),
    )
    .as_f64()
    .unwrap() as i64;
    let updated = step(
        &mut ts,
        "fixtureSql",
        json!([
            db.clone(),
            "UPDATE multi_agent_mailbox_messages SET data=json_set(data,'$.threadId',42) WHERE rowid=? RETURNING rowid",
            [id]
        ]),
    );
    assert_eq!(updated.as_array().unwrap().len(), 1);

    let source_response = ts.request(&json!({
        "id": 1,
        "steps": [{"op":"call","args":["readRuntimeMailboxMessage",[db.clone(),id]]}]
    }));
    assert_eq!(source_response["output"][0]["ok"], json!(false));
    let source_error = source_response["output"][0]["error"]["message"]
        .as_string()
        .unwrap()
        .clone();
    let rust_error = read_runtime_mailbox_message(&db, id).unwrap_err();
    assert_eq!(rust_error.message(), &source_error);
    assert_eq!(
        source_error,
        JsString::from("Invalid threadId at multi_agent_mailbox_messages:/fixture/source.jsonl#invalid-thread")
    );
}
#[test]
fn foreign_host_cannot_claim_or_consume_local_session_collision() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut data = input("remote");
    data["recipientHost"] = json!("fixture-foreign-host");
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, data]))
        .as_f64()
        .unwrap() as i64;
    register(&db, None);
    assert!(claim_runtime_mailbox_messages(&db, &address(), 20).unwrap().is_empty());
    let store_ref: RuntimeMailboxStoreRef = js_json::from_value(&input("remote")["storeRef"].clone()).unwrap();
    assert_eq!(
        consume_runtime_mailbox_message_by_store_ref(&db, &store_ref).unwrap(),
        0
    );
    assert_eq!(
        call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]))["status"],
        json!("pending")
    );
}
#[test]
fn creation_age_not_update_age_expires_peer_rows() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, input("old")]))
        .as_f64()
        .unwrap() as i64;
    let old = pi_coding_agent::utils::iso_time::format_iso_millis(
        pi_js_compat::date::js_now_millis() as i64 - 2 * 86_400_000,
    );
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "UPDATE multi_agent_mailbox_messages SET data=json_set(data,'$.createdAt',?) WHERE rowid=? RETURNING rowid",
            [old, id]
        ]),
    );
    assert!(read_runtime_mailbox_message(&db, id).unwrap().is_none());
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}
#[test]
fn dead_owned_ts_claim_with_durable_complete_record_is_deleted_not_requeued() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let data = input("accepted");
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, data]))
        .as_f64()
        .unwrap() as i64;
    let owner_identity: pi_coding_agent::core::runtime_process::ProcessIdentity = js_json::from_value(
        &js_json::parse_lossless(
            step(&mut ts, "registerSelf", json!([db, address(), null]))
                .as_string()
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        call(&mut ts, "claimRuntimeMailboxMessages", json!([db, address(), 20]))[0]["status"],
        json!("claimed")
    );
    let wire = js_json::stringify_lossless(&json!({"mailboxStoreRefs":[input("accepted")["storeRef"].clone()]}));
    let path = step(
        &mut ts,
        "createReceipt",
        json!([t.path().join("recipient"), wire, true]),
    )
    .as_string()
    .unwrap()
    .to_owned();
    drop(ts); // owned fixture process exits before replacement registration/recovery
    fixture_process::wait_for_owned_fixture_exit(&owner_identity);
    register(&db, Some(&JsString::from(&path)));
    assert!(
        read_runtime_mailbox_message(&db, id).unwrap().is_none(),
        "durably accepted claim must not replay"
    );
}

#[test]
fn null_birth_defaults_once_and_unknown_status_projects_failed_not_throw() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut data = input("null");
    data["message"]["createdAt"] = Value::Null;
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, data]))
        .as_f64()
        .unwrap() as i64;
    assert_eq!(
        enqueue_stored_runtime_mailbox_message(&db, &js_json::from_value(&data).unwrap()).unwrap(),
        id
    );
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "UPDATE multi_agent_mailbox_messages SET data=json_set(data,'$.status','delivered','$.senderHost','fixture-peer') WHERE rowid=? RETURNING rowid",
            [id]
        ]),
    );
    let peer = call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]));
    assert_eq!(peer["status"], json!("failed"));
    assert_eq!(
        js_json::to_value(&read_runtime_mailbox_message(&db, id).unwrap().unwrap()).unwrap(),
        peer
    );
}

#[test]
fn zero_delivery_limit_leaves_source_and_native_rows_pending() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("zero1")]),
    );
    call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("zero2")]),
    );
    step(&mut ts, "registerSelf", json!([db, address(), null]));
    let taken = step(&mut ts, "takeAll", json!([db, address(), 0]));
    assert!(taken.as_array().unwrap().is_empty());
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    for id in ["zero1", "zero2"] {
        enqueue_stored_runtime_mailbox_message(&native_db, &js_json::from_value(&input(id)).unwrap()).unwrap();
    }
    register(&native_db, None);
    assert!(
        take_runtime_mailbox_messages_for_delivery(&native_db, &address(), |_| Ok(true), 0)
            .unwrap()
            .is_empty()
    );
    let native_rows = list_runtime_mailbox_messages(&native_db).unwrap();
    assert_eq!(native_rows.len(), 2);
    assert!(
        native_rows
            .iter()
            .all(|row| row.status == RuntimeMailboxMessageStatus::Pending)
    );
}

#[test]
fn lone_surrogate_receipt_does_not_alias_a_replacement_character_db_key() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut data = input("surrogate");
    data["storeRef"]["sessionPath"] = json!("/fixture/�/source.jsonl");
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, data]))
        .as_f64()
        .unwrap() as i64;
    let owner_identity = js_json::from_value(
        &js_json::parse_lossless(
            step(&mut ts, "registerSelf", json!([db, address(), null]))
                .as_string()
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        call(&mut ts, "claimRuntimeMailboxMessages", json!([db, address(), 20]))[0]["status"],
        json!("claimed")
    );
    let wire = r#"{"mailboxStoreRefs":[{"sessionPath":"/fixture/\ud800/source.jsonl","messageId":"surrogate"}]}"#;
    let path = step(&mut ts, "createReceipt", json!([t.path().join("receipt"), wire, true]));
    step(&mut ts, "registerSelf", json!([db, address(), path]));
    drop(ts);
    fixture_process::wait_for_owned_fixture_exit(&owner_identity);
    register(&db, path.as_string());
    assert_eq!(
        read_runtime_mailbox_message(&db, id).unwrap().unwrap().status,
        RuntimeMailboxMessageStatus::Pending,
        "different UTF16 identities must not falsely delete the claim"
    );
    let mut peer = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut peer, "readRuntimeMailboxMessage", json!([db, id]))["status"],
        json!("pending")
    );
}

#[test]
fn empty_host_retry_matches_pinned_source_and_is_idempotent() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut data = input("empty-host");
    data["recipientHost"] = json!("");
    let response=ts.request(&json!({"id":1,"steps":[{"op":"call","args":["enqueueStoredRuntimeMailboxMessage",[db,data]]},{"op":"call","args":["enqueueStoredRuntimeMailboxMessage",[db,data]]}]}));
    assert_eq!(response["output"][0]["ok"], json!(true));
    assert_eq!(response["output"][1]["ok"], json!(true));
    assert_eq!(response["output"][1]["value"], response["output"][0]["value"]);
    let native_retry = enqueue_stored_runtime_mailbox_message(&db, &js_json::from_value(&data).unwrap()).unwrap();
    assert_eq!(json!(native_retry), response["output"][0]["value"]);
    step(&mut ts, "registerSelf", json!([db, address(), null]));
    assert_eq!(
        step(&mut ts, "takeAll", json!([db, address(), 1]))
            .as_array()
            .unwrap()
            .len(),
        1,
        "retries with an empty recipient host stay idempotent"
    );
}

#[test]
fn cas_payload_changed_by_source_actor_rejects_old_delivery_snapshot() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let data = input("source-race");
    let id = call(&mut ts, "enqueueStoredRuntimeMailboxMessage", json!([db, data]))
        .as_f64()
        .unwrap() as i64;
    register(&db, None);
    claim_runtime_mailbox_messages(&db, &address(), 1).unwrap();
    let before = read_runtime_mailbox_message_for_delivery(&db, id).unwrap().unwrap();
    assert!(before.payload_valid);
    let old = before.payload_data.unwrap();
    let mut changed = data["message"].clone();
    changed["body"] = json!("source changed after claim");
    call(
        &mut ts,
        "upsertMultiAgentMailboxMessage",
        json!([db, "/fixture/source.jsonl", "source-race", changed]),
    );
    assert!(!deliver_runtime_mailbox_message(&db, id, Some(&old)).unwrap());
    let peer = call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]));
    assert_eq!(peer["status"], json!("claimed"));
    assert_eq!(peer["body"], json!("source changed after claim"));
    let current = read_runtime_mailbox_message_for_delivery(&db, id).unwrap().unwrap();
    assert_ne!(current.payload_data.as_deref(), Some(old.as_str()));
    assert!(deliver_runtime_mailbox_message(&db, id, current.payload_data.as_deref()).unwrap());
    assert!(call(&mut ts, "readRuntimeMailboxMessage", json!([db, id])).is_null());
}

#[test]
fn foreign_claimant_fences_release_fail_and_delivery() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("owned-by-peer")]),
    )
    .as_f64()
    .unwrap() as i64;
    step(&mut ts, "registerSelf", json!([db, address(), null]));
    call(&mut ts, "claimRuntimeMailboxMessages", json!([db, address(), 1]));
    let read = read_runtime_mailbox_message_for_delivery(&db, id).unwrap().unwrap();
    assert!(!read.payload_valid);
    release_runtime_mailbox_message_claim(&db, id).unwrap();
    fail_runtime_mailbox_message(&db, id, "wrong owner").unwrap();
    assert!(!deliver_runtime_mailbox_message(&db, id, read.payload_data.as_deref()).unwrap());
    assert_eq!(
        call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]))["status"],
        json!("claimed")
    );
    call(&mut ts, "failRuntimeMailboxMessage", json!([db, id, "peer failure"]));
    assert_eq!(
        read_runtime_mailbox_message(&db, id).unwrap().unwrap().error.as_ref(),
        Some(&JsString::from("peer failure"))
    );
}

#[test]
fn rejected_recovery_callback_requeues_dead_claim_in_both_runtimes() {
    use std::sync::Arc;

    let t = tempfile::tempdir().unwrap();
    let source_db = t
        .path()
        .join("source.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let native_db = t
        .path()
        .join("native.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut owner = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_id = call(
        &mut owner,
        "enqueueStoredRuntimeMailboxMessage",
        json!([source_db.clone(), input("source-recovery")]),
    )
    .as_f64()
    .unwrap() as i64;
    let native_id = call(
        &mut owner,
        "enqueueStoredRuntimeMailboxMessage",
        json!([native_db.clone(), input("native-recovery")]),
    )
    .as_f64()
    .unwrap() as i64;
    let owner_identity: pi_coding_agent::core::runtime_process::ProcessIdentity = js_json::from_value(
        &js_json::parse_lossless(
            step(&mut owner, "registerSelf", json!([source_db.clone(), address(), null]))
                .as_string()
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    step(&mut owner, "registerSelf", json!([native_db.clone(), address(), null]));
    call(
        &mut owner,
        "claimRuntimeMailboxMessages",
        json!([source_db.clone(), address(), 1]),
    );
    call(
        &mut owner,
        "claimRuntimeMailboxMessages",
        json!([native_db.clone(), address(), 1]),
    );
    drop(owner);
    fixture_process::wait_for_owned_fixture_exit(&owner_identity);

    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    step(&mut source, "registerSelf", json!([source_db.clone(), address(), null]));
    assert_eq!(
        step(&mut source, "recoverUnaccepted", json!([source_db.clone(), address()])),
        json!(1)
    );

    register_runtime_mailbox_listener(
        &native_db,
        &address(),
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
    let is_accepted: Arc<RuntimeMailboxAcceptanceCheck> = Arc::new(|_| Ok(false));
    assert_eq!(
        recover_dead_runtime_mailbox_claims(&native_db, &address(), is_accepted.as_ref()).unwrap(),
        1
    );

    let source_after_source_recovery = call(
        &mut source,
        "readRuntimeMailboxMessage",
        json!([source_db.clone(), source_id]),
    );
    let source_after_native_recovery = call(
        &mut source,
        "readRuntimeMailboxMessage",
        json!([native_db.clone(), native_id]),
    );
    assert_eq!(source_after_source_recovery["status"], json!("pending"));
    assert_eq!(source_after_native_recovery["status"], json!("pending"));
    for (db, id) in [(&source_db, source_id), (&native_db, native_id)] {
        let message = read_runtime_mailbox_message(db, id).unwrap().unwrap();
        assert_eq!(message.status, RuntimeMailboxMessageStatus::Pending);
        assert!(message.claimed_at.is_none());
    }
}

#[test]
fn loaded_receipt_survives_later_transcript_corruption_during_recovery() {
    use std::io::Write;
    use std::sync::Arc;
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = call(
        &mut ts,
        "enqueueStoredRuntimeMailboxMessage",
        json!([db, input("parse-order")]),
    )
    .as_f64()
    .unwrap() as i64;
    let owner = js_json::from_value(
        &js_json::parse_lossless(
            step(&mut ts, "registerSelf", json!([db, address(), null]))
                .as_string()
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    call(&mut ts, "claimRuntimeMailboxMessages", json!([db, address(), 1]));
    let wire = serde_json::to_string(&json!({"mailboxStoreRefs":[input("parse-order")["storeRef"]]})).unwrap();
    let path = step(&mut ts, "createReceipt", json!([t.path().join("receipt"), wire, true]));
    step(&mut ts, "registerSelf", json!([db, address(), path]));
    let source_entries = step(&mut ts, "readEntries", json!([path]));
    assert_eq!(
        step(&mut ts, "acceptedRef", json!([path, input("parse-order")["storeRef"]])),
        json!(true)
    );
    let session_path = path.as_string().unwrap();
    let session = pi_coding_agent::core::session_manager::SessionManager::open(session_path, None, None).unwrap();
    let entries = session.get_entries();
    std::fs::OpenOptions::new()
        .append(true)
        .open(encode_node_utf8(path.as_string().unwrap()))
        .unwrap()
        .write_all(b"{malformed\n")
        .unwrap();
    drop(ts);
    fixture_process::wait_for_owned_fixture_exit(&owner);
    let is_accepted: Arc<RuntimeMailboxAcceptanceCheck> = Arc::new(move |store_ref| {
        pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted(&entries, store_ref)
    });
    register_runtime_mailbox_listener(
        &db,
        &address(),
        std::process::id(),
        Some(session_path),
        RuntimeMailboxRegistrationOptions {
            is_mailbox_store_ref_accepted: Some(is_accepted),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(read_runtime_mailbox_message(&db, id).unwrap().is_none());
    assert_eq!(
        source_entries.as_array().unwrap().len(),
        1,
        "the source callback checks the entries that were loaded before the file changed"
    );
    let mut peer = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert!(call(&mut peer, "readRuntimeMailboxMessage", json!([db, id])).is_null());
}

#[test]
fn raw_null_ref_recovery_obeys_some_short_circuit_order() {
    for matching_first in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let db = t
            .path()
            .join("control.sqlite")
            .to_str()
            .expect("utf-8 test path")
            .to_owned();
        let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
        let id = call(
            &mut ts,
            "enqueueStoredRuntimeMailboxMessage",
            json!([db, input("ref-order")]),
        )
        .as_f64()
        .unwrap() as i64;
        let owner = js_json::from_value(
            &js_json::parse_lossless(
                step(&mut ts, "registerSelf", json!([db, address(), null]))
                    .as_string()
                    .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        call(&mut ts, "claimRuntimeMailboxMessages", json!([db, address(), 1]));
        let valid = input("ref-order")["storeRef"].clone();
        let refs = if matching_first {
            json!([valid, null])
        } else {
            json!([null, valid])
        };
        let wire = serde_json::to_string(&json!({"mailboxStoreRefs":refs})).unwrap();
        let path = step(&mut ts, "createReceipt", json!([t.path().join("receipt"), wire, true]));
        step(&mut ts, "registerSelf", json!([db, address(), path]));
        drop(ts);
        fixture_process::wait_for_owned_fixture_exit(&owner);
        let entries =
            pi_coding_agent::core::session_manager::SessionManager::open(path.as_string().unwrap(), None, None)
                .unwrap()
                .get_entries();
        let recovered = register_runtime_mailbox_listener(
            &db,
            &address(),
            std::process::id(),
            path.as_string(),
            registration_options(entries),
        );
        if matching_first {
            recovered.unwrap();
            assert!(read_runtime_mailbox_message(&db, id).unwrap().is_none())
        } else {
            assert_eq!(
                recovered.unwrap_err().message(),
                "Cannot read properties of null (reading 'sessionPath')"
            );
            assert_eq!(
                read_runtime_mailbox_message(&db, id).unwrap().unwrap().status,
                RuntimeMailboxMessageStatus::Claimed
            );
        }
    }
}
