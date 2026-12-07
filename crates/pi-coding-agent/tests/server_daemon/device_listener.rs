use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
    complete_supervisor_request, post_supervisor_request,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};
use tokio::process::Child;

use super::{RealDaemonFixture, connect_to_starting_daemon, daemon_data, daemon_event, daemon_request};

// Public test fixture generated with OpenSSL, never used for a real device.
const TEST_PKCS8: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgpMRy0DzeQGscwKWjAsojOCCco2pzbufMpYHcGQr0/xehRANCAAQAk/mbVvJGeOA11Oersv5siOU+Nx0Fep73RYpr6sy7f5lP0L7PQonFbKkWQ9d3S5r5iW+bfTEikBe8fhf+dJNX";
const TEST_SPKI: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEAJP5m1byRnjgNdTnq7L+bIjlPjcdBXqe90WKa+rMu3+ZT9C+z0KJxWypFkPXd0ua+Ylvm30xIpAXvH4X/nSTVw==";
pub(super) const TEST_FINGERPRINT: &str = "SHA256:xnqUoHe4Vtf+7upMx/D4BFqoqYrYIuJihF82G4ErNh8";

pub(super) struct DeviceKey(EcdsaKeyPair);

impl DeviceKey {
    pub(super) fn fixture() -> Self {
        let pkcs8 = STANDARD.decode(TEST_PKCS8).unwrap();
        Self(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8).unwrap())
    }

    pub(super) fn generate() -> Self {
        Self(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap())
    }

    fn spki(&self) -> String {
        STANDARD.encode(self.0.public_key().as_der().unwrap().as_ref())
    }

    pub(super) fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.0.public_key().as_der().unwrap().as_ref());
        format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
    }

    fn sign(&self, request: &Value) -> Value {
        let payload = request.to_string();
        let sig = self.0.sign(&SystemRandom::new(), payload.as_bytes()).unwrap();
        json!({"key":self.spki(),"payload":payload,"sig":STANDARD.encode(sig.as_ref())})
    }
}

fn now_ms() -> i64 {
    pi_js_compat::date::js_now_millis() as i64
}

pub(super) fn hello(id: &str, nonce: u32) -> Value {
    json!({"id":id,"type":"hello","version":1,"ts":now_ms(),"nonce":format!("test-nonce-{nonce:08}")})
}

pub(super) fn reserve_address() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

pub(super) fn write_settings(fixture: &RealDaemonFixture, server: Value) {
    let settings = json!({"server":server,"supervisor":{"sessionId":"test-supervisor"}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
}

pub(super) fn settings(address: SocketAddr, cidr: &str) -> Value {
    json!({"deviceListener":{"listen":address.to_string(),"allowedSources":[cidr]}})
}

async fn start_host(fixture: &RealDaemonFixture, host: &str) -> (Child, BufReader<UnixStream>) {
    let mut child = fixture.server_command().env("PI_SERVER_HOST_ID", host).spawn().unwrap();
    let socket = fixture.path("runtime/pi/server.sock");
    let client = connect_to_starting_daemon(&mut child, &socket).await;
    (child, BufReader::new(client))
}

async fn device_frame(client: &mut BufReader<TcpStream>, mut matches: impl FnMut(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut line = String::new();
            assert_ne!(
                client.read_line(&mut line).await.unwrap(),
                0,
                "device connection closed before response"
            );
            let frame = serde_json::from_str(&line).unwrap();
            if matches(&frame) {
                return frame;
            }
        }
    })
    .await
    .expect("device gets expected frame")
}

async fn send(client: &mut BufReader<TcpStream>, frame: &Value, id: &Value) -> Value {
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    device_frame(client, |frame| frame["type"] == "response" && frame["id"] == *id).await
}

pub(super) async fn signed(client: &mut BufReader<TcpStream>, key: &DeviceKey, request: Value) -> Value {
    send(client, &key.sign(&request), &request["id"]).await
}

pub(super) async fn connect_device(address: SocketAddr) -> BufReader<TcpStream> {
    BufReader::new(
        TcpStream::connect(address)
            .await
            .expect("configured listener accepts TCP on loopback"),
    )
}

