use pi_coding_agent::core::host_relay::{RelayFrame, parse_frame};
use pi_coding_agent::core::host_relay_store::*;
use pi_coding_agent::core::session_control_db::*;
use pi_coding_agent::core::supervisor_mail::queue_session_inspection_answer;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::{self, JsObject, JsValue};
use serde_json::{Value, json};
fn temp() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let path = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    (t, path)
}
fn input(id: &str) -> Value {
    json!({"kind":"reply","recipientHost":"peer","recipient":{"sessionId":"receiver","agentId":null},"sender":{"sessionId":"sender","agentId":null},"storeRef":{"sessionPath":"/fixture/s","messageId":id},"message":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":"payload","createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),"details":{"2":"index","nested":[9007199254740993u64,1e-7]}}})
}
fn counter(path: &str, key: &str) -> i64 {
    with_control_db(&JsString::from(path), |db| {
        Ok(db.query_row(
            "SELECT last_seen_id FROM shared_channel_cursors WHERE session_id = ?",
            [key],
            |row| row.get(0),
        )?)
    })
    .unwrap()
}

#[test]
fn inbound_collision_rolls_back_cursor_and_sequence_exhaustion_rolls_back_row() {
    let (_a, a) = temp();
    let (_b, b) = temp();
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(input("one")).unwrap();
    enqueue_stored_runtime_mailbox_message(&a, &input).unwrap();
    let first = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
        .unwrap()
        .unwrap();
    import_relay_mailbox(
        &JsString::from(&b),
        &JsString::from("origin"),
        &first,
        &JsString::from("peer"),
    )
    .unwrap();
    let mut conflict = first.clone();
    conflict.seq = 2;
    if let JsValue::Object(data) = &mut conflict.data {
        data.insert("body".into(), JsValue::String("conflict".into()));
    }
    assert!(
        import_relay_mailbox(
            &JsString::from(&b),
            &JsString::from("origin"),
            &conflict,
            &JsString::from("peer")
        )
        .unwrap_err()
        .to_string()
        .contains("collision")
    );
    assert_eq!(counter(&b, "relay-in:origin"), 1);
    ack_relay_mailbox(&JsString::from(&a), &first).unwrap();
    with_control_db(&JsString::from(&a), |db| {
        db.execute(
            "UPDATE shared_channel_cursors SET last_seen_id = 9007199254740991 WHERE session_id = 'relay-out:peer'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let mut next = input;
    next.store_ref.message_id = "two".into();
    next.message["id"] = pi_js_compat::js_json!("two");
    enqueue_stored_runtime_mailbox_message(&a, &next).unwrap();
    assert!(
        next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
            .unwrap_err()
            .to_string()
            .contains("exhausted")
    );
    let raw = with_control_db(&JsString::from(&a), |db| {
        Ok(db.query_row("SELECT data FROM multi_agent_mailbox_messages", [], |r| {
            r.get::<_, String>(0)
        })?)
    })
    .unwrap();
    assert!(!raw.contains("relaySeq"));
}

#[test]
fn parser_preserves_lossless_nested_payload_wire() {
    let wire =
        r#"{"type":"mailbox","seq":1,"sessionPath":"/s","messageId":"m","data":{"body":"\ud800","\udc00":1e400}}"#;
    let parsed = parse_frame(&js_json::parse_lossless(wire).unwrap()).unwrap();
    let round = parse_frame(&js_json::parse_lossless(parsed.to_wire()).unwrap()).unwrap();
    // JSON.stringify maps Infinity to null, exactly like the frozen transport.
    if let RelayFrame::Mailbox(message) = round {
        assert_eq!(
            js_json::stringify_lossless(&message.data),
            r#"{"body":"\ud800","\udc00":null}"#
        );
    } else {
        panic!("mailbox expected")
    }
    assert!(matches!(parsed, RelayFrame::Mailbox(_)));
}

#[test]
fn session_names_answer_uses_the_fixture_lookup_callback() {
    let (_directory, path) = temp();
    let control_db_path = JsString::from(path);
    let peer = JsString::from("origin");
    let recipient_session_id = JsString::from("name-lookup-fixture-1");
    let request_body = JsString::from(
        json!({
            "type":"supervisor_inspect_names",
            "replyTo":{"sessionId":"inspector","agentId":null,"requestId":"fixture-1"},
            "sessionIds":["fixture-session","missing-session"]
        })
        .to_string(),
    );
    let expected_ids = [JsString::from("fixture-session"), JsString::from("missing-session")];

    queue_session_inspection_answer(
        &control_db_path,
        &peer,
        &recipient_session_id,
        &request_body,
        |_| {
            Err(ControlDbError::new(
                "Name-only inspection must not describe a transcript",
            ))
        },
        |session_ids| {
            assert_eq!(session_ids, expected_ids.as_slice());
            let mut names = JsObject::new();
            names.insert("fixture-session".into(), JsValue::String("Fixture worker".into()));
            Ok(names)
        },
    )
    .unwrap();

    let reply = next_relay_mailbox(&control_db_path, &peer, None).unwrap().unwrap();
    assert_eq!(
        reply.message_id,
        "supervisor_inspect_names_reply:inspector:main:fixture-1:inspection"
    );
    assert_eq!(reply.data.get("kind").and_then(JsValue::as_string).unwrap(), "system");
    let body = reply.data.get("body").and_then(JsValue::as_string).unwrap();
    let reply: Value = serde_json::from_str(&body.to_utf8_lossy()).unwrap();
    assert_eq!(reply["response"]["text"], "");
    assert_eq!(
        reply["response"]["sessionNames"],
        json!({"fixture-session":"Fixture worker"})
    );
}

#[path = "host_relay_store/remote_parent.rs"]
mod remote_parent;
