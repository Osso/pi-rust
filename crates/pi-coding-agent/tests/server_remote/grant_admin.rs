use super::{Client, Engine, Machine, TIMEOUT};
use futures_util::FutureExt as _;
use serde_json::{Value, json};
use std::fs;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};

const LIST: &str = "list_remote_grants";
const REVOKE: &str = "revoke_remote_execution";
const SESSION: &str = "fixture-session";
const CREATED: &str = "2026-12-02T00:00:00.000Z";

#[tokio::test]
async fn grant_admin_native_hub_and_frozen_spoke() {
    mixed_grant_admin(Engine::Native, Engine::FrozenGrantAdmin).await;
}

#[tokio::test]
async fn grant_admin_frozen_hub_and_native_spoke() {
    mixed_grant_admin(Engine::FrozenGrantAdmin, Engine::Native).await;
}

async fn mixed_grant_admin(hub_engine: Engine, spoke_engine: Engine) {
    // This fixture starts no session or provider.
    let unused_provider = ([127, 0, 0, 1], 0).into();
    let mut hub = Machine::new(hub_engine, "hub-id", unused_provider, None);
    let mut spoke = Machine::new(spoke_engine, "spoke-id", unused_provider, Some(&hub));
    let bridge = tempfile::tempdir().unwrap();
    fs::create_dir(bridge.path().join("pi")).unwrap();
    let listener = UnixListener::bind(bridge.path().join("pi/server.sock")).unwrap();
    spoke.settings["server"]["hubCommand"] = json!(hub.connector_argv(bridge.path()));
    for machine in [&mut hub, &mut spoke] {
        machine.settings["server"]["allowRemoteExecution"] = json!(false);
        machine.write_settings();
    }

    let (hub_daemon, mut hub_local) = hub.start_daemon().await;
    let (spoke_daemon, mut spoke_local) = spoke.start_daemon().await;
    let proof = AssertUnwindSafe(async {
        let (mut to_hub, mut to_spoke) = connect_link(&listener, &hub).await;
        assert_local_admin(&hub, &mut hub_local, &mut to_hub, spoke.host, LinkOrigin::Spoke).await;
        assert_local_admin(&spoke, &mut spoke_local, &mut to_spoke, hub.host, LinkOrigin::Hub).await;
    })
    .catch_unwind()
    .await;
    spoke_daemon.stop().await;
    hub_daemon.stop().await;
    if let Err(failure) = proof {
        resume_unwind(failure);
    }
}

async fn connect_link(listener: &UnixListener, hub: &Machine) -> (Client, Client) {
    let (stream, _) = tokio::time::timeout(TIMEOUT, listener.accept()).await.unwrap().unwrap();
    let mut to_spoke = Client::new(stream);
    let mut to_hub = Client::new(UnixStream::connect(hub.socket_path()).await.unwrap());
    // Pass the real handshake unchanged. Then inject both denied origins directly:
    // a conforming local grant command must never be forwarded by either daemon.
    let hello = read_wire(&mut to_spoke, |frame| frame["type"] == "link_hello").await;
    to_hub.socket.get_mut().write_all(hello.as_bytes()).await.unwrap();
    let ack = read_wire(&mut to_hub, |frame| frame["type"] == "link_hello_ack").await;
    to_spoke.socket.get_mut().write_all(ack.as_bytes()).await.unwrap();
    (to_hub, to_spoke)
}

async fn assert_local_admin(machine: &Machine, local: &mut Client, link: &mut Client, peer: &str, origin: LinkOrigin) {
    let list = json!({"id":"list","type":LIST,"hostId":peer});
    exchange(local, json!({"id":"list","type":LIST}), listed(&[])).await;
    let records = seed_issued_records(machine, peer);
    let corrupt = issued_dir(machine).join(format!("{:064x}.json", records.len()));
    fs::write(&corrupt, "malformed fixture").unwrap();
    assert_link_denials(link, peer, origin).await;
    assert_invalid_revoke(local, peer).await;
    fs::remove_file(corrupt).unwrap();
    exchange(local, list.clone(), listed(&records)).await;

    // Revoke accepts literal nonempty strings, including a local host and an arbitrary session ID.
    let unmatched = json!({"id":"revoke","type":REVOKE,"hostId":machine.host,"sessionId":" ../missing "});
    exchange(local, unmatched, success("revoke", REVOKE, json!({}))).await;
    exchange(local, list.clone(), listed(&records)).await;
    let revoke = json!({"id":"revoke","type":REVOKE,"hostId":peer,"sessionId":SESSION});
    for _ in 0..2 {
        exchange(local, revoke.clone(), success("revoke", REVOKE, json!({}))).await;
        exchange(local, list.clone(), listed(&records[2..])).await;
    }
}

fn seed_issued_records(machine: &Machine, peer: &str) -> [Value; 4] {
    let pair = json!({"hostId":peer,"sessionId":SESSION,"createdAt":CREATED});
    let records = [
        pair.clone(),
        pair,
        json!({"hostId":peer,"sessionId":"other-session","createdAt":CREATED}),
        json!({"hostId":"other-peer-🦀","sessionId":SESSION,"createdAt":CREATED}),
    ];
    let directory = issued_dir(machine);
    fs::create_dir(&directory).unwrap();
    for (index, record) in records.iter().enumerate() {
        // Synthetic digest-shaped names; no token is issued or stored.
        fs::write(directory.join(format!("{index:064x}.json")), record.to_string()).unwrap();
    }
    records
}