async fn expect_closed(stream: &mut TcpStream) {
    let result = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0]))
        .await
        .expect("connection closes");
    match result {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("expected EOF or reset without a frame, got {other:?}"),
    }
}

pub(super) fn assert_failure(frame: &Value, id: &Value, command: &str, code: &str) {
    assert_eq!(frame["id"], *id);
    assert_eq!(frame["type"], "response");
    assert_eq!(frame["command"], command);
    assert_eq!(frame["success"], false);
    assert_eq!(frame["error"]["code"], code, "{frame}");
    assert!(
        frame["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
    assert_eq!(frame["error"].as_object().unwrap().len(), 2);
    if code != "device_not_approved" {
        assert!(frame.get("data").is_none(), "{frame}");
    }
}

pub(super) async fn approve(admin: &mut BufReader<UnixStream>, fingerprint: &str) {
    let result = daemon_request(
        admin,
        json!({"type":"approve_device","id":"approve","fingerprint":fingerprint}),
    )
    .await;
    assert_eq!(daemon_data(result), json!({}));
}

#[tokio::test]
async fn device_listener_accepts_loopback_only_at_configured_address() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, _) = fixture.start().await;
    let _device = connect_device(address).await;
    let other = SocketAddr::from(([127, 0, 0, 2], address.port()));
    assert_eq!(
        TcpStream::connect(other).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn device_listener_ignores_project_settings_and_rejects_malformed_global_settings() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    std::fs::create_dir(fixture.path("work/.pi")).unwrap();
    std::fs::write(
        fixture.path("work/.pi/settings.json"),
        json!({"server":settings(address, "127.0.0.0/8")}).to_string(),
    )
    .unwrap();
    let (mut server, _) = fixture.start().await;
    assert_eq!(
        TcpStream::connect(address).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
    fixture.stop(&mut server).await;
    for malformed in [
        Value::Null,
        json!({"listen":"localhost:1234","allowedSources":["127.0.0.0/8"]}),
        settings(address, "127.0.0.0/33"),
    ] {
        write_settings(&fixture, json!({"deviceListener":malformed}));
        let child = fixture.spawn_server();
        let result = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(!result.status.success());
        assert!(!fixture.path("runtime/pi/server.sock").exists());
        assert!(TcpStream::connect(address).await.is_err());
    }
    assert!(
        std::fs::read_to_string(fixture.path("daemon.log"))
            .unwrap()
            .contains("server.deviceListener")
    );
}

#[tokio::test]
async fn device_listener_checks_frame_signature_time_replay_approval_and_allowlist_in_order() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, mut admin) = fixture.start().await;
    let key = DeviceKey::fixture();
    assert_eq!(key.spki(), TEST_SPKI);
    let mut client = connect_device(address).await;
    let mut request = hello("ordered", 1);
    request["type"] = json!("list_devices");
    request["ts"] = json!(now_ms() - 61_000);

    let mut bad = key.sign(&request);
    bad["key"] = json!("not a DER key");
    assert_failure(
        &send(&mut client, &bad, &request["id"]).await,
        &request["id"],
        "list_devices",
        "invalid_frame",
    );
    bad["key"] = json!(DeviceKey::generate().spki());
    assert_failure(
        &send(&mut client, &bad, &request["id"]).await,
        &request["id"],
        "list_devices",
        "bad_signature",
    );
    let stale = signed(&mut client, &key, request.clone()).await;
    assert_failure(&stale, &request["id"], "list_devices", "stale_request");
    request["ts"] = json!(now_ms() + 61_000);
    assert_failure(
        &signed(&mut client, &key, request.clone()).await,
        &request["id"],
        "list_devices",
        "stale_request",
    );
    request["ts"] = json!(now_ms());
    let pending = signed(&mut client, &key, request.clone()).await;
    assert_failure(&pending, &request["id"], "list_devices", "device_not_approved");
    assert_eq!(pending["data"], json!({"fingerprint":TEST_FINGERPRINT}));

    approve(&mut admin, TEST_FINGERPRINT).await;
    let mut other = connect_device(address).await;
    let replay = signed(&mut other, &key, request.clone()).await;
    assert_failure(&replay, &request["id"], "list_devices", "replay");
    let per_key = signed(&mut other, &DeviceKey::generate(), request.clone()).await;
    assert_failure(&per_key, &request["id"], "list_devices", "device_not_approved");

    for (nonce, command) in [
        "list_device_requests",
        "approve_device",
        "deny_device",
        "list_devices",
        "revoke_device",
        "link_hello",
        "session_rpc",
        "start_session",
        "list_directory",
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = hello("forbidden", 10 + nonce as u32);
        request["type"] = json!(command);
        let reply = signed(&mut client, &key, request).await;
        assert_failure(&reply, &json!("forbidden"), command, "forbidden");
    }
    let mut malformed = hello("short-nonce", 100);
    malformed["nonce"] = json!("short");
    let reply = signed(&mut client, &key, malformed).await;
    assert_failure(&reply, &json!("short-nonce"), "hello", "invalid_frame");

    let frame = key.sign(&hello("normal-dispatch", 101));
    let line = format!("{frame}");
    let slice = line.as_bytes();
    client.get_mut().write_all(&slice[..32]).await.unwrap();
    client.get_mut().write_all(&slice[32..]).await.unwrap();
    client.get_mut().write_all(b"\r\n").await.unwrap();
    let reply = device_frame(&mut client, |reply| reply["id"] == "normal-dispatch").await;
    assert_eq!(daemon_data(reply)["version"], 1);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn device_listener_expires_nonces_after_two_minutes() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, mut admin) = fixture.start().await;
    let key = DeviceKey::fixture();
    let mut client = connect_device(address).await;
    let result = signed(&mut client, &key, hello("before", 1)).await;
    assert_eq!(result["error"]["code"], "device_not_approved");
    approve(&mut admin, TEST_FINGERPRINT).await;
    let result = signed(&mut client, &key, hello("early", 1)).await;
    assert_eq!(result["error"]["code"], "replay");
    tokio::time::sleep(Duration::from_secs(120)).await;
    let result = signed(&mut client, &key, hello("expired", 1)).await;
    assert_eq!(daemon_data(result)["version"], 1);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn device_listener_caps_remembered_nonces_and_rejects_new_ones_when_full() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, mut admin) = fixture.start().await;
    let flooder = DeviceKey::generate();
    let phone = DeviceKey::fixture();
    let mut client = connect_device(address).await;
    let result = signed(&mut client, &phone, hello("pair", 0)).await;
    assert_failure(&result, &json!("pair"), "hello", "device_not_approved");
    approve(&mut admin, TEST_FINGERPRINT).await;
    for nonce in 0..1023 {
        let result = signed(&mut client, &flooder, hello(&format!("flood-{nonce}"), nonce)).await;
        assert_eq!(result["error"]["code"], "device_not_approved", "{result}");
    }
    let result = signed(&mut client, &flooder, hello("replayed", 7)).await;
    assert_failure(&result, &json!("replayed"), "hello", "replay");
    let result = signed(&mut client, &flooder, hello("full", 5000)).await;
    assert_failure(&result, &json!("full"), "hello", "rate_limited");
    assert_eq!(result["error"]["message"], "Too many device requests");
    let result = signed(&mut client, &phone, hello("approved-full", 5001)).await;
    assert_failure(&result, &json!("approved-full"), "hello", "rate_limited");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn device_listener_filters_sources_caps_connections_and_bounds_frames() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "192.0.2.0/24"));
    let (mut server, _) = fixture.start().await;
    expect_closed(connect_device(address).await.get_mut()).await;
    fixture.stop(&mut server).await;

    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, _) = fixture.start().await;
    let mut sockets = Vec::new();
    let key = DeviceKey::fixture();
    for nonce in 1..=8 {
        let mut client = connect_device(address).await;
        let pending = signed(&mut client, &key, hello("slot", nonce)).await;
        assert_failure(&pending, &json!("slot"), "hello", "device_not_approved");
        sockets.push(client);
    }
    expect_closed(connect_device(address).await.get_mut()).await;
    let mut client = sockets.pop().unwrap();
    let frame = key.sign(&hello("max-size", 20)).to_string();
    let padded = format!("{}{frame}\r\n", " ".repeat(64 * 1024 - frame.len()));
    client.get_mut().write_all(padded.as_bytes()).await.unwrap();
    let pending = device_frame(&mut client, |reply| reply["id"] == "max-size").await;
    assert_failure(&pending, &json!("max-size"), "hello", "device_not_approved");
    client.get_mut().write_all(&vec![b'x'; 64 * 1024 + 1]).await.unwrap();
    expect_closed(client.get_mut()).await;
    // The closed connection does not consume a slot.
    let mut replacement = connect_device(address).await;
    let pending = signed(&mut replacement, &key, hello("replacement", 21)).await;
    assert_failure(&pending, &json!("replacement"), "hello", "device_not_approved");
    fixture.stop(&mut server).await;
}

