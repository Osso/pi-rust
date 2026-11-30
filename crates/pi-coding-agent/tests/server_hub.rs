#[path = "support/oracle.rs"]
mod oracle;

use std::sync::{Arc, Mutex};

use pi_coding_agent::cli::server_hub::ServerHub;
use pi_coding_agent::cli::server_load::MachineLoad;
use pi_js_compat::js_json::{JsValue, parse_lossless};
use serde_json::{Value, json};

fn frame(value: Value) -> JsValue {
    parse_lossless(value.to_string()).expect("frame is valid JSON")
}

fn wire(value: &JsValue) -> Value {
    value.to_serde().expect("frame contains scalar JSON")
}

fn machine_summary(value: &JsValue, include_load: bool) -> Value {
    let machine = wire(value);
    let mut summary = json!({
        "hostId": machine.get("hostId"),
        "status": machine.get("status"),
        "hasServerInstanceId": machine.get("serverInstanceId").is_some(),
        "home": machine.get("home"),
        "hasLoad": machine.get("load").is_some(),
    });
    if include_load {
        summary["load"] = machine["load"].clone();
    }
    summary
}

fn string_array(values: &[JsValue], key: &str) -> Value {
    Value::Array(
        values
            .iter()
            .map(|value| {
                value
                    .get(key)
                    .and_then(JsValue::as_string)
                    .map(|text| text.to_utf8_lossy())
                    .unwrap_or_default()
                    .into()
            })
            .collect(),
    )
}

#[test]
fn hub_routes_requests_replies_and_events_with_host_tags() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":1,"operation":"routing"}));

    let mut hub = ServerHub::new("agent-server".into());
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sent_copy = Arc::clone(&sent);
    let link = hub
        .register(
            "travel-laptop".into(),
            "travel-instance".into(),
            Arc::new(move |value| sent_copy.lock().expect("sent frames lock").push(value)),
            None,
        )
        .expect("register spoke");
    let received = Arc::new(Mutex::new(Vec::new()));
    let received_copy = Arc::clone(&received);
    let client = hub.add_client(Arc::new(move |value| {
        received_copy.lock().expect("received frames lock").push(value);
    }));
    assert!(hub.forward(
        &client,
        &frame(json!({"id":"c-1","type":"attach_session","hostId":"travel-laptop","sessionId":"s1"}))
    ));
    let forwarded = sent
        .lock()
        .expect("sent frames lock")
        .last()
        .cloned()
        .expect("forwarded request");
    hub.accept(
        &link,
        &frame(json!({"type":"response","id":"hub-3","command":"attach_session","success":true,"data":{}})),
    );
    hub.accept(
        &link,
        &frame(json!({"type":"session_event","sessionId":"s1","sequence":1,"client":"c1"})),
    );
    let actual: Value = json!({
        "forwarded": wire(&forwarded),
        "received": received.lock().expect("received frames lock").iter().map(wire).collect::<Vec<_>>(),
    });
    assert_eq!(actual, expected["result"]);
}

#[test]
fn hub_tags_spoke_session_and_question_list_responses() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":5,"operation":"listResponses"}));

    let mut hub = ServerHub::new("agent-server".into());
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sent_copy = Arc::clone(&sent);
    let link = hub
        .register(
            "travel-laptop".into(),
            "travel-instance".into(),
            Arc::new(move |value| sent_copy.lock().expect("sent frames lock").push(value)),
            None,
        )
        .expect("register spoke");
    let received = Arc::new(Mutex::new(Vec::new()));
    let received_copy = Arc::clone(&received);
    let client = hub.add_client(Arc::new(move |value| {
        received_copy.lock().expect("received frames lock").push(value);
    }));
    assert!(hub.forward(
        &client,
        &frame(json!({"id":"client-sessions","type":"list_sessions","hostId":"travel-laptop"}))
    ));
    assert!(hub.forward(
        &client,
        &frame(json!({"id":"client-questions","type":"list_questions","hostId":"travel-laptop"}))
    ));
    let forwarded = sent
        .lock()
        .expect("sent frames lock")
        .iter()
        .skip(2)
        .cloned()
        .collect::<Vec<_>>();
    hub.accept(
        &link,
        &frame(json!({
            "type":"response","id":wire(&forwarded[0])["id"],"command":"list_sessions","success":true,
            "data":{"sessions":[{"sessionId":"s1","status":"idle"}]}
        })),
    );
    hub.accept(
        &link,
        &frame(json!({
            "type":"response","id":wire(&forwarded[1])["id"],"command":"list_questions","success":true,
            "data":{"questions":[{"questionId":"q1","state":"pending"}]}
        })),
    );
    let actual = json!({
        "forwarded": forwarded.iter().map(wire).collect::<Vec<_>>(),
        "received": received.lock().expect("received frames lock").iter().map(wire).collect::<Vec<_>>(),
    });
    assert_eq!(actual, expected["result"]);
}

