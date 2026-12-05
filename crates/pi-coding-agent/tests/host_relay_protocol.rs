//! Pinned host relay object protocol, durable retry and hub forwarding.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::shared_oracle as oracle;
use pi_coding_agent::core::federation::{
    FederatedAddress, FederationSettings, is_federable_mail, parse_federated_address, parse_federation_settings,
};
use pi_coding_agent::core::host_relay::{
    FederationRelayOptions, HostRelay, HostRelayOptions, RelayFrame, start_federation_relay, start_host_relay,
};
use pi_coding_agent::core::host_relay_store::*;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};

#[path = "support/relay_pair.rs"]
mod relay_pair;

fn mailbox(id: &str, destination: &str, seq: i64) -> Value {
    json!({"type":"mailbox","seq":seq,"sessionPath":"/s","messageId":id,"data":{"id":id,"kind": if destination.contains('@') { "message" } else { "reply" },"status":"pending","fromAgentId":"main","toAgentId":"main","body":"line one\u{2028}line two\u{2029}paragraph","createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),"recipientHost":destination,"relaySeq":seq,"recipientSessionId":"r","recipientAgentId":null,"senderSessionId":"s","senderAgentId":null}})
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
    let kind = if recipient.contains('@') { "message" } else { "reply" };
    queue_kind(path, recipient, id, body, kind);
}

fn queue_kind(path: &JsString, recipient: &str, id: &str, body: &str, kind: &str) {
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({"kind": kind,"recipientHost":recipient,"recipient":{"sessionId":"r","agentId":null},"sender":{"sessionId":"s","agentId":null},"storeRef":{"sessionPath":"/s","messageId":id},"message":{"id":id,"kind": kind,"status":"pending","fromAgentId":"main","toAgentId":"main","body":body,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}})).unwrap();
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

#[test]
fn federation_address_and_settings_validation() {
    assert_eq!(parse_federated_address(&"host".into()), Ok(None));
    assert_eq!(
        parse_federated_address(&"allison@host".into()),
        Ok(Some(FederatedAddress {
            user: "allison".into(),
            host: "host".into()
        }))
    );
    for invalid in ["@host", "user@", "user@@host", "@"] {
        assert!(parse_federated_address(&invalid.into()).is_err(), "{invalid}");
    }
    let parse = |value: Value| parse_federation_settings(&JsValue::from(value));
    assert_eq!(parse(json!({})), Ok(None));
    assert_eq!(parse(json!(null)), Ok(None));
    assert!(parse(json!(false)).is_err());
    assert_eq!(
        parse(json!({"federation":{"allow":["allison@host"]}})),
        Ok(Some(FederationSettings {
            allow: vec!["allison@host".into()],
            dir: "/run/pi-federation".into()
        }))
    );
    assert_eq!(
        parse(json!({"federation":{"allow":[],"dir":"/custom"}}))
            .unwrap()
            .unwrap()
            .dir,
        "/custom"
    );
    for invalid in [
        json!(null),
        json!([]),
        json!({}),
        json!({"allow":"allison@host"}),
        json!({"allow":["host"]}),
        json!({"allow":["@host"]}),
        json!({"allow":[1]}),
        json!({"allow":[],"dir":false}),
    ] {
        assert!(parse(json!({"federation":invalid})).is_err(), "{invalid}");
    }
}

struct FederationCapture {
    relay: HostRelay,
    frames: Arc<Mutex<Vec<RelayFrame>>>,
    errors: Arc<Mutex<Vec<JsString>>>,
}

fn federation_capture(path: &JsString, local: &str, peer: &str, outbound: bool) -> FederationCapture {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&frames);
    let reports = Arc::clone(&errors);
    let relay = start_federation_relay(FederationRelayOptions {
        control_db_path: path.clone(),
        local_identity: local.into(),
        local_host: "host".into(),
        peer_identity: peer.into(),
        outbound,
        send: Arc::new(move |frame| sink.lock().unwrap().push(frame)),
        on_error: Some(Arc::new(move |error| reports.lock().unwrap().push(error))),
        poll_ms: None,
        error_pause_ms: None,
    });
    FederationCapture { relay, frames, errors }
}

#[tokio::test]
async fn federation_outbound_selects_only_peer_and_acknowledges_mail() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "outbound.sqlite");
    queue(&path, "other@host", "other", "other peer");
    queue(&path, "allison@host", "federated", "to allison");
    queue(&path, "allison@remote", "cross-host", "remote peer");
    queue(&path, "plain", "plain", "normal relay");
    let capture = federation_capture(&path, "osso@host", "allison@host", true);
    let frame = capture.frames.lock().unwrap()[0].clone();
    let RelayFrame::Mailbox(message) = frame else {
        panic!("expected mail")
    };
    assert_eq!(message.message_id, "federated");
    assert_eq!(capture.frames.lock().unwrap().len(), 1);
    let ack = RelayFrame::Ack {
        kind: "mailbox".into(),
        id: message.seq,
    };
    capture.relay.receive(&ack.to_value());
    assert_eq!(pending(&path).len(), 3);
    assert!(capture.errors.lock().unwrap().is_empty());
    let spoke = next_relay_mailbox(&path, &"hub".into(), Some(&"host".into()))
        .unwrap()
        .unwrap();
    assert_eq!(spoke.message_id, "cross-host");
    capture.relay.stop();
    // A row claimed by a host link stays with host links.
    let peer = "allison@host".into();
    let federation = next_relay_mailbox_for_link(&path, &peer, None, MailboxLinkKind::Federation);
    assert!(federation.unwrap().is_none());
    let hub = next_relay_mailbox(&path, &"remote".into(), None).unwrap().unwrap();
    assert_eq!(hub.message_id, "cross-host");
    ack_relay_mailbox(&path, &hub).unwrap();
    // The federation link takes its peer user's mail for any host, and keeps it from host links.
    queue(&path, "allison@far", "far", "relayed by allison's own network");
    let federation = next_relay_mailbox_for_link(&path, &peer, None, MailboxLinkKind::Federation)
        .unwrap()
        .unwrap();
    assert_eq!(federation.message_id, "far");
    assert!(next_relay_mailbox(&path, &"far".into(), None).unwrap().is_none());
    let spoke = next_relay_mailbox(&path, &"hub".into(), Some(&"host".into())).unwrap();
    assert_eq!(spoke.unwrap().message_id, "plain");
    ack_relay_mailbox(&path, &federation).unwrap();
    let plain = next_relay_mailbox(&path, &"plain".into(), None).unwrap().unwrap();
    assert_eq!(plain.message_id, "plain");
    ack_relay_mailbox(&path, &plain).unwrap();
    assert!(
        next_relay_mailbox(&path, &"hub".into(), Some(&"host".into()))
            .unwrap()
            .is_none()
    );
    assert!(next_relay_mailbox(&path, &"other".into(), None).unwrap().is_none());
}