async fn pending_event(admin: &mut BufReader<UnixStream>) -> Value {
    daemon_event(admin, |event| event["type"] == "device_requests_updated").await
}

#[tokio::test]
async fn device_listener_deduplicates_caps_and_publishes_pending_requests() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let (mut server, mut admin) = fixture.start().await;
    let initial =
        daemon_data(daemon_request(&mut admin, json!({"type":"list_device_requests","id":"subscribe"})).await);
    assert_eq!(initial, json!({"requests":[]}));
    let mut client = connect_device(address).await;
    let key = DeviceKey::fixture();
    let fingerprint = key.fingerprint();
    let mut request = hello("pending", 1);
    request["device"] = json!("First name");
    let pending = signed(&mut client, &key, request.clone()).await;
    assert_eq!(pending["data"], json!({"fingerprint":fingerprint}));
    let first = pending_event(&mut admin).await;
    let list = first["requests"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["sourceIp"], "127.0.0.1");
    assert_eq!(list[0]["key"], TEST_SPKI);
    assert_eq!(list[0]["device"], "First name");
    assert_eq!(list[0]["firstSeen"], list[0]["lastSeen"]);
    tokio::time::sleep(Duration::from_millis(5)).await;
    request["device"] = json!("New name");
    request["nonce"] = json!("different-nonce-02");
    signed(&mut client, &key, request).await;
    let update = pending_event(&mut admin).await;
    assert_eq!(update["requests"].as_array().unwrap().len(), 1);
    assert_eq!(update["requests"][0]["device"], "New name");
    assert_eq!(update["requests"][0]["firstSeen"], list[0]["firstSeen"]);
    assert!(update["requests"][0]["lastSeen"].as_str() > list[0]["lastSeen"].as_str());

    let mut expected = vec![fingerprint.clone()];
    let mut second_key = None;
    for nonce in 3..=18 {
        let key = DeviceKey::generate();
        let result = signed(&mut client, &key, hello("pending", nonce)).await;
        assert_eq!(result["error"]["code"], "device_not_approved");
        expected.insert(0, key.fingerprint());
        if nonce == 3 {
            second_key = Some(key);
        }
    }
    expected.truncate(16);
    let result = daemon_data(daemon_request(&mut admin, json!({"type":"list_device_requests","id":"cap"})).await);
    let actual: Vec<_> = result["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["fingerprint"].as_str().unwrap())
        .collect();
    assert_eq!(actual, expected);
    let denied = expected.last().unwrap();
    assert_eq!(
        daemon_data(
            daemon_request(
                &mut admin,
                json!({"type":"deny_device","id":"deny","fingerprint":denied})
            )
            .await
        ),
        json!({})
    );
    let missing = daemon_request(
        &mut admin,
        json!({"type":"deny_device","id":"again","fingerprint":denied}),
    )
    .await;
    assert_failure(&missing, &json!("again"), "deny_device", "not_found");
    let result = signed(&mut client, &second_key.unwrap(), hello("retry", 19)).await;
    assert_eq!(result["data"]["fingerprint"], *denied);
    let event = pending_event(&mut admin).await;
    assert_eq!(event["requests"][0]["fingerprint"], *denied);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn device_listener_persists_approvals_and_revokes_live_connections() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    write_settings(&fixture, settings(address, "127.0.0.0/8"));
    let key = DeviceKey::fixture();
    let (mut server, mut admin) = fixture.start().await;
    let mut client = connect_device(address).await;
    let pending = signed(&mut client, &key, hello("before", 1)).await;
    assert_eq!(pending["error"]["code"], "device_not_approved");
    approve(&mut admin, TEST_FINGERPRINT).await;
    let path = fixture.path("agent/devices.json");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let persisted: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = &persisted[0];
    assert_eq!(record["key"], TEST_SPKI);
    assert_eq!(record["fingerprint"], TEST_FINGERPRINT);
    assert!(pi_js_compat::date::date_parse_millis(record["approvedAt"].as_str().unwrap()).is_some());
    assert_eq!(record["device"], Value::Null);
    assert_eq!(
        daemon_data(signed(&mut client, &key, hello("after", 2)).await)["version"],
        1
    );
    let pending = signed(&mut client, &DeviceKey::generate(), hello("volatile", 3)).await;
    assert_eq!(pending["error"]["code"], "device_not_approved");
    fixture.stop(&mut server).await;

    let (mut server, mut admin) = fixture.start().await;
    let devices = daemon_data(daemon_request(&mut admin, json!({"type":"list_devices","id":"persisted"})).await);
    let mut listed = persisted.clone();
    listed[0]["push"] = json!(false);
    assert_eq!(devices, json!({"devices":listed}));
    let pending =
        daemon_data(daemon_request(&mut admin, json!({"type":"list_device_requests","id":"after-restart"})).await);
    assert_eq!(pending, json!({"requests":[]}));
    let mut first = connect_device(address).await;
    let mut second = connect_device(address).await;
    assert_eq!(
        daemon_data(signed(&mut first, &key, hello("first", 2)).await)["version"],
        1
    );
    assert_eq!(
        daemon_data(signed(&mut second, &key, hello("second", 3)).await)["version"],
        1
    );
    let revoke = json!({"type":"revoke_device","id":"revoke","fingerprint":TEST_FINGERPRINT});
    assert_eq!(daemon_data(daemon_request(&mut admin, revoke.clone()).await), json!({}));
    expect_closed(first.get_mut()).await;
    expect_closed(second.get_mut()).await;
    assert_failure(
        &daemon_request(&mut admin, revoke).await,
        &json!("revoke"),
        "revoke_device",
        "not_found",
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
        json!([])
    );
    let mut retry = connect_device(address).await;
    assert_eq!(
        signed(&mut retry, &key, hello("revoked", 4)).await["error"]["code"],
        "device_not_approved"
    );
    fixture.stop(&mut server).await;
}