fn issued_dir(machine: &Machine) -> PathBuf {
    machine.path("agent/remote-grants-issued")
}

async fn assert_invalid_revoke(local: &mut Client, peer: &str) {
    let requests = [
        json!({"id":"invalid","type":REVOKE,"sessionId":SESSION}),
        json!({"id":"invalid","type":REVOKE,"hostId":peer}),
        json!({"id":"invalid","type":REVOKE,"hostId":7,"sessionId":SESSION}),
        json!({"id":"invalid","type":REVOKE,"hostId":peer,"sessionId":null}),
        json!({"id":"invalid","type":REVOKE,"hostId":"","sessionId":SESSION}),
        json!({"id":"invalid","type":REVOKE,"hostId":peer,"sessionId":""}),
    ];
    let expected = failure(
        "invalid",
        REVOKE,
        "invalid_request",
        "revoke_remote_execution needs hostId and sessionId",
    );
    for request in requests {
        exchange(local, request, expected.clone()).await;
    }
}

#[derive(Clone, Copy)]
enum LinkOrigin {
    Hub,
    Spoke,
}

async fn assert_link_denials(link: &mut Client, peer: &str, origin: LinkOrigin) {
    let requests = [
        ("remote-list", LIST, json!({"id":"remote-list","type":LIST})),
        ("remote-invalid", REVOKE, json!({"id":"remote-invalid","type":REVOKE})),
        (
            "remote-revoke",
            REVOKE,
            json!({"id":"remote-revoke","type":REVOKE,"hostId":peer,"sessionId":SESSION}),
        ),
    ];
    for (id, command, mut request) in requests {
        let (request, expected) = if matches!(origin, LinkOrigin::Hub) {
            let message = format!("{command} requires a local connection to the grantor");
            let mut response = failure(id, command, "not_allowed", &message);
            request["client"] = json!("fixture-client");
            response["client"] = json!("fixture-client");
            (request, response)
        } else {
            let message = format!("A spoke link cannot send {command}");
            let response = failure(id, command, "not_allowed", &message);
            (
                json!({"type":"link_request","frame":request}),
                json!({"type":"link_reply","frame":response}),
            )
        };
        exchange(link, request, expected).await;
    }
}

#[tokio::test]
async fn grant_admin_never_echoes_foreign_fields_or_corrupt_storage() {
    let machine = Machine::new(Engine::Native, "local-id", ([127, 0, 0, 1], 0).into(), None);
    let (daemon, mut client) = machine.start_daemon().await;
    let proof = AssertUnwindSafe(async {
        let directory = issued_dir(&machine);
        fs::create_dir(&directory).unwrap();
        let path = directory.join(format!("{:064x}.json", 1));
        fs::write(&path, "malformed synthetic-token-canary").unwrap();
        let message = "Invalid JSON in a remote grant record";
        let revoke = json!({"id":"revoke","type":REVOKE,"hostId":"peer","sessionId":SESSION});
        exchange(&mut client, revoke, failure("revoke", REVOKE, "server_error", message)).await;
        let list = json!({"id":"list","type":LIST});
        exchange(
            &mut client,
            list.clone(),
            failure("list", LIST, "server_error", message),
        )
        .await;

        let metadata = json!({"hostId":"peer","sessionId":SESSION,"createdAt":CREATED});
        let mut foreign = metadata.clone();
        foreign["token"] = json!("synthetic-token-canary");
        foreign["hash"] = json!("synthetic-hash-canary");
        fs::write(path, foreign.to_string()).unwrap();
        exchange(&mut client, list, listed(&[metadata])).await;
    })
    .catch_unwind()
    .await;
    daemon.stop().await;
    if let Err(failure) = proof {
        resume_unwind(failure);
    }
}

fn listed(grants: &[Value]) -> Value {
    success("list", LIST, json!({"grants":grants}))
}

fn success(id: &str, command: &str, data: Value) -> Value {
    json!({"type":"response","id":id,"command":command,"success":true,"data":data})
}

fn failure(id: &str, command: &str, code: &str, message: &str) -> Value {
    json!({"type":"response","id":id,"command":command,"success":false,"error":{"code":code,"message":message}})
}

async fn exchange(client: &mut Client, request: Value, expected: Value) {
    let id = request.get("id").unwrap_or(&request["frame"]["id"]);
    let wire = format!("{request}\n");
    client.socket.get_mut().write_all(wire.as_bytes()).await.unwrap();
    let actual = read_wire(client, |frame| &frame["id"] == id || &frame["frame"]["id"] == id).await;
    assert!(!actual.contains("synthetic-token-canary") && !actual.contains("synthetic-hash-canary"));
    assert_eq!(actual, format!("{expected}\n"));
}

async fn read_wire(client: &mut Client, matches: impl Fn(&Value) -> bool) -> String {
    tokio::time::timeout(TIMEOUT, async {
        let mut line = String::new();
        loop {
            assert_ne!(
                client.socket.read_line(&mut line).await.unwrap(),
                0,
                "admin wire closed"
            );
            if matches(&serde_json::from_str(&line).unwrap()) {
                return line;
            }
            line.clear();
        }
    })
    .await
    .expect("admin wire response timed out")
}
