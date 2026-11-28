//! Pinned host relay object protocol, durable retry and hub forwarding.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::shared_oracle as oracle;
use pi_coding_agent::core::host_relay::{HostRelayOptions, RelayFrame, start_host_relay};
use pi_coding_agent::core::host_relay_store::*;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};

#[path = "support/relay_pair.rs"]
mod relay_pair;

fn mailbox(id: &str, destination: &str, seq: i64) -> Value {
    json!({"type":"mailbox","seq":seq,"sessionPath":"/s","messageId":id,"data":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":"line one\u{2028}line two\u{2029}paragraph","createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),"recipientHost":destination,"relaySeq":seq,"recipientSessionId":"r","recipientAgentId":null,"senderSessionId":"s","senderAgentId":null}})
}

fn native_protocol(path: &JsString, peer: &JsString, role: RelayRole, inputs: &[String]) -> JsValue {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&frames);
    let reports = Arc::clone(&errors);
    let relay = start_host_relay(HostRelayOptions {
        control_db_path: path.clone(),
        host: "fixture-local".into(),
        peer: peer.clone(),
        role,
        send: Arc::new(move |frame| sink.lock().unwrap().push(frame.to_value())),
        poll_ms: None,
        error_pause_ms: None,
        on_error: Some(Arc::new(move |error| {
            reports.lock().unwrap().push(JsValue::String(error))
        })),
    });
    for input in inputs {
        relay.receive(&parse_lossless(input).unwrap());
    }
    relay.stop();
    let errors = errors.lock().unwrap().clone();
    let frames = frames.lock().unwrap().clone();
    JsValue::object([
        ("frames", JsValue::Array(frames)),
        ("error", errors.first().cloned().unwrap_or(JsValue::Null)),
        ("errors", JsValue::Array(errors)),
    ])
}

fn frozen_protocol(
    ts: &mut oracle::TsOracle,
    path: &std::path::Path,
    peer: &JsString,
    role: RelayRole,
    inputs: &[String],
) -> JsValue {
    let mut request = JsValue::from(
        json!({"op":"protocol","path":path,"role": if role == RelayRole::Hub {"hub"} else {"spoke"},"frames":inputs}),
    );
    request
        .as_object_mut()
        .unwrap()
        .insert("peer".into(), JsValue::String(peer.clone()));
    let response = ts.request(&request);
    assert_eq!(response.get("ok"), Some(&JsValue::Bool(true)), "{response:?}");
    parse_lossless(response.get("wire").and_then(JsValue::as_string).unwrap()).unwrap()
}

#[tokio::test]
async fn route_validation_acknowledgements_and_pause_match_frozen() {
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    let peer = JsString::from("fixture-peer");
    let valid = mailbox("m", "fixture-local", 1);
    let bad_route = mailbox("bad", "fixture-peer", 2);
    let third = mailbox("third", "another-spoke", 2);
    let channel = json!({"type":"channel","originHost":"fixture-peer","originId":2,"senderSessionId":"s","senderAgentId":null,"body":"channel","createdAt":pi_coding_agent::utils::iso_time::now_iso_string()});
    let mut cases = vec![
        vec![],
        vec![valid.clone(), valid.clone(), channel.clone()],
        vec![bad_route, valid.clone()],
        vec![third],
        vec![json!({"type":"ack","kind":"mailbox","id":99})],
    ];
    let mut wrong_origin = channel.clone();
    wrong_origin["originHost"] = json!("fixture-local");
    cases.push(vec![wrong_origin]);
    for malformed in [
        json!(null),
        json!([]),
        json!({}),
        json!({"type":"hello","host":"fixture-peer"}),
        json!({"type":"ack","kind":"bad","id":1}),
        json!({"type":"ack","kind":"mailbox","id":0}),
        json!({"type":"mailbox","seq":1,"data":[]}),
        json!({"type":"mailbox","seq":true,"data":{}}),
        json!({"type":"channel","originHost":"peer","originId":1,"senderSessionId":"s","body":"b","createdAt":"now"}),
    ] {
        cases.push(vec![malformed, valid.clone()]);
    }
    let mut mismatch = valid.clone();
    mismatch["data"]["relaySeq"] = json!(3);
    cases.push(vec![mismatch]);
    for role in [RelayRole::Hub, RelayRole::Spoke] {
        for values in &cases {
            let temp = tempfile::tempdir().unwrap();
            let native = temp.path().join("rust.sqlite");
            let frozen = temp.path().join("ts.sqlite");
            let inputs = values.iter().map(Value::to_string).collect::<Vec<_>>();
            let expected = frozen_protocol(&mut ts, &frozen, &peer, role, &inputs);
            let actual = native_protocol(&native.to_str().unwrap().into(), &peer, role, &inputs);
            assert_eq!(
                stringify_lossless(&actual),
                stringify_lossless(&expected),
                "{role:?}: {inputs:?}"
            );
        }
    }
}