async fn assert_spoke_cannot_administer_hub(hub: &RealDaemonFixture) {
    let socket = UnixStream::connect(hub.path("runtime/pi/server.sock")).await.unwrap();
    let mut link = BufReader::new(socket);
    let hello = json!({"type":"link_hello","version":1,"hostId":"untrusted-spoke","serverInstanceId":"fixture"});
    link.get_mut().write_all(format!("{hello}\n").as_bytes()).await.unwrap();
    daemon_event(&mut link, |frame| frame["type"] == "link_hello_ack").await;
    let request = json!({"type":"link_request","frame":{"type":"list_devices","id":"spoke-admin"}});
    link.get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let reply = daemon_event(&mut link, |frame| frame["type"] == "link_reply").await;
    assert_failure(&reply["frame"], &json!("spoke-admin"), "list_devices", "not_allowed");
}

pub(super) fn seed_inbox_question(fixture: &RealDaemonFixture) -> String {
    let db = fixture.db();
    let input = PostSupervisorRequestInput {
        sender_session_id: "on-spoke".into(),
        project_id: "test-project".into(),
        kind: SupervisorRequestKind::Question,
        payload: pi_js_compat::js_json::parse_lossless(
            json!({"inbox":true,"questions":[{"question":"Is the page open?"}]}).to_string(),
        )
        .unwrap()
        .into_object()
        .unwrap(),
        reply_to: Some(
            pi_js_compat::js_json::to_value(&SupervisorReplyRoute {
                session_id: "on-spoke".into(),
                agent_id: None,
                request_id: "test-ask".into(),
                host: None,
            })
            .unwrap(),
        ),
        deadline_at: pi_coding_agent::utils::iso_time::format_iso_millis(now_ms() + 60_000),
    };
    let id = post_supervisor_request(&db, &input).unwrap();
    let token = "device-listener-test".into();
    assert_eq!(claim_next_supervisor_request(&db, &token).unwrap().unwrap().id, id);
    complete_supervisor_request(
        &db,
        id,
        &token,
        &json!({"kind":"escalate","reason":"Ask the user"}).into(),
    )
    .unwrap();
    format!("a{id}")
}