#[tokio::test]
async fn federation_inbound_rewrites_sender_deduplicates_and_formats_header() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "inbound.sqlite");
    queue(&path, "osso@host", "outgoing", "must not send on inbound link");
    let capture = federation_capture(&path, "allison@host", "osso@host", false);
    assert!(capture.frames.lock().unwrap().is_empty());
    let mut incoming = mailbox("federated", "allison@host", 1);
    incoming["data"]["senderHost"] = json!("pretend@origin");
    let frame = JsValue::from(incoming);
    capture.relay.receive(&frame);
    capture.relay.receive(&frame);
    let messages = pending(&path);
    let received = messages.iter().find(|message| message.sender_host.is_some()).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(received.sender_host, Some("osso@origin".into()));
    assert_eq!(received.store_ref.message_id, "federated:osso@host:1");
    let stored = read_runtime_mailbox_message_for_delivery(&path, received.id)
        .unwrap()
        .unwrap()
        .payload_data
        .unwrap();
    assert_eq!(
        parse_lossless(&stored).unwrap().get("id"),
        Some(&JsValue::String("federated:osso@host:1".into()))
    );
    // Only the explicitly allowlisted same-host sender is eligible for notices.
    assert!(
        !messages
            .iter()
            .any(|message| message.kind == RuntimeMailboxMessageKind::System)
    );
    let prompt =
        pi_coding_agent::core::runtime_coordination_format::format_runtime_mailbox_prompt(received, "r").unwrap();
    assert!(prompt.to_utf8_lossy().contains("- host: osso@origin"));
    assert_eq!(
        *capture.frames.lock().unwrap(),
        vec![
            RelayFrame::Ack {
                kind: "mailbox".into(),
                id: 1
            };
            2
        ]
    );
    mark_runtime_mailbox_message_delivered(&path, received.id).unwrap();
    capture.relay.receive(&frame);
    assert_eq!(pending(&path).len(), 1);
    assert!(capture.errors.lock().unwrap().is_empty());
}

