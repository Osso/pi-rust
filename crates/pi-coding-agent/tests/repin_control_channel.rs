use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::*;
use serde_json::{Value, json};
fn step(ts: &mut oracle::TsOracle, op: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":op,"args":args}]}));
    assert_eq!(r["output"][0]["ok"], true, "{r}");
    r["output"][0]["value"].clone()
}
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    step(ts, "call", json!([name, args]))
}
#[test]
fn foreign_origin_same_session_is_pending_and_preserved_across_peers() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("control.sqlite").display().to_string();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let recipient = RuntimeMailboxAddress {
        session_id: "same".into(),
        agent_id: None,
    };
    step(
        &mut ts,
        "call",
        json!(["initializeSharedChannelCursorAtTail", [db, recipient]]),
    );
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "INSERT INTO shared_channel_messages(sender_session_id,body,created_at,origin_host,origin_id) VALUES(?,?,?,?,?) RETURNING id",
            ["same", "foreign", now, "fixture-foreign-host", 7]
        ]),
    );
    assert!(
        has_pending_runtime_coordination_message(&db, &recipient).unwrap(),
        "remote origin is not self"
    );
    let rust = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    let peer = step(&mut ts, "call", json!(["listSharedChannelMessagesAfter", [db, 0, 20]]));
    assert_eq!(serde_json::to_value(&rust).unwrap(), peer);
    advance_shared_channel_cursor(&db, &recipient, rust[0].id).unwrap();
    advance_shared_channel_cursor(&db, &recipient, 0).unwrap();
    assert_eq!(
        step(&mut ts, "call", json!(["readSharedChannelCursor", [db, recipient]])),
        json!(rust[0].id)
    );
}
#[test]
fn initialization_expires_old_channel_rows_created_by_ts() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("control.sqlite").display().to_string();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = step(
        &mut ts,
        "call",
        json!(["postSharedChannelMessage",[db,{"sender":{"sessionId":"s","agentId":null},"body":"old"}]]),
    );
    let old = pi_coding_agent::utils::iso_time::format_iso_millis(
        pi_js_compat::date::js_now_millis() as i64 - 2 * 86_400_000,
    );
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "UPDATE shared_channel_messages SET created_at = ? WHERE id = ? RETURNING id",
            [old, id]
        ]),
    );
    assert!(
        list_shared_channel_messages_after(&db, 0, 20, i64::MAX)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn retained_connection_sweeps_channel_on_source_minute_timer() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("control.sqlite").display().to_string();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = step(
        &mut ts,
        "call",
        json!(["postSharedChannelMessage",[db,{"sender":{"sessionId":"s","agentId":null},"body":"retained"}]]),
    );
    let retained = retain_control_db_connection(&db).unwrap();
    let old = pi_coding_agent::utils::iso_time::format_iso_millis(
        pi_js_compat::date::js_now_millis() as i64 - 2 * 86_400_000,
    );
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "UPDATE shared_channel_messages SET created_at=? WHERE id=? RETURNING id",
            [old, id]
        ]),
    );
    let stored_count = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM shared_channel_messages", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert!(
        list_shared_channel_messages_after(&db, 0, 20, i64::MAX)
            .unwrap()
            .is_empty(),
        "reads must hide expired rows before timer cleanup"
    );
    assert_eq!(stored_count(), 1, "reads do not delete expired rows");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(64);
    loop {
        if stored_count() == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "retained DB must sweep without reopen"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    drop(retained);
    assert!(
        step(&mut ts, "call", json!(["listSharedChannelMessagesAfter", [db, 0, 20]]))
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn source_channel_reads_ignore_expired_rows_before_retention_sweep() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("control.sqlite").display().to_string();
    let reader = RuntimeMailboxAddress {
        session_id: "channel-reader".into(),
        agent_id: None,
    };
    let _retained = retain_control_db_connection(&db).unwrap();
    initialize_shared_channel_cursor_at_tail(&db, &reader).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_id = step(
        &mut ts,
        "call",
        json!(["postSharedChannelMessage", [db, {
            "sender": {"sessionId": "channel-sender", "agentId": null},
            "body": "stale source message"
        }]]),
    )
    .as_i64()
    .expect("source message ID");
    let old = pi_coding_agent::utils::iso_time::format_iso_millis(
        pi_js_compat::date::js_now_millis() as i64 - MAILBOX_MESSAGE_RETENTION_MS - 5_000,
    );
    step(
        &mut ts,
        "fixtureSql",
        json!([
            db,
            "UPDATE shared_channel_messages SET created_at = ? WHERE id = ? RETURNING id",
            [old, source_id]
        ]),
    );

    assert!(
        list_shared_channel_messages_after(&db, 0, 20, i64::MAX)
            .unwrap()
            .is_empty()
    );
    assert!(!has_pending_runtime_coordination_message(&db, &reader).unwrap());
    let stored: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM shared_channel_messages WHERE id = ?",
            [source_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, 1, "reads hide expired rows without deleting them");

    post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "channel-sender".into(),
                agent_id: None,
            },
            body: "fresh native message".into(),
        },
    )
    .unwrap();
    assert_eq!(
        list_shared_channel_messages_after(&db, 0, 20, i64::MAX)
            .unwrap()
            .into_iter()
            .map(|message| message.body)
            .collect::<Vec<_>>(),
        ["fresh native message"]
    );
    assert!(has_pending_runtime_coordination_message(&db, &reader).unwrap());
}