#[tokio::test]
async fn device_listener_routes_remote_commands_and_admin_events_and_shares_cli_ask_store() {
    let hub = RealDaemonFixture::new();
    let spoke = RealDaemonFixture::new();
    let hub_addr = reserve_address();
    let mut hub_settings = settings(hub_addr, "127.0.0.0/8");
    hub_settings["hub"] = json!("test-hub");
    write_settings(&hub, hub_settings);
    let (mut hub_server, mut admin) = start_host(&hub, "test-hub").await;
    assert_spoke_cannot_administer_hub(&hub).await;
    let key = DeviceKey::fixture();
    let mut hub_device = connect_device(hub_addr).await;
    assert_eq!(
        signed(&mut hub_device, &key, hello("hub-pending", 1)).await["error"]["code"],
        "device_not_approved"
    );
    approve(&mut admin, TEST_FINGERPRINT).await;
    let mut machines = hello("machines", 2);
    machines["type"] = json!("list_machines");
    assert_eq!(
        daemon_data(signed(&mut hub_device, &key, machines).await)["machines"][0]["hostId"],
        "test-hub"
    );

    let spoke_addr = reserve_address();
    let mut spoke_settings = settings(spoke_addr, "127.0.0.0/8");
    spoke_settings["hub"] = json!("test-hub");
    spoke_settings["hubCommand"] = json!([
        "env",
        format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display()),
        env!("CARGO_BIN_EXE_pi"),
        "server",
        "--link"
    ]);
    write_settings(&spoke, spoke_settings);
    spoke.seed_ended_session("on-spoke");
    let (mut spoke_server, _) = start_host(&spoke, "test-spoke").await;
    let machine = device_frame(&mut hub_device, |frame| {
        frame["type"] == "machine_updated" && frame["machine"]["hostId"] == "test-spoke"
    })
    .await;
    assert_eq!(machine["machine"]["status"], "online");

    assert_spoke_questions_dispatch(&spoke, &mut hub_device, &key).await;
    assert_spoke_approval_through_hub(&mut admin, spoke_addr, &key).await;
    assert_asked_entries_match_cli(&hub, &mut admin, &mut hub_device, &key).await;
    spoke.stop(&mut spoke_server).await;
    hub.stop(&mut hub_server).await;
}