#[tokio::test]
async fn federation_rejects_disallowed_frame_and_stops_receive() {
    let mut user_origin = mailbox("message", "allison@host", 1);
    user_origin["data"]["fromUser"] = json!(true);
    let mut steer = mailbox("steering", "allison@host", 1);
    steer["data"]["kind"] = json!("steer");
    let mut invalid_sender_host = mailbox("message", "allison@host", 1);
    invalid_sender_host["data"]["senderHost"] = json!(123);
    for invalid in [
        mailbox("supervisor_inspect:1", "allison@host", 1),
        mailbox("supervisor_inspect_names:2", "allison@host", 1),
        mailbox("user_question_answer:1", "allison@host", 1),
        mailbox("wrong-recipient", "not-allison@host", 1),
        user_origin,
        steer,
        invalid_sender_host,
        json!({"type":"channel","originHost":"host","originId":1,"senderSessionId":"s","senderAgentId":null,"body":"channel","createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}),
        json!({"type":"ack","kind":"mailbox","id":1}),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = db(&temp, "reject.sqlite");
        let capture = federation_capture(&path, "allison@host", "osso@host", false);
        capture.relay.receive(&JsValue::from(invalid));
        capture
            .relay
            .receive(&JsValue::from(mailbox("valid", "allison@host", 2)));
        assert!(pending(&path).is_empty());
        assert!(capture.frames.lock().unwrap().is_empty());
        assert_eq!(capture.errors.lock().unwrap().len(), 1);
    }
    let temp = tempfile::tempdir().unwrap();
    let capture = federation_capture(&db(&temp, "reject-out.sqlite"), "allison@host", "osso@host", true);
    capture
        .relay
        .receive(&JsValue::from(mailbox("valid", "allison@host", 1)));
    assert_eq!(capture.errors.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn federation_offline_recipient_gets_mail_without_a_return_notice() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "offline.sqlite");
    let capture = federation_capture(&path, "allison@host", "osso@host", false);
    let mut message = mailbox("offline", "allison@host", 1);
    message["data"]["kind"] = json!("message");
    capture.relay.receive(&JsValue::from(message));
    let messages = pending(&path);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].sender_host, Some("osso@host".into()));
    assert!(
        next_relay_mailbox_for_link(&path, &"osso@host".into(), None, MailboxLinkKind::Federation)
            .unwrap()
            .is_none(),
        "no system notice is queued back across the user boundary"
    );
    assert!(capture.errors.lock().unwrap().is_empty());
}

