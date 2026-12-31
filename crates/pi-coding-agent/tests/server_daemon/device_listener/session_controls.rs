//! Paired-device controls through a real listener, hub, and target daemon.

use super::*;
use crate::rpc_control::MockProvider;
use crate::session_controls::{resume, runtime_command, wait_for_aborted_turn};

struct PairedDevice {
    client: DeviceClient,
    key: DeviceKey,
    host: Option<&'static str>,
    nonce: u32,
}

impl PairedDevice {
    async fn pair(admin: &mut BufReader<UnixStream>, address: SocketAddr, host: Option<&'static str>) -> Self {
        let client = device_client(address);
        let key = DeviceKey::fixture();
        let pending = signed(&client, &key, hello("pair", 0)).await;
        assert_failure(&pending, &json!("pair"), "hello", "device_not_approved");
        approve(admin, TEST_FINGERPRINT).await;
        Self {
            client,
            key,
            host,
            nonce: 0,
        }
    }

    async fn request(&mut self, mut req: Value) -> Value {
        self.nonce += 1;
        req["ts"] = json!(now_ms());
        req["nonce"] = json!(format!("control-nonce-{:08}", self.nonce));
        req["device"] = json!("Fixture phone");
        if let Some(host) = self.host {
            req["hostId"] = json!(host);
        }
        signed(&self.client, &self.key, req).await
    }

    async fn data(&mut self, req: Value) -> Value {
        let reply = self.request(req).await;
        if let Some(host) = self.host {
            assert_eq!(reply["hostId"], host, "{reply}");
        }
        daemon_data(reply)
    }

    async fn refuse(&mut self, req: Value, code: &str) {
        let reply = self.request(req.clone()).await;
        assert_failure(&reply, &req["id"], req["type"].as_str().unwrap(), code);
    }
}

#[tokio::test]
async fn device_routes_session_controls_to_the_spoke() {
    let hub = RealDaemonFixture::new();
    let spoke = RealDaemonFixture::new();
    hub.seed_ended_session("same-id");
    spoke.seed_ended_session("same-id");
    let provider = MockProvider::start(&spoke).await;
    let hub_addr = reserve_address();
    let mut hub_settings = settings(hub_addr);
    hub_settings["hub"] = json!("test-hub");
    hub.set_server_settings(hub_settings);
    let (mut hub_server, mut admin) = start_host(&hub, "test-hub").await;
    spoke.set_server_settings(json!({"hub":"test-hub","hubCommand":[
        "env",format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display()),env!("CARGO_BIN_EXE_pi"),"server","--link"
    ]}));
    let (mut spoke_server, mut socket) = start_host(&spoke, "test-spoke").await;
    let mut device = PairedDevice::pair(&mut admin, hub_addr, Some("test-spoke")).await;
    poll_signed(
        &device.client,
        &device.key,
        command("ready", 1, "list_machines"),
        |reply| {
            reply["data"]["machines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["hostId"] == "test-spoke" && row["status"] == "online")
        },
    )
    .await;
    let id = json!("same-id");
    let loaded = device.data(resume(&id)).await["session"].clone();
    assert_eq!(loaded["cwd"], json!(spoke.path("work")));
    assert_eq!(
        device.data(resume(&id)).await["session"]["runtimeInstanceId"],
        loaded["runtimeInstanceId"]
    );
    let mut extra = resume(&id);
    extra["callerPeer"] = json!("user");
    device.refuse(extra, "invalid_request").await;
    assert_routed_interrupt(&mut device, &mut socket, &provider, &loaded).await;
    assert_device_admin_round_trip(&mut device, &loaded).await;
    let local = crate::session_controls::listed_session(&mut admin, &id).await;
    assert_eq!(local["cwd"], json!(hub.path("work")));
    assert!(local.get("endedBy").is_none(), "{local}");
    assert!(local["name"].is_null(), "{local}");
    spoke.stop(&mut spoke_server).await;
    hub.stop(&mut hub_server).await;
}

async fn assert_routed_interrupt(
    device: &mut PairedDevice,
    socket: &mut BufReader<UnixStream>,
    provider: &MockProvider,
    session: &Value,
) {
    let id = &session["sessionId"];
    let prompt = json!({"id":"prompt","type":"send_session_message","sessionId":id,"message":"Check the evidence"});
    daemon_data(daemon_request(socket, prompt).await);
    let (_pending, _) = provider.request().await;
    let interrupt = runtime_command("interrupt_session", session);
    let mut stale = interrupt.clone();
    stale["runtimeInstanceId"] = json!("old-runtime");
    device.refuse(stale, "stale_runtime").await;
    assert_eq!(device.data(interrupt.clone()).await, json!({}));
    let row = wait_for_aborted_turn(socket, id).await;
    assert_eq!(row["runtimeInstanceId"], session["runtimeInstanceId"]);
    assert_eq!(device.data(interrupt).await, json!({}));
}

async fn assert_device_admin_round_trip(device: &mut PairedDevice, loaded: &Value) {
    let id = &loaded["sessionId"];
    let rename = json!({"id":"rename","type":"rename_session","sessionId":id,"name":"Phone name"});
    assert_eq!(device.data(rename).await, json!({"sessionId":id,"name":"Phone name"}));
    let stopped = device.data(runtime_command("stop_session", loaded)).await;
    assert_eq!(stopped["session"]["endedBy"], "stop", "{stopped}");
    let archive = json!({"id":"archive","type":"archive_session","sessionId":id});
    assert_eq!(device.data(archive).await, json!({"sessionId":id}));
    let archived = device
        .data(json!({"id":"archived","type":"list_archived_sessions"}))
        .await;
    let name = &archived["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == *id)
        .unwrap()["name"];
    assert_eq!(name, "Phone name");
    device.refuse(resume(id), "not_found").await;
    let restored = device
        .data(json!({"id":"restore","type":"unarchive_session","sessionId":id}))
        .await;
    assert_eq!(restored["session"]["sessionId"], *id, "{restored}");
    assert_eq!(restored["session"]["status"], "ended", "{restored}");
    let active = device.data(json!({"id":"list","type":"list_sessions"})).await;
    let row = active["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == *id)
        .unwrap();
    assert_eq!(row["endedBy"], "stop", "{row}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn device_controls_a_managed_project_session() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    let mut configured = settings(address);
    configured["fileManagerPilot"] = json!(true);
    fixture.set_server_settings(configured);
    let (mut server, mut admin) = crate::file_manager_pilot::launch(&fixture, &mut fixture.server_command()).await;
    let mut device = PairedDevice::pair(&mut admin, address, None).await;
    let start = json!({"id":"start","type":"start_session","cwd":"/home/osso/file-manager"});
    let loaded = daemon_data(daemon_request(&mut admin, start).await)["session"].clone();
    assert_eq!(loaded["projectId"], "file-manager");
    assert_eq!(
        device.data(runtime_command("interrupt_session", &loaded)).await,
        json!({})
    );
    assert_device_admin_round_trip(&mut device, &loaded).await;
    let resumed = device.data(resume(&loaded["sessionId"])).await["session"].clone();
    assert_eq!(resumed["projectId"], "file-manager");
    assert_eq!(resumed["sessionPath"], loaded["sessionPath"]);
    assert_ne!(resumed["runtimeInstanceId"], loaded["runtimeInstanceId"]);
    fixture.stop(&mut server).await;
}