async fn assert_spoke_questions_dispatch(
    spoke: &RealDaemonFixture,
    hub_device: &mut BufReader<TcpStream>,
    key: &DeviceKey,
) {
    let mut sessions = hello("sessions", 3);
    sessions["type"] = json!("list_sessions");
    sessions["hostId"] = json!("test-spoke");
    let result = signed(hub_device, key, sessions).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(daemon_data(result)["sessions"][0]["sessionId"], "on-spoke");
    let mut questions = hello("questions", 4);
    questions["type"] = json!("list_questions");
    questions["hostId"] = json!("test-spoke");
    let result = signed(hub_device, key, questions).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(daemon_data(result)["questions"], json!([]));

    spoke.seed_ended_session("new-on-spoke");
    let session_event = device_frame(hub_device, |frame| {
        frame["type"] == "session_updated" && frame["session"]["sessionId"] == "new-on-spoke"
    })
    .await;
    assert_eq!(session_event["hostId"], "test-spoke");
    let agent_question = seed_inbox_question(spoke);
    let question_event = device_frame(hub_device, |frame| {
        frame["type"] == "question_updated" && frame["question"]["questionId"] == agent_question
    })
    .await;
    assert_eq!(question_event["hostId"], "test-spoke");
    let mut answer = hello("answer", 7);
    answer["type"] = json!("answer_question");
    answer["hostId"] = json!("test-spoke");
    answer["questionId"] = json!(agent_question);
    answer["answers"] = json!({"Is the page open?":"Yes"});
    let result = signed(hub_device, key, answer).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(
        daemon_data(result)["question"]["answers"],
        json!({"Is the page open?":"Yes"})
    );
}

