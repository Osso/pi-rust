//! Frozen TS ↔ Rust persistence, sequencing, collision rollback, and channel-origin behavior.
use crate::shared_oracle as oracle;
use pi_coding_agent::core::host_relay::{RelayFrame, parse_frame};
use pi_coding_agent::core::host_relay_store::*;
use pi_coding_agent::core::session_control_db::*;
use pi_coding_agent::core::supervisor_mail::queue_session_inspection_answer;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::{self, JsObject, JsValue};
use serde_json::{Value, json};
fn call(ts: &mut oracle::TsOracle, op: &str, name: &str, args: Value) -> String {
    let r = ts.request(&json!({"op":op,"fn":name,"args":args.to_string()}));
    assert_eq!(r["ok"], true, "{r}");
    r["wire"].as_str().unwrap().to_owned()
}
fn wire_call(ts: &mut oracle::TsOracle, op: &str, name: &str, args: &str) -> String {
    let r = ts.request(&json!({"op":op,"fn":name,"args":args}));
    assert_eq!(r["ok"], true, "{r}");
    r["wire"].as_str().unwrap().into()
}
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
fn frozen_counter(ts: &mut oracle::TsOracle, path: &str, key: &str) -> i64 {
    let query = format!(
        "SELECT last_seen_id FROM shared_channel_cursors WHERE session_id = '{}' AND agent_id_key = ''",
        key
    );
    let result = ts.request(&json!({"op":"raw","path":path,"args":query}));
    assert_eq!(result["ok"], true, "{result}");
    let rows: Value = serde_json::from_str(result["wire"].as_str().unwrap()).unwrap();
    rows[0]["last_seen_id"].as_i64().unwrap()
}
fn relay_mailbox(id: &str, data: Value) -> RelayMailbox {
    RelayMailbox {
        seq: 1,
        session_path: "/fixture/source".into(),
        message_id: id.into(),
        data: js_json::parse_lossless(data.to_string()).unwrap(),
    }
}
fn frozen_import(ts: &mut oracle::TsOracle, path: &str, peer: &str, host: &str, message: &RelayMailbox) {
    let frame = RelayFrame::Mailbox(message.clone()).to_wire();
    wire_call(
        ts,
        "store",
        "importRelayMailbox",
        &format!("[{},{},{},{}]", json!(path), json!(peer), frame, json!(host)),
    );
}
fn frozen_next(ts: &mut oracle::TsOracle, path: &str, peer: &str) -> JsValue {
    let wire = call(ts, "store", "nextRelayMailbox", json!([path, peer]));
    js_json::parse_lossless(&wire).unwrap()
}
fn normalize_created_at(value: &mut JsValue) {
    if let Some(data) = value.get_mut("data").and_then(JsValue::as_object_mut) {
        data.insert("createdAt".into(), JsValue::String("normalized-time".into()));
    }
}
#[test]
fn ts_store_rust_sequence_ts_ack_and_lossless_inbound_replay() {
    let (_a, a) = temp();
    let (_b, b) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let raw = json!([a, input("one")])
        .to_string()
        .replace("\"payload\"", r#""payload\ud800""#)
        .replace("\"nested\"", r#""key\udc00""#);
    wire_call(&mut ts, "db", "enqueueStoredRuntimeMailboxMessage", &raw);
    for id in ["two", "three"] {
        call(
            &mut ts,
            "db",
            "enqueueStoredRuntimeMailboxMessage",
            json!([a, input(id)]),
        );
    }
    let first_ts = call(&mut ts, "store", "nextRelayMailbox", json!([a, "peer"]));
    let first = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
        .unwrap()
        .unwrap();
    assert_eq!(RelayFrame::Mailbox(first.clone()).to_wire(), first_ts);
    assert!(first_ts.contains(r"\ud800"));
    assert!(first_ts.contains(r"\udc00"));
    assert_eq!(
        next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None).unwrap(),
        Some(first.clone())
    );
    let mut changed = first.clone();
    if let JsValue::Object(data) = &mut changed.data {
        data.insert("body".into(), JsValue::String("changed".into()));
    }
    ack_relay_mailbox(&JsString::from(&a), &changed).unwrap();
    assert!(
        next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
            .unwrap()
            .is_some()
    );
    assert_first_inbound_replay(&mut ts, &a, &b, &first);
    let second = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
        .unwrap()
        .unwrap();
    assert_eq!(second.seq, 2);
    let second_wire = RelayFrame::Mailbox(second.clone()).to_wire();
    assert_eq!(
        call(&mut ts, "store", "nextRelayMailbox", json!([a, "peer"])),
        second_wire
    );
    wire_call(
        &mut ts,
        "store",
        "importRelayMailbox",
        &format!("[{},{},{},{}]", json!(b), json!("origin"), second_wire, json!("peer")),
    );
    assert_eq!(list_runtime_mailbox_messages(&b).unwrap()[0].body, "payload");
    import_relay_mailbox(
        &JsString::from(&b),
        &JsString::from("origin"),
        &second,
        &JsString::from("peer"),
    )
    .unwrap();
    assert_eq!(counter(&b, "relay-in:origin"), 2);
    ack_relay_mailbox(&JsString::from(&a), &second).unwrap();
    let third = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
        .unwrap()
        .unwrap();
    assert_eq!(third.seq, 3);
    assert_eq!(third.message_id, "three");
    assert_eq!(counter(&a, "relay-out:peer"), 3);
}

fn assert_first_inbound_replay(ts: &mut oracle::TsOracle, a: &str, b: &str, first: &RelayMailbox) {
    import_relay_mailbox(
        &JsString::from(b),
        &JsString::from("origin"),
        first,
        &JsString::from("peer"),
    )
    .unwrap();
    let ts_in = call(ts, "db", "listRuntimeMailboxMessages", json!([b]));
    assert!(ts_in.contains(r"\ud800"), "{ts_in}");
    let row = with_control_db(&JsString::from(b), |db| {
        Ok(db.query_row("SELECT data FROM multi_agent_mailbox_messages", [], |r| {
            r.get::<_, String>(0)
        })?)
    })
    .unwrap();
    assert!(row.contains(r"\udc00"));
    assert!(!row.contains("recipientHost"));
    assert!(!row.contains("relaySeq"));
    assert!(row.contains(r#""senderHost":"origin""#));
    wire_call(
        ts,
        "store",
        "ackRelayMailbox",
        &format!("[{},{}]", json!(a), RelayFrame::Mailbox(first.clone()).to_wire()),
    );
    mark_runtime_mailbox_message_delivered(b, 1).unwrap();
    import_relay_mailbox(
        &JsString::from(b),
        &JsString::from("origin"),
        first,
        &JsString::from("peer"),
    )
    .unwrap();
    assert!(list_runtime_mailbox_messages(b).unwrap().is_empty());
}
#[test]
fn custom_kind_survives_frozen_queue_native_import_and_frozen_read() {
    let (_a, a) = temp();
    let (_b, b) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let receiver = RuntimeMailboxAddress {
        session_id: "receiver".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        JsString::from(&b),
        &receiver,
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    let mut queued = input("custom-kind");
    queued["kind"] = json!("custom");
    queued["message"]["kind"] = json!("custom");
    call(&mut ts, "db", "enqueueStoredRuntimeMailboxMessage", json!([a, queued]));
    let frozen = call(&mut ts, "store", "nextRelayMailbox", json!([a, "peer"]));
    let RelayFrame::Mailbox(mut message) = parse_frame(&js_json::parse_lossless(&frozen).unwrap()).unwrap() else {
        panic!("mailbox expected")
    };
    import_relay_mailbox(
        &JsString::from(&b),
        &JsString::from("origin"),
        &message,
        &JsString::from("peer"),
    )
    .unwrap();
    let read = ts.request(&json!({"op":"raw","path":b,"args":"SELECT data FROM multi_agent_mailbox_messages"}));
    assert_eq!(read["ok"], true, "{read}");
    let rows: Value = serde_json::from_str(read["wire"].as_str().unwrap()).unwrap();
    let canonical: Value = serde_json::from_str(rows[0]["data"].as_str().unwrap()).unwrap();
    assert_eq!(canonical["kind"], "custom");
    let before = with_control_db(&JsString::from(&b), |db| {
        Ok(
            db.query_row("SELECT data FROM multi_agent_mailbox_messages", [], |row| {
                row.get::<_, String>(0)
            })?,
        )
    })
    .unwrap();
    message.seq = 2;
    import_relay_mailbox(
        &JsString::from(&b),
        &JsString::from("origin"),
        &message,
        &JsString::from("peer"),
    )
    .unwrap();
    assert_eq!(counter(&b, "relay-in:origin"), 2);
    let after = with_control_db(&JsString::from(&b), |db| {
        Ok(
            db.query_row("SELECT data FROM multi_agent_mailbox_messages", [], |row| {
                row.get::<_, String>(0)
            })?,
        )
    })
    .unwrap();
    assert_eq!(before, after);
    wire_call(
        &mut ts,
        "store",
        "ackRelayMailbox",
        &format!("[{},{}]", json!(a), frozen),
    );
    assert_eq!(call(&mut ts, "db", "listRuntimeMailboxMessages", json!([a])), "[]");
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
fn channel_tail_origin_dedup_expiry_and_monotonic_cursors_match_frozen() {
    let (_a, a) = temp();
    let (_b, b) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let post = |body: &str| PostSharedChannelMessageInput {
        sender: RuntimeMailboxAddress {
            session_id: "sender".into(),
            agent_id: None,
        },
        body: body.into(),
    };
    post_shared_channel_message(&a, &post("old")).unwrap();
    assert!(
        next_relay_channel(
            &JsString::from(&a),
            &JsString::from("peer"),
            &JsString::from("origin"),
            RelayRole::Spoke
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(
        call(
            &mut ts,
            "store",
            "nextRelayChannel",
            json!([a, "peer", "origin", "spoke"])
        ),
        "null"
    );
    let id = post_shared_channel_message(&a, &post("new")).unwrap();
    let channel = next_relay_channel(
        &JsString::from(&a),
        &JsString::from("peer"),
        &JsString::from("origin"),
        RelayRole::Spoke,
    )
    .unwrap()
    .unwrap();
    assert_eq!(channel.frame.origin_id, id);
    assert_eq!(channel.cursor, id);
    let mut stored = channel.frame.to_value();
    stored
        .as_object_mut()
        .unwrap()
        .shift_insert(3, "cursor".into(), JsValue::Number(channel.cursor as f64));
    assert_eq!(
        js_json::stringify_lossless(&stored),
        call(
            &mut ts,
            "store",
            "nextRelayChannel",
            json!([a, "peer", "origin", "spoke"])
        )
    );
    import_relay_channel(&JsString::from(&b), &channel.frame).unwrap();
    call(
        &mut ts,
        "store",
        "importRelayChannel",
        json!([b, channel.frame.to_value().into_serde_lossy()]),
    );
    assert_eq!(
        list_shared_channel_messages_after(&b, 0, 100, i64::MAX).unwrap().len(),
        1
    );
    // Imported messages never echo to other peers, including after cursor reset.
    ack_relay_channel(&JsString::from(&b), &JsString::from("other"), 0).unwrap();
    assert!(
        next_relay_channel(
            &JsString::from(&b),
            &JsString::from("other"),
            &JsString::from("peer"),
            RelayRole::Spoke
        )
        .unwrap()
        .is_none()
    );
    call(&mut ts, "store", "ackRelayChannel", json!([a, "peer", id]));
    ack_relay_channel(&JsString::from(&a), &JsString::from("peer"), 0).unwrap();
    assert_eq!(counter(&a, "relay:peer"), id);
    assert!(
        next_relay_channel(
            &JsString::from(&a),
            &JsString::from("peer"),
            &JsString::from("origin"),
            RelayRole::Spoke
        )
        .unwrap()
        .is_none()
    );
    let mut expired = channel.frame;
    expired.origin_id += 10;
    expired.created_at = "2000-01-01T00:00:00.000Z".into();
    import_relay_channel(&JsString::from(&b), &expired).unwrap();
    assert_eq!(
        list_shared_channel_messages_after(&b, 0, 100, i64::MAX).unwrap().len(),
        1
    );
}
#[test]
fn forwarded_mailbox_preserves_origin_and_uses_new_link_sequence_in_both_runtimes() {
    let (_a, a) = temp();
    let (_h, hub) = temp();
    let (_c, dest) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let mut queued = input("forwarded");
    queued["recipientHost"] = json!("dest");
    call(&mut ts, "db", "enqueueStoredRuntimeMailboxMessage", json!([a, queued]));
    // A spoke selects any non-local destination, even when its peer is the hub.
    let expected = call(&mut ts, "store", "nextRelayMailbox", json!([a, "hub", "origin"]));
    let first = next_relay_mailbox(&a.as_str().into(), &"hub".into(), Some(&"origin".into()))
        .unwrap()
        .unwrap();
    assert_eq!(RelayFrame::Mailbox(first.clone()).to_wire(), expected);
    import_relay_mailbox(&hub.as_str().into(), &"origin".into(), &first, &"hub".into()).unwrap();
    // A duplicate must not insert a second forwarding row.
    frozen_import(&mut ts, &hub, "origin", "hub", &first);
    let forwarded = frozen_next(&mut ts, &hub, "dest");
    let native = next_relay_mailbox(&hub.as_str().into(), &"dest".into(), None)
        .unwrap()
        .unwrap();
    assert_eq!(forwarded, RelayFrame::Mailbox(native.clone()).to_value());
    assert_eq!(native.session_path, "relay:origin:/fixture/s");
    assert_eq!(native.data.get("senderHost"), Some(&JsValue::String("origin".into())));
    frozen_import(&mut ts, &dest, "hub", "dest", &native);
    assert_eq!(
        list_runtime_mailbox_messages(&dest).unwrap()[0].sender_host,
        Some("origin".into())
    );
    ack_relay_mailbox(&hub.as_str().into(), &native).unwrap();
    assert!(list_runtime_mailbox_messages(&hub).unwrap().is_empty());
    // Reverse import direction: native-produced row is forwarded and consumed by the frozen store.
    ack_relay_mailbox(&a.as_str().into(), &first).unwrap();
    let mut queued = input("reverse");
    queued["recipientHost"] = json!("dest");
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(queued).unwrap();
    enqueue_stored_runtime_mailbox_message(&a, &input).unwrap();
    let next = next_relay_mailbox(&a.as_str().into(), &"hub".into(), Some(&"origin".into()))
        .unwrap()
        .unwrap();
    frozen_import(&mut ts, &hub, "origin", "hub", &next);
    let reverse = next_relay_mailbox(&hub.as_str().into(), &"dest".into(), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        frozen_next(&mut ts, &hub, "dest"),
        RelayFrame::Mailbox(reverse.clone()).to_value()
    );
    assert_eq!(reverse.seq, 2);
    import_relay_mailbox(&dest.as_str().into(), &"hub".into(), &reverse, &"dest".into()).unwrap();
    assert_eq!(
        list_runtime_mailbox_messages(&dest).unwrap()[1].sender_host,
        Some("origin".into())
    );
}

#[test]
fn newly_allocated_invalid_sequence_rolls_back_like_frozen() {
    let (_a, a) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    call(
        &mut ts,
        "db",
        "enqueueStoredRuntimeMailboxMessage",
        json!([a, input("bad-counter")]),
    );
    with_control_db(&JsString::from(&a),|db|{db.execute("INSERT INTO shared_channel_cursors(session_id,agent_id_key,last_seen_id,updated_at) VALUES ('relay-out:peer','',-1,'fixture')",[])?;Ok(())}).unwrap();
    let expected = ts.request(&json!({"op":"store","fn":"nextRelayMailbox","args":json!([a,"peer"]).to_string()}));
    assert_eq!(expected["ok"], false);
    let error = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None).unwrap_err();
    assert_eq!(expected["error"], error.to_string());
    assert_eq!(counter(&a, "relay-out:peer"), -1);
}

#[test]
fn invalid_stored_sequence_and_expired_rows_match_frozen() {
    let (_a, a) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    call(
        &mut ts,
        "db",
        "enqueueStoredRuntimeMailboxMessage",
        json!([a, input("bad")]),
    );
    for value in ["null", "0", "-1", "1.5", "9007199254740992", "\"1\""] {
        with_control_db(&JsString::from(&a), |db| {
            db.execute(
                "UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.relaySeq', json(?))",
                [value],
            )?;
            Ok(())
        })
        .unwrap();
        let rust = next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
            .unwrap_err()
            .to_string();
        let peer = ts.request(&json!({"op":"store","fn":"nextRelayMailbox","args":json!([a,"peer"]).to_string()}));
        assert_eq!(peer["ok"], false);
        assert_eq!(peer["error"], rust);
    }
    with_control_db(&JsString::from(&a), |db| {
        db.execute(
            "UPDATE multi_agent_mailbox_messages SET data = json_set(data, '$.createdAt', '2000-01-01T00:00:00.000Z')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(
        next_relay_mailbox(&JsString::from(&a), &JsString::from("peer"), None)
            .unwrap()
            .is_none()
    );
    assert_eq!(call(&mut ts, "store", "nextRelayMailbox", json!([a, "peer"])), "null");
}
#[test]
fn text_validation_preserves_utf16_like_frozen() {
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    for wire in [
        r#""a\ud800""#,
        r#""\udc00""#,
        r#"" plain ""#,
        r#""""#,
        r#""\ufeff\u00a0""#,
        "null",
        "1",
        "[]",
        "{}",
    ] {
        let value = js_json::parse_lossless(wire).unwrap();
        for nullable in [false, true] {
            let name = if nullable { "nullableText" } else { "requireText" };
            let actual = if nullable {
                nullable_text(Some(&value), "fixture").map(|v| v.map(JsValue::String).unwrap_or(JsValue::Null))
            } else {
                require_text(Some(&value), "fixture").map(JsValue::String)
            };
            let expected = ts.request(&json!({"op":"store","fn":name,"args":format!("[{wire},\"fixture\"]")}));
            match actual {
                Ok(value) => {
                    assert_eq!(expected["ok"], true, "{expected}");
                    assert_eq!(expected["wire"], js_json::stringify_lossless(&value));
                }
                Err(error) => {
                    assert_eq!(expected["ok"], false);
                    assert_eq!(expected["error"], error.to_string());
                }
            }
        }
    }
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
fn expired_inspection_advances_cursor_without_reply_and_fresh_inspection_is_answered() {
    let (_frozen_dir, frozen_path) = temp();
    let (_native_dir, native_path) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    assert_expired_mail_is_not_delivered(&mut ts, &frozen_path, &native_path);
    let (_frozen_inspect_dir, frozen_inspect_path) = temp();
    let (_native_inspect_dir, native_inspect_path) = temp();
    assert_expired_inspection_has_no_reply(&mut ts, &frozen_inspect_path, &native_inspect_path);
    let fresh_id = "supervisor_inspect:supervisor-session:main:inspection-2";
    let fresh_body = json!({
        "type":"supervisor_inspect",
        "replyTo":{"sessionId":"supervisor-session","agentId":null,"requestId":"inspection-2"}
    })
    .to_string();
    let mut fresh_inspection = relay_mailbox(
        fresh_id,
        json!({
            "id":fresh_id,
            "kind":"message",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":fresh_body,
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
            "recipientHost":"fixture-local",
            "recipientSessionId":"worker-session",
            "recipientAgentId":null,
            "senderSessionId":"supervisor-session",
            "senderAgentId":null,
            "relaySeq":2
        }),
    );
    fresh_inspection.seq = 2;
    frozen_import(
        &mut ts,
        &frozen_inspect_path,
        "origin",
        "fixture-local",
        &fresh_inspection,
    );
    import_relay_mailbox(
        &JsString::from(&native_inspect_path),
        &JsString::from("origin"),
        &fresh_inspection,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(&mut ts, &frozen_inspect_path, "relay-in:origin"), 2);
    assert_eq!(counter(&native_inspect_path, "relay-in:origin"), 2);

    let mut frozen_reply = frozen_next(&mut ts, &frozen_inspect_path, "origin");
    let native_reply = next_relay_mailbox(&JsString::from(&native_inspect_path), &JsString::from("origin"), None)
        .unwrap()
        .unwrap();
    assert!(
        frozen_reply
            .get("messageId")
            .and_then(JsValue::as_string)
            .unwrap()
            .starts_with("supervisor_response:")
    );
    let mut native_reply = js_json::parse_lossless(RelayFrame::Mailbox(native_reply).to_wire()).unwrap();
    normalize_created_at(&mut frozen_reply);
    normalize_created_at(&mut native_reply);
    assert_eq!(
        js_json::stringify_lossless(&frozen_reply),
        js_json::stringify_lossless(&native_reply)
    );
    let response_body = frozen_reply
        .get("data")
        .and_then(|data| data.get("body"))
        .and_then(JsValue::as_string)
        .unwrap();
    let response: Value = serde_json::from_str(&response_body.to_utf8_lossy()).unwrap();
    assert_eq!(response["response"]["kind"], "inspection");
    assert!(
        response["response"]["text"]
            .as_str()
            .unwrap()
            .starts_with("No session worker-session on host ")
    );
}

fn assert_expired_inspection_has_no_reply(
    ts: &mut oracle::TsOracle,
    frozen_inspect_path: &str,
    native_inspect_path: &str,
) {
    let body = json!({
        "type":"supervisor_inspect",
        "replyTo":{"sessionId":"supervisor-session","agentId":null,"requestId":"inspection-1"}
    })
    .to_string();
    let inspection_id = "supervisor_inspect:supervisor-session:main:inspection-1";
    let inspection = relay_mailbox(
        inspection_id,
        json!({
            "id":inspection_id,
            "kind":"message",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":body,
            "createdAt":"2000-01-01T00:00:00.000Z",
            "recipientHost":"fixture-local",
            "recipientSessionId":"worker-session",
            "recipientAgentId":null,
            "senderSessionId":"supervisor-session",
            "senderAgentId":null,
            "relaySeq":1
        }),
    );
    frozen_import(ts, frozen_inspect_path, "origin", "fixture-local", &inspection);
    import_relay_mailbox(
        &JsString::from(native_inspect_path),
        &JsString::from("origin"),
        &inspection,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(ts, frozen_inspect_path, "relay-in:origin"), 1);
    assert_eq!(counter(native_inspect_path, "relay-in:origin"), 1);
    assert_eq!(
        call(
            ts,
            "db",
            "listRuntimeMailboxMessagesForSession",
            json!([frozen_inspect_path, "/fixture/source"])
        ),
        "[]"
    );
    assert!(
        list_runtime_mailbox_messages_for_session(native_inspect_path, "/fixture/source")
            .unwrap()
            .is_empty()
    );

    assert!(matches!(frozen_next(ts, frozen_inspect_path, "origin"), JsValue::Null));
    assert!(
        next_relay_mailbox(&JsString::from(native_inspect_path), &JsString::from("origin"), None)
            .unwrap()
            .is_none()
    );
}

fn assert_expired_mail_is_not_delivered(ts: &mut oracle::TsOracle, frozen_path: &str, native_path: &str) {
    let expired = relay_mailbox(
        "expired-message",
        json!({
            "id":"expired-message",
            "status":"pending",
            "createdAt":"2000-01-01T00:00:00.000Z",
            "recipientHost":"fixture-local",
            "recipientSessionId":"receiver",
            "recipientAgentId":null,
            "senderSessionId":"sender",
            "senderAgentId":null,
            "relaySeq":1
        }),
    );
    frozen_import(ts, frozen_path, "origin", "fixture-local", &expired);
    import_relay_mailbox(
        &JsString::from(native_path),
        &JsString::from("origin"),
        &expired,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(ts, frozen_path, "relay-in:origin"), 1);
    assert_eq!(counter(native_path, "relay-in:origin"), 1);
    assert_eq!(call(ts, "db", "listRuntimeMailboxMessages", json!([frozen_path])), "[]");
    assert!(list_runtime_mailbox_messages(native_path).unwrap().is_empty());
    assert!(matches!(frozen_next(ts, frozen_path, "origin"), JsValue::Null));
    assert!(
        next_relay_mailbox(&JsString::from(native_path), &JsString::from("origin"), None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn inspection_names_request_returns_names_only_system_reply() {
    let (_frozen_dir, frozen_path) = temp();
    let (_native_dir, native_path) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let metadata = json!({
        "sessionPath":"/fixture/named-session.jsonl",
        "id":"named-session",
        "cwd":"/fixture",
        "name":"Build coordinator",
        "createdAt":"2026-10-01T00:00:00.000Z",
        "modifiedAt":"2026-10-01T00:00:00.000Z",
        "messageCount":0,
        "firstMessage":""
    });
    call(
        &mut ts,
        "db",
        "writeSessionMetadata",
        json!([frozen_path, metadata.clone()]),
    );
    let native_metadata: WritableSessionMetadata = serde_json::from_value(metadata).unwrap();
    write_session_metadata(&native_path, &native_metadata).unwrap();
    let message_id = "supervisor_inspect_names:supervisor-session:main:names-1";
    let message = relay_mailbox(
        message_id,
        json!({
            "id":message_id,
            "kind":"system",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":json!({
                "type":"supervisor_inspect_names",
                "replyTo":{"sessionId":"supervisor-session","agentId":null,"requestId":"names-1"},
                "sessionIds":["named-session","missing-session"]
            }).to_string(),
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
            "recipientHost":"fixture-local",
            "recipientSessionId":"name-lookup-names-1",
            "recipientAgentId":null,
            "senderSessionId":"supervisor-session",
            "senderAgentId":null,
            "relaySeq":1
        }),
    );
    frozen_import(&mut ts, &frozen_path, "origin", "fixture-local", &message);
    import_relay_mailbox(
        &JsString::from(&native_path),
        &JsString::from("origin"),
        &message,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(&mut ts, &frozen_path, "relay-in:origin"), 1);
    assert_eq!(counter(&native_path, "relay-in:origin"), 1);
    assert_eq!(
        call(
            &mut ts,
            "db",
            "listRuntimeMailboxMessagesForSession",
            json!([frozen_path, "/fixture/source"])
        ),
        "[]"
    );
    assert!(
        list_runtime_mailbox_messages_for_session(&native_path, "/fixture/source")
            .unwrap()
            .is_empty()
    );

    let mut frozen_reply = frozen_next(&mut ts, &frozen_path, "origin");
    assert!(
        frozen_reply
            .get("messageId")
            .and_then(JsValue::as_string)
            .unwrap()
            .starts_with("supervisor_inspect_names_reply:")
    );
    let native_reply = next_relay_mailbox(&JsString::from(&native_path), &JsString::from("origin"), None)
        .unwrap()
        .unwrap();
    let mut native_reply = js_json::parse_lossless(RelayFrame::Mailbox(native_reply).to_wire()).unwrap();
    normalize_created_at(&mut frozen_reply);
    normalize_created_at(&mut native_reply);
    assert_eq!(
        js_json::stringify_lossless(&frozen_reply),
        js_json::stringify_lossless(&native_reply)
    );
    let response_body = frozen_reply
        .get("data")
        .and_then(|data| data.get("body"))
        .and_then(JsValue::as_string)
        .unwrap();
    let response: Value = serde_json::from_str(&response_body.to_utf8_lossy()).unwrap();
    assert_eq!(response["response"]["kind"], "inspection");
    assert_eq!(response["response"]["text"], "");
    assert_eq!(
        response["response"]["sessionNames"],
        json!({"named-session":"Build coordinator"})
    );
}

#[test]
fn remote_user_question_answer_updates_store_once_without_runtime_mail() {
    let (_frozen_dir, frozen_path) = temp();
    let (_native_dir, native_path) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let question_input = json!({
        "targetHost":"origin",
        "targetSessionId":"worker-session",
        "question":"What changed?"
    });
    let frozen_id: i64 = serde_json::from_str(&call(
        &mut ts,
        "db",
        "postUserQuestion",
        json!([frozen_path, question_input.clone()]),
    ))
    .unwrap();
    let native_id = post_user_question(
        JsString::from(&native_path),
        &PostUserQuestionInput {
            target_host: Some("origin".into()),
            target_session_id: "worker-session".into(),
            question: "What changed?".into(),
            parent_id: None,
        },
    )
    .unwrap();
    assert_eq!(native_id, frozen_id);

    let message_id = "user_question_answer:origin:question-1";
    let make_answer = |answer: &str| {
        relay_mailbox(
            message_id,
            json!({
                "id":message_id,
                "kind":"system",
                "status":"pending",
                "fromAgentId":"main",
                "toAgentId":"main",
                "body":json!({"id":native_id,"answer":answer}).to_string(),
                "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
                "recipientHost":"fixture-local",
                "recipientSessionId":"user-questions",
                "recipientAgentId":null,
                "senderSessionId":"supervisor-session",
                "senderAgentId":null,
                "relaySeq":1
            }),
        )
    };
    let message = make_answer("The store now records the answer.");
    frozen_import(&mut ts, &frozen_path, "origin", "fixture-local", &message);
    import_relay_mailbox(
        &JsString::from(&native_path),
        &JsString::from("origin"),
        &message,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(&mut ts, &frozen_path, "relay-in:origin"), 1);
    assert_eq!(counter(&native_path, "relay-in:origin"), 1);
    let frozen_question: Value = serde_json::from_str(&call(
        &mut ts,
        "db",
        "readUserQuestion",
        json!([frozen_path, native_id]),
    ))
    .unwrap();
    assert_eq!(frozen_question["answer"], "The store now records the answer.");
    let native_question = read_user_question(JsString::from(&native_path), native_id)
        .unwrap()
        .unwrap();
    assert_eq!(native_question.status, UserQuestionStatus::Answered);
    assert_eq!(native_question.answer, Some("The store now records the answer.".into()));
    assert_eq!(
        call(&mut ts, "db", "listRuntimeMailboxMessages", json!([frozen_path])),
        "[]"
    );
    assert!(list_runtime_mailbox_messages(&native_path).unwrap().is_empty());
    assert!(matches!(frozen_next(&mut ts, &frozen_path, "origin"), JsValue::Null));
    assert!(
        next_relay_mailbox(&JsString::from(&native_path), &JsString::from("origin"), None)
            .unwrap()
            .is_none()
    );

    let replay = make_answer("A stale replay must not replace the saved answer.");
    frozen_import(&mut ts, &frozen_path, "origin", "fixture-local", &replay);
    import_relay_mailbox(
        &JsString::from(&native_path),
        &JsString::from("origin"),
        &replay,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    let replayed = read_user_question(JsString::from(&native_path), native_id)
        .unwrap()
        .unwrap();
    assert_eq!(replayed.answer, Some("The store now records the answer.".into()));

    assert_unmatched_question_answers_are_not_delivered(&mut ts, &frozen_path, &native_path);
}

fn assert_unmatched_question_answers_are_not_delivered(
    ts: &mut oracle::TsOracle,
    frozen_path: &str,
    native_path: &str,
) {
    let unknown_id = "user_question_answer:origin:expired-question";
    let mut unknown_answer = relay_mailbox(
        unknown_id,
        json!({
            "id":unknown_id,
            "kind":"system",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":json!({"id":9999,"answer":"The question expired."}).to_string(),
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
            "recipientHost":"fixture-local",
            "recipientSessionId":"user-questions",
            "recipientAgentId":null,
            "senderSessionId":"supervisor-session",
            "senderAgentId":null,
            "relaySeq":2
        }),
    );
    unknown_answer.seq = 2;
    frozen_import(ts, frozen_path, "origin", "fixture-local", &unknown_answer);
    import_relay_mailbox(
        &JsString::from(native_path),
        &JsString::from("origin"),
        &unknown_answer,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(ts, frozen_path, "relay-in:origin"), 2);
    assert_eq!(counter(native_path, "relay-in:origin"), 2);
    assert_eq!(call(ts, "db", "listRuntimeMailboxMessages", json!([frozen_path])), "[]");
    assert!(list_runtime_mailbox_messages(native_path).unwrap().is_empty());

    let fractional_id = "user_question_answer:origin:fractional-question";
    let mut fractional_answer = relay_mailbox(
        fractional_id,
        json!({
            "id":fractional_id,
            "kind":"system",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":json!({"id":9999.5,"answer":"No matching row."}).to_string(),
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
            "recipientHost":"fixture-local",
            "recipientSessionId":"user-questions",
            "recipientAgentId":null,
            "senderSessionId":"supervisor-session",
            "senderAgentId":null,
            "relaySeq":3
        }),
    );
    fractional_answer.seq = 3;
    frozen_import(ts, frozen_path, "origin", "fixture-local", &fractional_answer);
    import_relay_mailbox(
        &JsString::from(native_path),
        &JsString::from("origin"),
        &fractional_answer,
        &JsString::from("fixture-local"),
    )
    .unwrap();
    assert_eq!(frozen_counter(ts, frozen_path, "relay-in:origin"), 3);
    assert_eq!(counter(native_path, "relay-in:origin"), 3);
    assert_eq!(call(ts, "db", "listRuntimeMailboxMessages", json!([frozen_path])), "[]");
    assert!(list_runtime_mailbox_messages(native_path).unwrap().is_empty());
}

#[test]
fn same_message_ids_from_different_senders_keep_separate_notices() {
    let (_frozen_dir, frozen_path) = temp();
    let (_native_dir, native_path) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let senders = [
        ("sender-one", "/laptop/one.jsonl", "Check the first report"),
        ("sender-two", "/laptop/two.jsonl", "Check the second report"),
    ];
    for (index, (sender, session_path, body)) in senders.into_iter().enumerate() {
        let mut message = relay_mailbox(
            "message_1",
            json!({
                "id":"message_1",
                "kind":"message",
                "status":"pending",
                "fromAgentId":"main",
                "toAgentId":"main",
                "body":body,
                "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
                "recipientHost":"fixture-local",
                "recipientSessionId":"stopped-session",
                "recipientAgentId":null,
                "senderSessionId":sender,
                "senderAgentId":null,
                "relaySeq":index + 1
            }),
        );
        message.seq = index as i64 + 1;
        message.session_path = session_path.into();
        frozen_import(&mut ts, &frozen_path, "origin", "fixture-local", &message);
        import_relay_mailbox(
            &JsString::from(&native_path),
            &JsString::from("origin"),
            &message,
            &JsString::from("fixture-local"),
        )
        .unwrap();
    }

    for (sender, session_path, _) in senders {
        let frozen_wire = call(&mut ts, "store", "nextRelayMailbox", json!([frozen_path, "origin"]));
        let frozen_mail: Value = serde_json::from_str(&frozen_wire).unwrap();
        let native_mail = next_relay_mailbox(&JsString::from(&native_path), &JsString::from("origin"), None)
            .unwrap()
            .unwrap();
        assert_eq!(frozen_mail["sessionPath"], format!("relay:origin:{session_path}"));
        assert_eq!(native_mail.session_path, format!("relay:origin:{session_path}"));
        assert_eq!(frozen_mail["data"]["recipientSessionId"], sender);
        let mut native_wire = js_json::parse_lossless(RelayFrame::Mailbox(native_mail.clone()).to_wire()).unwrap();
        let mut frozen_wire = js_json::parse_lossless(&frozen_wire).unwrap();
        normalize_created_at(&mut frozen_wire);
        normalize_created_at(&mut native_wire);
        assert_eq!(
            js_json::stringify_lossless(&frozen_wire),
            js_json::stringify_lossless(&native_wire)
        );
        call(&mut ts, "store", "ackRelayMailbox", json!([frozen_path, frozen_mail]));
        ack_relay_mailbox(&JsString::from(&native_path), &native_mail).unwrap();
    }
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

#[test]
fn ordinary_remote_mail_queues_the_frozen_not_running_notice() {
    let (_frozen_dir, frozen_path) = temp();
    let (_native_dir, native_path) = temp();
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let body = format!("{}😀tail\nignored", "x".repeat(119));
    let message = relay_mailbox(
        "ordinary-message",
        json!({
            "id":"ordinary-message",
            "kind":"message",
            "status":"pending",
            "fromAgentId":"main",
            "toAgentId":"main",
            "body":body,
            "createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),
            "recipientHost":"fixture-local",
            "recipientSessionId":"receiver",
            "recipientAgentId":null,
            "senderSessionId":"sender",
            "senderAgentId":null,
            "relaySeq":1
        }),
    );
    frozen_import(&mut ts, &frozen_path, "origin", "fixture-local", &message);
    import_relay_mailbox(
        &JsString::from(&native_path),
        &JsString::from("origin"),
        &message,
        &JsString::from("fixture-local"),
    )
    .unwrap();

    let mut frozen_notice = frozen_next(&mut ts, &frozen_path, "origin");
    let native_notice = next_relay_mailbox(&JsString::from(&native_path), &JsString::from("origin"), None)
        .unwrap()
        .unwrap();
    let mut native_notice = js_json::parse_lossless(RelayFrame::Mailbox(native_notice).to_wire()).unwrap();
    normalize_created_at(&mut frozen_notice);
    normalize_created_at(&mut native_notice);
    assert_eq!(
        js_json::stringify_lossless(&frozen_notice),
        js_json::stringify_lossless(&native_notice)
    );
    let data = frozen_notice.get("data").unwrap();
    assert_eq!(data.get("kind").and_then(JsValue::as_string).unwrap(), "system");
    assert_eq!(
        data.get("recipientHost").and_then(JsValue::as_string).unwrap(),
        "origin"
    );
    assert_eq!(
        data.get("id").and_then(JsValue::as_string).unwrap(),
        "ordinary-message-not-running"
    );
    let mut excerpt = JsString::from("x".repeat(119));
    excerpt.push_unit(0xd83d);
    let expected_body = pi_js_compat::js_format!(
        r#"Not delivered yet: session receiver on host fixture-local is not running. "{}" stays queued for up to 24 hours until that session runs."#,
        excerpt
    );
    assert_eq!(data.get("body").and_then(JsValue::as_string).unwrap(), &expected_body);
}