#[test]
fn source_channel_pagination_matches_rust_limit_and_through_id() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("control.sqlite").display().to_string();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for index in 0..21 {
        call(
            &mut ts,
            "postSharedChannelMessage",
            json!([db.clone(), {
                "sender": {"sessionId": "page-sender", "agentId": null},
                "body": format!("page message {index}")
            }]),
        );
    }

    let source_first = call(&mut ts, "listSharedChannelMessagesAfter", json!([db.clone(), 0, 20]));
    let rust_first = list_shared_channel_messages_after(&db, 0, 20, i64::MAX).unwrap();
    assert_eq!(rust_first.len(), 20);
    assert_eq!(serde_json::to_value(&rust_first).unwrap(), source_first);
    assert_eq!(
        rust_first
            .iter()
            .map(|message| message.body.clone())
            .collect::<Vec<_>>(),
        (0..20).map(|index| format!("page message {index}")).collect::<Vec<_>>()
    );

    let through_id = rust_first[4].id;
    let source_bounded = call(
        &mut ts,
        "listSharedChannelMessagesAfter",
        json!([db.clone(), 0, 20, through_id]),
    );
    let rust_bounded = list_shared_channel_messages_after(&db, 0, 20, through_id).unwrap();
    assert_eq!(rust_bounded.len(), 5);
    assert_eq!(serde_json::to_value(&rust_bounded).unwrap(), source_bounded);

    let last_seen_id = rust_first.last().unwrap().id;
    let source_second = call(
        &mut ts,
        "listSharedChannelMessagesAfter",
        json!([db.clone(), last_seen_id, 20]),
    );
    let rust_second = list_shared_channel_messages_after(&db, last_seen_id, 20, i64::MAX).unwrap();
    assert_eq!(rust_second.len(), 1);
    assert_eq!(rust_second[0].body, "page message 20");
    assert_eq!(serde_json::to_value(&rust_second).unwrap(), source_second);
}

#[test]
fn channel_body_uses_javascript_whitespace_not_rust_unicode_trim() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("control.sqlite").display().to_string();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let sender = RuntimeMailboxAddress {
        session_id: "fixture".into(),
        agent_id: None,
    };
    for body in ["\u{feff} text \u{a0}", "\u{0085}", "\u{feff}"] {
        let input = PostSharedChannelMessageInput {
            sender: sender.clone(),
            body: body.into(),
        };
        let peer = ts.request(&json!({"id":1,"steps":[{"op":"call","args":["postSharedChannelMessage",[db,input]]}]}));
        let native = post_shared_channel_message(&db, &input);
        if peer["output"][0]["ok"] == true {
            let native_id = native.unwrap();
            let source_id = peer["output"][0]["value"].as_i64().unwrap();
            let rows = step(&mut ts, "call", json!(["listSharedChannelMessagesAfter", [db, 0, 20]]));
            let rows = rows.as_array().unwrap();
            let source = rows.iter().find(|row| row["id"] == source_id).unwrap();
            let native = rows.iter().find(|row| row["id"] == native_id).unwrap();
            assert_eq!(native["body"], source["body"], "body{body:?}");
        } else {
            assert_eq!(
                native.unwrap_err().message(),
                peer["output"][0]["error"]["message"].as_str().unwrap()
            );
        }
    }
}