async fn assert_spoke_approval_through_hub(admin: &mut BufReader<UnixStream>, spoke_addr: SocketAddr, key: &DeviceKey) {
    let list = daemon_request(
        admin,
        json!({"type":"list_device_requests","id":"remote-list","hostId":"test-spoke"}),
    )
    .await;
    assert_eq!(list["hostId"], "test-spoke");
    assert_eq!(daemon_data(list), json!({"requests":[]}));
    let mut spoke_device = connect_device(spoke_addr).await;
    assert_eq!(
        signed(&mut spoke_device, key, hello("spoke-pending", 1)).await["error"]["code"],
        "device_not_approved"
    );
    let event = pending_event(admin).await;
    assert_eq!(event["hostId"], "test-spoke");
    assert_eq!(event["requests"][0]["fingerprint"], TEST_FINGERPRINT);
    let mut refresh = hello("spoke-refresh", 3);
    refresh["device"] = json!("Spoke phone");
    assert_eq!(
        signed(&mut spoke_device, key, refresh).await["error"]["code"],
        "device_not_approved"
    );
    let refresh = pending_event(admin).await;
    assert_eq!(refresh["hostId"], "test-spoke");
    assert_eq!(refresh["requests"][0]["device"], "Spoke phone");
    let approval = daemon_request(
        admin,
        json!({"type":"approve_device","id":"approve-spoke","hostId":"test-spoke","fingerprint":TEST_FINGERPRINT}),
    )
    .await;
    assert_eq!(approval["hostId"], "test-spoke");
    assert_eq!(daemon_data(approval), json!({}));
    assert_eq!(
        daemon_data(signed(&mut spoke_device, key, hello("spoke-approved", 2)).await)["hostId"],
        "test-spoke"
    );
}

async fn assert_asked_entries_match_cli(
    hub: &RealDaemonFixture,
    admin: &mut BufReader<UnixStream>,
    hub_device: &mut BufReader<TcpStream>,
    key: &DeviceKey,
) {
    let mut ask = hello("ask", 5);
    ask["type"] = json!("ask_question");
    ask["hostId"] = json!("test-spoke");
    ask["sessionId"] = json!("on-spoke");
    ask["text"] = json!("  Which page was open?  ");
    let result = signed(hub_device, key, ask).await;
    assert!(result.get("hostId").is_none(), "ask writes to the local question store");
    let reference = daemon_data(result)["ref"].clone();
    assert!(reference.as_str().unwrap().starts_with('u'));
    let local_agent_question = seed_inbox_question(hub);
    let mut list = hello("asked", 6);
    list["type"] = json!("list_asked_questions");
    let result = daemon_data(signed(hub_device, key, list).await);
    assert_eq!(
        result,
        daemon_data(daemon_request(admin, json!({"type":"list_asked_questions","id":"socket-asked"})).await)
    );
    let cli = hub.server_command();
    // Reuse the same CLI environment but replace the server subcommand.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .envs(
            cli.as_std()
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .current_dir(hub.path("work"))
        .args(["control", "questions", "list", "--json"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let entries: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry["direction"] == "agent" && entry["ref"] == local_agent_question)
    );
    let user_entries: Vec<_> = entries
        .into_iter()
        .filter(|entry| entry["direction"] == "user")
        .collect();
    assert_eq!(result["entries"], json!(user_entries));
    assert_eq!(user_entries[0]["ref"], reference);
    assert_eq!(user_entries[0]["question"], "Which page was open?");
    assert_eq!(
        user_entries[0]["session"],
        json!({"sessionId":"on-spoke","host":"test-spoke"})
    );
}