fn queue(path: &JsString, recipient: &str, id: &str, body: &str) {
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({"kind":"reply","recipientHost":recipient,"recipient":{"sessionId":"r","agentId":null},"sender":{"sessionId":"s","agentId":null},"storeRef":{"sessionPath":"/s","messageId":id},"message":{"id":id,"kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main","body":body,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}})).unwrap();
    enqueue_stored_runtime_mailbox_message(path, &input).unwrap();
}

fn pending(path: &JsString) -> Vec<RuntimeMailboxMessage> {
    list_runtime_mailbox_messages(path).unwrap()
}

async fn wait_until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("relay progress deadline");
}

fn db(temp: &tempfile::TempDir, name: &str) -> JsString {
    temp.path().join(name).to_str().unwrap().into()
}

#[tokio::test]
async fn lost_hub_ack_retries_across_reconnect_without_resurrecting_delivered_mail() {
    let temp = tempfile::tempdir().unwrap();
    let a = db(&temp, "spoke.sqlite");
    let b = db(&temp, "hub.sqlite");
    queue(&a, "hub", "m", "once");
    let pair = relay_pair::pair_relays(&a, &"spoke".into(), &b, &"hub".into(), true);
    wait_until(|| pending(&b).len() == 1).await;
    mark_runtime_mailbox_message_delivered(&b, pending(&b)[0].id).unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(pending(&b).is_empty());
    assert_eq!(pending(&a).len(), 1);
    drop(pair);
    let _pair = relay_pair::pair_relays(&a, &"spoke".into(), &b, &"hub".into(), false);
    wait_until(|| pending(&a).is_empty()).await;
    assert!(pending(&b).is_empty());
}

#[tokio::test]
async fn two_spokes_forward_mail_replies_and_channels_without_echo() {
    let temp = tempfile::tempdir().unwrap();
    let a = db(&temp, "a.sqlite");
    let b = db(&temp, "hub.sqlite");
    let c = db(&temp, "c.sqlite");
    let post = |body: &str| PostSharedChannelMessageInput {
        sender: RuntimeMailboxAddress {
            session_id: "s".into(),
            agent_id: None,
        },
        body: body.into(),
    };
    post_shared_channel_message(&a, &post("old A channel 1")).unwrap();
    post_shared_channel_message(&a, &post("old A channel 2")).unwrap();
    let _ab = relay_pair::pair_relays(&a, &"a".into(), &b, &"hub".into(), false);
    let _cb = relay_pair::pair_relays(&c, &"c".into(), &b, &"hub".into(), false);
    let text = "line one\u{2028}line two\u{2029}paragraph";
    queue(&a, "c", "to-c", text);
    wait_until(|| pending(&c).len() == 1 && pending(&a).is_empty() && pending(&b).is_empty()).await;
    let received = pending(&c);
    assert_eq!(received[0].body, text);
    assert_eq!(received[0].sender_host, Some("a".into()));
    queue(&c, "a", "reply", "reply from c");
    wait_until(|| pending(&a).len() == 1 && pending(&b).is_empty()).await;
    assert_eq!(pending(&a)[0].sender_host, Some("c".into()));
    post_shared_channel_message(&a, &post("restart after build")).unwrap();
    wait_until(|| list_shared_channel_messages_after(&c, 0, 10, i64::MAX).unwrap().len() == 1).await;
    let posts = list_shared_channel_messages_after(&c, 0, 10, i64::MAX).unwrap();
    assert_eq!(posts[0].origin_host.as_deref(), Some("a"));
    assert_eq!(posts[0].body, "restart after build");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        list_shared_channel_messages_after(&a, 0, 10, i64::MAX).unwrap().len(),
        3
    );
    // This local hub row follows A's imported origin ID 3 but has a smaller local cursor.
    post_shared_channel_message(&b, &post("second hub post")).unwrap();
    wait_until(|| list_shared_channel_messages_after(&c, 0, 10, i64::MAX).unwrap().len() == 2).await;
    let posts = list_shared_channel_messages_after(&c, 0, 10, i64::MAX).unwrap();
    assert_eq!(posts[1].body, "second hub post");
}