#[tokio::test]
async fn federation_drops_oversized_outbound_mail_and_delivers_the_next_message() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "oversized.sqlite");
    let oversized = "x".repeat(pi_coding_agent::core::federation::FEDERATION_MAX_MAIL_BYTES + 1);
    queue(&path, "allison@host", "too-large", &oversized);
    queue(&path, "allison@host", "small", "after the large one");
    let capture = federation_capture(&path, "osso@host", "allison@host", true);
    let frames = capture.frames.lock().unwrap().clone();
    assert_eq!(frames.len(), 1);
    let RelayFrame::Mailbox(message) = &frames[0] else {
        panic!("expected mail")
    };
    assert_eq!(message.message_id, "small");
    assert_eq!(capture.errors.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn federation_cross_host_route_enters_local_federation_queue() {
    let temp = tempfile::tempdir().unwrap();
    let source = db(&temp, "source.sqlite");
    let hub = db(&temp, "hub.sqlite");
    let dest = db(&temp, "dest.sqlite");
    let receiver = db(&temp, "receiver.sqlite");
    let _source_hub = relay_pair::pair_relays(&source, &"source".into(), &hub, &"hub".into(), false);
    let _dest_hub = relay_pair::pair_relays(&dest, &"host".into(), &hub, &"hub".into(), false);
    queue(&source, "allison@host", "cross-host", "message across two links");
    wait_until(|| pending(&dest).len() == 1 && pending(&source).is_empty() && pending(&hub).is_empty()).await;
    let outbound = federation_capture(&dest, "osso@host", "allison@host", true);
    let inbound = federation_capture(&receiver, "allison@host", "osso@host", false);
    let frame = outbound.frames.lock().unwrap()[0].to_value();
    assert_eq!(
        frame.get("data").unwrap().get("recipientHost"),
        Some(&JsValue::String("allison@host".into()))
    );
    inbound.relay.receive(&frame);
    let ack = inbound.frames.lock().unwrap()[0].to_value();
    outbound.relay.receive(&ack);
    assert!(pending(&dest).is_empty());
    let received = &pending(&receiver)[0];
    assert_eq!(received.sender_host, Some("osso@source".into()));
    let payload = read_runtime_mailbox_message_for_delivery(&receiver, received.id)
        .unwrap()
        .unwrap()
        .payload_data
        .unwrap();
    assert!(parse_lossless(&payload).unwrap().get("recipientHost").is_none());
    assert!(outbound.errors.lock().unwrap().is_empty());
    assert!(inbound.errors.lock().unwrap().is_empty());
}

fn relay_one(outbound: &FederationCapture, inbound: &FederationCapture) {
    let frame = outbound.frames.lock().unwrap().last().unwrap().to_value();
    inbound.relay.receive(&frame);
    let ack = inbound.frames.lock().unwrap().last().unwrap().to_value();
    outbound.relay.receive(&ack);
}

#[tokio::test]
async fn federation_reply_reaches_peer_user_on_its_spoke_and_returns() {
    let temp = tempfile::tempdir().unwrap();
    let allison = db(&temp, "allison.sqlite");
    let hub = db(&temp, "osso-hub.sqlite");
    let spoke = db(&temp, "osso-aso.sqlite");
    let _link = relay_pair::pair_relays(&spoke, &"aso".into(), &hub, &"host".into(), false);
    queue(&allison, "osso@aso", "to-aso", "reply to osso on aso");
    let allison_out = federation_capture(&allison, "allison@host", "osso@host", true);
    let hub_in = federation_capture(&hub, "osso@host", "allison@host", false);
    relay_one(&allison_out, &hub_in);
    wait_until(|| pending(&spoke).len() == 1 && pending(&hub).is_empty()).await;
    assert!(pending(&allison).is_empty());
    let received = &pending(&spoke)[0];
    assert_eq!(received.body, "reply to osso on aso");
    assert_eq!(received.sender_host, Some("allison@host".into()));
    assert_eq!(received.store_ref.message_id, "federated:allison@host:1");

    queue(&spoke, "allison@host", "back", "answer from aso");
    wait_until(|| pending(&spoke).len() == 1 && pending(&hub).len() == 1).await;
    let hub_out = federation_capture(&hub, "osso@host", "allison@host", true);
    let allison_in = federation_capture(&allison, "allison@host", "osso@host", false);
    relay_one(&hub_out, &allison_in);
    wait_until(|| pending(&hub).is_empty()).await;
    let back = &pending(&allison)[0];
    assert_eq!(back.body, "answer from aso");
    assert_eq!(back.sender_host, Some("osso@aso".into()));
    for capture in [&allison_out, &hub_in, &hub_out, &allison_in] {
        assert!(capture.errors.lock().unwrap().is_empty());
    }

    // Mail for a third user's address never enters this user's network.
    let stranger = federation_capture(&hub, "osso@host", "allison@host", false);
    stranger
        .relay
        .receive(&JsValue::from(mailbox("stranger", "bob@aso", 2)));
    assert_eq!(stranger.errors.lock().unwrap().len(), 1);
    assert_eq!(pending(&hub).len(), 0);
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

#[tokio::test]
async fn hub_id_with_at_sign_relays_plain_host_mail() {
    let temp = tempfile::tempdir().unwrap();
    let source = db(&temp, "source.sqlite");
    let hub = db(&temp, "hub.sqlite");
    queue(&source, "ordinary", "plain", "plain host mail");
    let _pair = relay_pair::pair_relays(&source, &"source".into(), &hub, &"user@hub".into(), false);
    wait_until(|| pending(&source).is_empty() && pending(&hub).len() == 1).await;
}

#[test]
fn federation_mail_contract_requires_ordinary_nonempty_body() {
    let id = "ordinary-message".into();
    let data = |kind: &str, body: Value| JsValue::from(json!({"kind": kind, "body": body}));
    assert!(is_federable_mail(&data("message", json!("hello")), &id));
    for kind in ["ask", "steer", "parent_request", "reply", "system"] {
        assert!(!is_federable_mail(&data(kind, json!("hello")), &id));
    }
    for body in [json!(null), json!(""), json!(42)] {
        assert!(!is_federable_mail(&data("message", body), &id));
    }
    assert!(!is_federable_mail(&JsValue::from(json!({"kind":"message"})), &id));
}

#[tokio::test]
async fn federation_outbound_drops_ineligible_row_and_continues() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "queue.sqlite");
    queue_kind(&path, "allison@host", "ordinary-reply", "same-user reply", "reply");
    queue_kind(&path, "allison@host", "ordinary-message", "hello", "message");
    let capture = federation_capture(&path, "osso@host", "allison@host", true);
    let frames = capture.frames.lock().unwrap();
    assert_eq!(frames.len(), 1);
    let RelayFrame::Mailbox(mailbox) = &frames[0] else {
        panic!("expected a mailbox row")
    };
    assert_eq!(mailbox.message_id, "ordinary-message");
    assert_eq!(pending(&path).len(), 1);
    assert_eq!(capture.errors.lock().unwrap().len(), 1);
    capture.relay.receive(
        &RelayFrame::Ack {
            kind: "mailbox".into(),
            id: mailbox.seq,
        }
        .to_value(),
    );
    assert!(pending(&path).is_empty());
}