#[test]
fn hub_session_inventory_events_update_cache_and_publish_host_tags() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":6,"operation":"sessionEvents"}));

    let mut hub = ServerHub::new("agent-server".into());
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_copy = Arc::clone(&events);
    hub.add_listener(Arc::new(move |value| {
        events_copy.lock().expect("events lock").push(value)
    }));
    let link = hub
        .register("travel-laptop".into(), "travel-instance".into(), Arc::new(|_| {}), None)
        .expect("register spoke");
    hub.accept(
        &link,
        &frame(json!({
            "type":"session_updated","client":"hub",
            "session":{"sessionId":"s1","status":"running"}
        })),
    );
    hub.accept(
        &link,
        &frame(json!({
            "type":"session_updated","client":"hub",
            "session":{"sessionId":"s2","status":"idle"}
        })),
    );
    hub.accept(
        &link,
        &frame(json!({"type":"session_removed","client":"hub","sessionId":"s1"})),
    );
    let actual = json!({
        "sessions": hub.cached_sessions().iter().map(wire).collect::<Vec<_>>(),
        "events": events.lock().expect("events lock").iter().skip(1).map(wire).collect::<Vec<_>>(),
    });
    assert_eq!(actual, expected["result"]);
}

#[test]
fn hub_keeps_snapshots_stale_offline_and_refreshes_after_reconnect() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":2,"operation":"snapshot"}));

    let mut hub = ServerHub::new("agent-server".into());
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_copy = Arc::clone(&events);
    hub.add_listener(Arc::new(move |value| {
        events_copy.lock().expect("events lock").push(value)
    }));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sent_copy = Arc::clone(&sent);
    let link = hub
        .register(
            "travel-laptop".into(),
            "travel-instance".into(),
            Arc::new(move |value| sent_copy.lock().expect("sent frames lock").push(value)),
            Some("/spoke/home".into()),
        )
        .expect("register spoke");
    hub.set_load(
        &link,
        MachineLoad {
            cpu: 13.0,
            memory: 47.0,
        },
    );
    let initial = sent.lock().expect("sent frames lock").clone();
    hub.accept(
        &link,
        &frame(json!({
            "type":"response","id":"hub-1","command":"list_sessions","success":true,
            "data":{"sessions":[{"sessionId":"s1","status":"idle"}]}
        })),
    );
    hub.accept(
        &link,
        &frame(json!({
            "type":"question_updated","client":"hub","question":{"questionId":"q1","state":"pending"}
        })),
    );
    let duplicate_refused = hub
        .register(
            "travel-laptop".into(),
            "duplicate-instance".into(),
            Arc::new(|_| {}),
            None,
        )
        .is_none();
    let cached_online = hub.cached_sessions();
    let machines_online = hub.machines().expect("machine home resolves");
    hub.disconnect(&link);
    let machines_offline = hub.machines().expect("machine home resolves");
    let cached_offline = hub.cached_sessions();
    let next_sent = Arc::new(Mutex::new(Vec::new()));
    let next_copy = Arc::clone(&next_sent);
    let reconnect = hub
        .register(
            "travel-laptop".into(),
            "next-instance".into(),
            Arc::new(move |value| next_copy.lock().expect("sent frames lock").push(value)),
            None,
        )
        .expect("reconnect spoke");
    let cached_reconnected = hub.cached_sessions();
    hub.accept(
        &reconnect,
        &frame(json!({
            "type":"question_updated","client":"hub","question":{"questionId":"q1","state":"answered"}
        })),
    );
    let event_types: Vec<_> = events
        .lock()
        .expect("events lock")
        .iter()
        .map(|event| {
            event
                .get("type")
                .and_then(JsValue::as_string)
                .map(|value| value.to_utf8_lossy())
                .unwrap_or_default()
        })
        .collect();
    let actual = json!({
        "initialRequestTypes": string_array(&initial, "type"),
        "duplicateRefused": duplicate_refused,
        "cachedOnline": cached_online.iter().map(wire).collect::<Vec<_>>(),
        "machinesOnline": machines_online.iter().map(|machine| {
            let include_load = wire(machine).get("hostId").is_some_and(|host| host == "travel-laptop");
            machine_summary(machine, include_load)
        }).collect::<Vec<_>>(),
        "machinesOffline": machines_offline.iter().map(|machine| machine_summary(machine, false)).collect::<Vec<_>>(),
        "cachedOffline": cached_offline.iter().map(wire).collect::<Vec<_>>(),
        "cachedReconnected": cached_reconnected.iter().map(wire).collect::<Vec<_>>(),
        "questionsAfterAnswer": hub.cached_questions().iter().map(wire).collect::<Vec<_>>(),
        "eventTypes": event_types,
        "reconnectRequestTypes": string_array(&next_sent.lock().expect("reconnect frames lock"), "type"),
    });
    assert_eq!(actual, expected["result"]);
}