#[tokio::test]
async fn surrogate_routes_and_higher_sequence_replay_match_frozen() {
    let mut ts = oracle::TsOracle::spawn("host-relay-oracle.ts", "packages/coding-agent/src");
    for field in [
        "peer",
        "senderSessionId",
        "senderAgentId",
        "recipientSessionId",
        "recipientAgentId",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let native = temp.path().join("rust.sqlite");
        let frozen = temp.path().join("ts.sqlite");
        let peer = if field == "peer" {
            JsString::from_utf16(vec![b'p' as u16, 0xd800])
        } else {
            "peer".into()
        };
        let mut message = mailbox("m", "fixture-local", 1);
        message["data"]["kind"] = json!("system");
        if field != "peer" {
            message["data"][field] = json!("SURROGATE");
        }
        let first = message.to_string().replace("SURROGATE", r"s\ud800");
        message["seq"] = json!(2);
        message["data"]["relaySeq"] = json!(2);
        let second = message.to_string().replace("SURROGATE", r"s\ud800");
        let inputs = [first, second];
        let expected = frozen_protocol(&mut ts, &frozen, &peer, RelayRole::Spoke, &inputs);
        let actual = native_protocol(&native.to_str().unwrap().into(), &peer, RelayRole::Spoke, &inputs);
        assert_eq!(actual, expected);
        assert_eq!(actual.get("error"), Some(&JsValue::Null));
        assert_eq!(actual.get("frames").and_then(JsValue::as_array).unwrap().len(), 2);
        let connection = rusqlite::Connection::open(&native).unwrap();
        for (query, key) in [
            ("SELECT data FROM multi_agent_mailbox_messages", "data"),
            (
                "SELECT last_seen_id FROM shared_channel_cursors WHERE session_id LIKE 'relay-in:%'",
                "last_seen_id",
            ),
        ] {
            let response: Value = ts.request(&json!({"op":"raw","path":frozen,"args":query}));
            assert_eq!(response["ok"], true);
            let expected: Value = serde_json::from_str(response["wire"].as_str().unwrap()).unwrap();
            if key == "data" {
                let rows = connection
                    .prepare(query)
                    .unwrap()
                    .query_map([], |row| row.get::<_, String>(0))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                assert_eq!(rows, [expected[0][key].as_str().unwrap()]);
            } else {
                assert_eq!(connection.query_row(query, [], |row| row.get::<_, i64>(0)).unwrap(), 2);
                assert_eq!(expected[0][key], 2);
            }
        }
    }
}

#[tokio::test]
async fn failure_pauses_traffic_then_resumes_and_stop_disables_delivery() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "pause.sqlite");
    let sent = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let relay = start_host_relay(HostRelayOptions {
        control_db_path: path.clone(),
        host: "fixture-local".into(),
        peer: "peer".into(),
        role: RelayRole::Spoke,
        send: {
            let sent = Arc::clone(&sent);
            Arc::new(move |frame| sent.lock().unwrap().push(frame))
        },
        on_error: Some({
            let errors = Arc::clone(&errors);
            Arc::new(move |error| errors.lock().unwrap().push(error))
        }),
        poll_ms: Some(10),
        error_pause_ms: Some(80),
    });
    relay.receive(&JsValue::from(mailbox("bad", "elsewhere", 1)));
    relay.receive(&JsValue::from(mailbox("good", "fixture-local", 1)));
    assert!(sent.lock().unwrap().is_empty());
    assert_eq!(
        *errors.lock().unwrap(),
        [JsString::from(
            "relay mailbox frame: Relay mailbox route/sequence mismatch"
        )]
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    relay.receive(&JsValue::from(mailbox("good", "fixture-local", 1)));
    assert_eq!(
        *sent.lock().unwrap(),
        [RelayFrame::Ack {
            kind: "mailbox".into(),
            id: 1
        }]
    );
    relay.stop();
    relay.receive(&JsValue::from(mailbox("after", "fixture-local", 2)));
    assert_eq!(pending(&path).len(), 1);
}