#[tokio::test]
async fn federation_and_host_links_use_independent_sequences() {
    let temp = tempfile::tempdir().unwrap();
    let path = db(&temp, "sequence.sqlite");
    let peer = "osso@host".into();
    queue(&path, "ordinary", "host-message", "host mail");
    queue(&path, "osso@host", "federation-message", "federated mail");
    let host = next_relay_mailbox(&path, &peer, Some(&"host".into())).unwrap().unwrap();
    let federation = next_relay_mailbox_for_link(&path, &peer, None, MailboxLinkKind::Federation)
        .unwrap()
        .unwrap();
    assert_eq!(host.message_id, "host-message");
    assert_eq!(federation.message_id, "federation-message");
    assert_eq!(host.seq, 1);
    assert_eq!(federation.seq, 1);
    let receiver = db(&temp, "receiver.sqlite");
    let host_message = mailbox("local-host-message", "host", 1);
    let RelayFrame::Mailbox(host_message) =
        pi_coding_agent::core::host_relay::parse_frame(&JsValue::from(host_message)).unwrap()
    else {
        panic!("expected host mailbox")
    };
    import_relay_mailbox(&receiver, &peer, &host_message, &"host".into()).unwrap();
    let capture = federation_capture(&receiver, "allison@host", "osso@host", false);
    capture
        .relay
        .receive(&JsValue::from(mailbox("local-federated-message", "allison@host", 1)));
    let messages = pending(&receiver);
    assert!(
        messages
            .iter()
            .any(|message| message.store_ref.message_id == "local-host-message")
    );
    assert!(
        messages
            .iter()
            .any(|message| message.store_ref.message_id == "federated:osso@host:1")
    );
    assert!(capture.errors.lock().unwrap().is_empty());
}