#[test]
fn hub_disconnect_fails_pending_requests_and_disables_forwarding() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":3,"operation":"disconnect"}));

    let mut hub = ServerHub::new("agent-server".into());
    let link = hub
        .register("aso".into(), "aso-instance".into(), Arc::new(|_| {}), None)
        .expect("register spoke");
    let received = Arc::new(Mutex::new(Vec::new()));
    let received_copy = Arc::clone(&received);
    let client = hub.add_client(Arc::new(move |value| {
        received_copy.lock().expect("received frames lock").push(value);
    }));
    assert!(hub.forward(
        &client,
        &frame(json!({"id":"c-9","type":"start_session","hostId":"aso","cwd":"/tmp"}))
    ));
    hub.disconnect(&link);
    let can_forward = hub.forward(
        &client,
        &frame(json!({"id":"c-10","type":"list_sessions","hostId":"aso"})),
    );
    let actual = json!({
        "responses": received.lock().expect("received frames lock").iter().map(wire).collect::<Vec<_>>(),
        "canForward": can_forward,
    });
    assert_eq!(actual, expected["result"]);
}

#[test]
fn hub_client_removal_clears_pending_requests_and_closes_spoke_client_state() {
    let mut source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let expected: Value = source.request(&json!({"id":4,"operation":"removeClient"}));

    let mut hub = ServerHub::new("agent-server".into());
    let spoke_frames = Arc::new(Mutex::new(Vec::new()));
    let spoke_frames_copy = Arc::clone(&spoke_frames);
    let link = hub
        .register(
            "travel-laptop".into(),
            "travel-instance".into(),
            Arc::new(move |value| spoke_frames_copy.lock().expect("spoke frames lock").push(value)),
            None,
        )
        .expect("register spoke");
    let client_frames = Arc::new(Mutex::new(Vec::new()));
    let client_frames_copy = Arc::clone(&client_frames);
    let client = hub.add_client(Arc::new(move |value| {
        client_frames_copy.lock().expect("client frames lock").push(value);
    }));
    assert!(hub.forward(
        &client,
        &frame(json!({"id":"c-1","type":"attach_session","hostId":"travel-laptop","sessionId":"s1"}))
    ));
    let forwarded = spoke_frames
        .lock()
        .expect("spoke frames lock")
        .last()
        .cloned()
        .expect("forwarded frame");
    let forwarded_id = wire(&forwarded)["id"].clone();
    hub.remove_client(&client);
    hub.accept(
        &link,
        &frame(json!({"type":"response","id":forwarded_id,"command":"attach_session","success":true,"data":{}})),
    );
    let spoke_frames = spoke_frames.lock().expect("spoke frames lock");
    let actual = json!({
        "forwarded": wire(&forwarded),
        "closeFrame": wire(spoke_frames.last().expect("client-closed frame")),
        "clientFrames": client_frames.lock().expect("client frames lock").iter().map(wire).collect::<Vec<_>>(),
    });
    assert_eq!(actual, expected["result"]);
}
