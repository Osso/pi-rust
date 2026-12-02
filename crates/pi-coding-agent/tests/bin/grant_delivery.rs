//! Reciprocal native/locked server wire through a private Unix link bridge.

use super::{DaemonClient, stop_daemon, wait_for_daemon_socket};
use futures_util::FutureExt as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};

pub(super) const TEST_NAME: &str = "server_grant_delivery";
const DELTA: &str = "77cc3aa7991052cf2c65bff8a839d1aff8e12991";
const TIMEOUT: Duration = Duration::from_secs(15);
const SESSION: &str = "fixture-worker";
const HUB: &str = "hub-id";
const SPOKE: &str = "spoke-id";
const ISSUE: &str = "grant_remote_execution";
const STORE: &str = "store_remote_grant";
const LIST: &str = "list_remote_grants";

#[derive(Clone, Copy, PartialEq)]
enum Engine {
    Native,
    Frozen,
}

impl Engine {
    fn command(self) -> Command {
        if self == Self::Native {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.arg("--daemon-server");
            return command;
        }
        let lock: Value = serde_json::from_str(include_str!("../../../../docs/porting/delta-lock.json")).unwrap();
        let entry = lock["deltas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["commit"] == DELTA)
            .unwrap();
        let source = Path::new(entry["checkout"].as_str().unwrap());
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/remote-grant-delivery-daemon.mjs");
        let mut command = Command::new("node");
        command
            .arg("--import")
            .arg(source.join("node_modules/tsx/dist/loader.mjs"))
            .arg(fixture)
            .env("TSX_TSCONFIG_PATH", source.join("tsconfig.json"))
            .env("PI_APPROVED_DELTA", "1");
        command
    }
}

struct Machine {
    root: PathBuf,
    host: &'static str,
}

impl Machine {
    fn new(root: &Path, host: &'static str) -> Self {
        let root = root.join(host);
        for name in ["agent", "state", "run", "work", "home"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        Self { root, host }
    }

    fn socket(&self) -> PathBuf {
        self.root.join("run/pi/server.sock")
    }

    fn agent_path(&self, name: &str) -> PathBuf {
        self.root.join("agent").join(name)
    }

    async fn start(&self, engine: Engine, server: Value) -> (Child, DaemonClient) {
        fs::write(self.agent_path("settings.json"), json!({"server":server}).to_string()).unwrap();
        let mut child = engine
            .command()
            .current_dir(self.root.join("work"))
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("home/.config"))
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("PI_CODING_AGENT_DIR", self.root.join("agent"))
            .env("PI_CODING_AGENT_STATE_DIR", self.root.join("state"))
            .env("PI_SERVER_WORKER_TEST_SESSION_ID", SESSION)
            .env("PI_SERVER_HOST_ID", self.host)
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let socket = self.socket();
        wait_for_daemon_socket(&mut child, &socket).await;
        (child, DaemonClient::new(UnixStream::connect(socket).await.unwrap()))
    }

    async fn start_worker(&self, client: &mut DaemonClient) {
        let started = json!({"id":"start","type":"start_session","cwd":self.root.join("work")});
        exchange(client, started, success("start", "start_session")).await;
    }
}

pub(super) async fn run() {
    for engine in [Engine::Native, Engine::Frozen] {
        let root = tempfile::tempdir().unwrap();
        let machine = Machine::new(root.path(), "standalone");
        let (mut daemon, mut local) = machine.start(engine, json!({"allowRemoteExecution":false})).await;
        let proof = AssertUnwindSafe(check_standalone(&machine, &mut local))
            .catch_unwind()
            .await;
        stop_daemon(&mut daemon).await;
        if let Err(failure) = proof {
            resume_unwind(failure);
        }
    }
    mixed_pair(Engine::Native, Engine::Frozen).await;
    mixed_pair(Engine::Frozen, Engine::Native).await;
    println!("server_grant_delivery: standalone and both mixed wire pairs passed");
}

async fn check_standalone(machine: &Machine, local: &mut DaemonClient) {
    for request in [
        json!({"id":"invalid","type":ISSUE}),
        json!({"id":"invalid","type":ISSUE,"hostId":"","sessionId":SESSION}),
        json!({"id":"invalid","type":ISSUE,"hostId":HUB,"sessionId":7}),
    ] {
        exchange(
            local,
            request,
            failure(
                "invalid",
                ISSUE,
                "invalid_request",
                "grant_remote_execution needs hostId and sessionId",
            ),
        )
        .await;
    }
    exchange(
        local,
        grant("same-host", machine.host),
        failure(
            "same-host",
            ISSUE,
            "invalid_request",
            "The grantee must be on another machine",
        ),
    )
    .await;
    exchange(
        local,
        grant("no-hub", HUB),
        failure(
            "no-hub",
            ISSUE,
            "not_hub",
            "Remote grants require server.hub to be configured",
        ),
    )
    .await;
    assert!(!machine.agent_path("remote-grants-issued").exists());
}

async fn mixed_pair(hub_engine: Engine, spoke_engine: Engine) {
    let root = tempfile::tempdir().unwrap();
    let hub = Machine::new(root.path(), HUB);
    let spoke = Machine::new(root.path(), SPOKE);
    let bridge = root.path().join("bridge");
    fs::create_dir_all(bridge.join("pi")).unwrap();
    let listener = UnixListener::bind(bridge.join("pi/server.sock")).unwrap();
    let connector = env!("CARGO_BIN_EXE_pi");
    let (mut hub_daemon, mut hub_local) = hub
        .start(hub_engine, json!({"hub":HUB,"allowRemoteExecution":false}))
        .await;
    let (mut spoke_daemon, mut spoke_local) = spoke.start(spoke_engine, json!({
        "hub":HUB,"hubCommand":["env",format!("XDG_RUNTIME_DIR={}",bridge.display()),connector,"server","--link"],
        "allowRemoteExecution":false
    })).await;
    let proof = AssertUnwindSafe(async {
        let (mut on_hub, mut on_spoke) = connect_link(&listener, &hub).await;
        hub.start_worker(&mut hub_local).await;
        spoke.start_worker(&mut spoke_local).await;
        confirm_origins(&mut on_hub, &mut on_spoke).await;
        let hub_delivery = Delivery {
            issuer: &hub,
            recipient: &spoke,
            path: LinkPath::HubToSpoke,
        };
        let spoke_delivery = Delivery {
            issuer: &spoke,
            recipient: &hub,
            path: LinkPath::SpokeToHub,
        };
        let hub_token = hub_delivery.issue(&mut hub_local, &mut on_hub, &mut on_spoke).await;
        let spoke_token = spoke_delivery.issue(&mut spoke_local, &mut on_spoke, &mut on_hub).await;
        // The hub's grant is valid at the hub, never at the spoke.
        confirm_wrong_issuer_refusal(&mut on_spoke, &hub_token).await;
        stop_worker(&mut hub_local).await;
        stop_worker(&mut spoke_local).await;
        hub_delivery
            .reject_stopped(&mut hub_local, &mut on_hub, &mut on_spoke, &hub_token)
            .await;
        spoke_delivery
            .reject_stopped(&mut spoke_local, &mut on_spoke, &mut on_hub, &spoke_token)
            .await;
        spoke_delivery
            .reject_closed_link(&mut spoke_local, on_spoke, &spoke_token)
            .await;
        hub_delivery
            .reject_closed_link(&mut hub_local, on_hub, &hub_token)
            .await;
    })
    .catch_unwind()
    .await;
    stop_daemon(&mut spoke_daemon).await;
    stop_daemon(&mut hub_daemon).await;
    if let Err(failure) = proof {
        resume_unwind(failure);
    }
}

async fn connect_link(listener: &UnixListener, hub: &Machine) -> (DaemonClient, DaemonClient) {
    let (stream, _) = tokio::time::timeout(TIMEOUT, listener.accept()).await.unwrap().unwrap();
    let mut on_spoke = DaemonClient::new(stream);
    let mut on_hub = DaemonClient::new(UnixStream::connect(hub.socket()).await.unwrap());
    relay(&mut on_spoke, &mut on_hub, |frame| frame["type"] == "link_hello").await;
    relay(&mut on_hub, &mut on_spoke, |frame| frame["type"] == "link_hello_ack").await;
    (on_hub, on_spoke)
}

async fn confirm_origins(on_hub: &mut DaemonClient, on_spoke: &mut DaemonClient) {
    exchange(
        on_hub,
        link_frame(
            "link_request",
            json!({"id":"spoof","type":STORE,"hostId":HUB,"sessionId":SESSION,
            "grantorHostId":"different-host","token":"inert-placeholder"}),
        ),
        link_frame(
            "link_reply",
            failure(
                "spoof",
                STORE,
                "not_allowed",
                "A spoke link cannot send store_remote_grant",
            ),
        ),
    )
    .await;
    exchange(
        on_hub,
        link_frame("link_request", grant("spoke-admin", HUB)),
        link_frame(
            "link_reply",
            failure(
                "spoke-admin",
                ISSUE,
                "not_allowed",
                "A spoke link cannot send grant_remote_execution",
            ),
        ),
    )
    .await;
    exchange(
        on_hub,
        link_frame(
            "link_request",
            json!({"id":"invalid-store","type":STORE,"hostId":HUB,"sessionId":SESSION,
            "grantorHostId":SPOKE,"token":""}),
        ),
        link_frame(
            "link_reply",
            failure(
                "invalid-store",
                STORE,
                "invalid_request",
                "store_remote_grant needs sessionId, grantorHostId and token",
            ),
        ),
    )
    .await;
    let mut response = failure(
        "hub-admin",
        ISSUE,
        "not_allowed",
        "grant_remote_execution requires a local connection to the grantor",
    );
    response["client"] = json!("fixture-client");
    exchange(
        on_spoke,
        json!({"id":"hub-admin","type":ISSUE,"hostId":HUB,"client":"fixture-client"}),
        response,
    )
    .await;
}

#[derive(Clone, Copy)]
enum LinkPath {
    HubToSpoke,
    SpokeToHub,
}

struct Delivery<'a> {
    issuer: &'a Machine,
    recipient: &'a Machine,
    path: LinkPath,
}

impl Delivery<'_> {
    fn wire_request(&self, attempt: u8, token: &str) -> Value {
        match self.path {
            LinkPath::HubToSpoke => json!({"type":STORE,"sessionId":SESSION,"grantorHostId":HUB,"token":token,
                "id":format!("hub-{}",attempt + 2),"client":"c1"}),
            LinkPath::SpokeToHub => link_frame(
                "link_request",
                json!({"type":STORE,"hostId":HUB,"sessionId":SESSION,
                "grantorHostId":SPOKE,"token":token,"id":format!("link-{attempt}")}),
            ),
        }
    }

    async fn begin(&self, local: &mut DaemonClient, outgoing: &mut DaemonClient, attempt: u8) -> (Wire, String) {
        send(local, grant("issue", self.recipient.host)).await;
        let request = receive(outgoing, |frame| {
            frame["type"] == STORE || frame["frame"]["type"] == STORE
        })
        .await;
        let body = request.frame.get("frame").unwrap_or(&request.frame);
        let token = body["token"].as_str().expect("delivery carries a token").to_owned();
        let is_base64url = token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
        assert!(
            token.len() == 43 && is_base64url,
            "delivery carries an unpadded 32-byte token"
        );
        request.assert_exact(self.wire_request(attempt, &token));
        assert!(
            self.issued_path(&token).is_file(),
            "the issuer records the grant before sending it"
        );
        (request, token)
    }

    async fn receive_delivery_reply(
        &self,
        request: Wire,
        target: &mut DaemonClient,
        attempt: u8,
        accepted: bool,
    ) -> Wire {
        request.send_to(target).await;
        let id = match self.path {
            LinkPath::HubToSpoke => format!("hub-{}", attempt + 2),
            LinkPath::SpokeToHub => format!("link-{attempt}"),
        };
        let mut expected = if accepted {
            success(&id, STORE)
        } else {
            failure(&id, STORE, "not_managed", "Session is not owned by this server")
        };
        match self.path {
            LinkPath::HubToSpoke => expected["client"] = json!("c1"),
            LinkPath::SpokeToHub => expected = link_frame("link_reply", expected),
        }
        let reply = receive(target, |frame| frame["id"] == id || frame["frame"]["id"] == id).await;
        reply.assert_exact(expected);
        reply
    }

    async fn issue(&self, local: &mut DaemonClient, outgoing: &mut DaemonClient, target: &mut DaemonClient) -> String {
        let (request, token) = self.begin(local, outgoing, 1).await;
        let issued: Value = serde_json::from_slice(&fs::read(self.issued_path(&token)).unwrap()).unwrap();
        let timestamp = issued["createdAt"].as_str().expect("creation timestamp");
        let metadata = json!({"hostId":self.recipient.host,"sessionId":SESSION,"createdAt":timestamp});
        assert!(issued == metadata, "issued record contains metadata only");
        send(local, json!({"id":"before-ack","type":LIST})).await;
        receive(local, |frame| frame["type"] == "response")
            .await
            .assert_exact(json!({"type":"response",
            "id":"before-ack","command":LIST,"success":true,"data":{"grants":[metadata]}}));
        assert!(!self.held_path().exists());
        let reply = self.receive_delivery_reply(request, target, 1, true).await;
        self.assert_held(&token);
        reply.send_to(outgoing).await;
        expect_issuance_reply(local, success("issue", ISSUE)).await;
        token
    }

    async fn reject_stopped(
        &self,
        local: &mut DaemonClient,
        outgoing: &mut DaemonClient,
        target: &mut DaemonClient,
        prior: &str,
    ) {
        let (request, token) = self.begin(local, outgoing, 2).await;
        self.receive_delivery_reply(request, target, 2, false)
            .await
            .send_to(outgoing)
            .await;
        let message = format!(
            "Session {SESSION} on {} is not a running server worker. Start it first.",
            self.recipient.host
        );
        expect_issuance_reply(local, failure("issue", ISSUE, "not_managed", &message)).await;
        self.assert_rolled_back(&token, prior);
    }

    async fn reject_closed_link(&self, local: &mut DaemonClient, mut outgoing: DaemonClient, prior: &str) {
        let (_, token) = self.begin(local, &mut outgoing, 3).await;
        drop(outgoing);
        let message = match self.path {
            LinkPath::HubToSpoke => "Machine spoke-id disconnected",
            LinkPath::SpokeToHub => "The link to the hub closed",
        };
        expect_issuance_reply(local, failure("issue", ISSUE, "machine_offline", message)).await;
        self.assert_rolled_back(&token, prior);
    }

    fn assert_rolled_back(&self, token: &str, prior: &str) {
        assert!(
            !self.issued_path(token).exists(),
            "failed delivery rolls back the new grant"
        );
        assert!(
            self.issued_path(prior).is_file(),
            "rollback preserves the earlier issuance"
        );
        self.assert_held(prior);
    }

    fn issued_path(&self, token: &str) -> PathBuf {
        self.issuer
            .agent_path(&format!("remote-grants-issued/{:x}.json", Sha256::digest(token)))
    }

    fn held_path(&self) -> PathBuf {
        self.recipient.agent_path(&format!("remote-grants/{SESSION}.json"))
    }

    fn assert_held(&self, token: &str) {
        let expected = serde_json::to_string_pretty(&json!({(self.issuer.host):token})).unwrap();
        let bytes = fs::read_to_string(self.held_path()).unwrap();
        assert!(
            bytes == format!("{expected}\n"),
            "the grantee stores the delivered token in its private held map"
        );
    }
}

async fn expect_issuance_reply(client: &mut DaemonClient, expected: Value) {
    receive(client, |frame| frame["type"] == "response")
        .await
        .assert_exact(expected);
}

async fn stop_worker(client: &mut DaemonClient) {
    send(
        client,
        json!({"id":"observe","type":"attach_session","sessionId":SESSION,"mode":"observe"}),
    )
    .await;
    let attached = receive(client, |frame| frame["id"] == "observe").await;
    let runtime_id = attached.frame["data"]["runtimeInstanceId"]
        .as_str()
        .expect("observer can read the fixture's runtime ID");
    // The fake worker has no indexed transcript. The stop removes it before checking the directory.
    exchange(
        client,
        json!({"id":"stop","type":"stop_session","sessionId":SESSION,"runtimeInstanceId":runtime_id}),
        failure(
            "stop",
            "stop_session",
            "not_found",
            "Stopped session is not in the session directory",
        ),
    )
    .await;
}

async fn confirm_wrong_issuer_refusal(link: &mut DaemonClient, token: &str) {
    for field in [json!({"toolSession":true}), json!({"parent":null})] {
        let mut request = json!({"id":"still-refused","type":"start_session","client":"fixture-client","grant":token});
        request
            .as_object_mut()
            .unwrap()
            .extend(field.as_object().unwrap().clone());
        let message = format!("{SPOKE} refuses remote tools and sub-agents (server.allowRemoteExecution is false)");
        let mut expected = failure("still-refused", "start_session", "remote_execution_refused", &message);
        expected["client"] = json!("fixture-client");
        exchange(link, request, expected).await;
    }
}

fn grant(id: &str, host: &str) -> Value {
    json!({"id":id,"type":ISSUE,"hostId":host,"sessionId":SESSION})
}

fn success(id: &str, command: &str) -> Value {
    json!({"type":"response","id":id,"command":command,"success":true,"data":{}})
}

fn failure(id: &str, command: &str, code: &str, message: &str) -> Value {
    json!({"type":"response","id":id,"command":command,"success":false,"error":{"code":code,"message":message}})
}

fn link_frame(kind: &str, frame: Value) -> Value {
    json!({"type":kind,"frame":frame})
}

async fn send(client: &mut DaemonClient, frame: Value) {
    client
        .reader
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
}

async fn exchange(client: &mut DaemonClient, request: Value, expected: Value) {
    let id = request.get("id").unwrap_or(&request["frame"]["id"]).clone();
    send(client, request).await;
    receive(client, |frame| frame["id"] == id || frame["frame"]["id"] == id)
        .await
        .assert_exact(expected);
}

async fn relay(from: &mut DaemonClient, to: &mut DaemonClient, matches: impl Fn(&Value) -> bool) {
    receive(from, matches).await.send_to(to).await;
}

struct Wire {
    frame: Value,
    line: String,
}

impl Wire {
    fn assert_exact(&self, expected: Value) {
        let body = self.frame.get("frame").unwrap_or(&self.frame);
        let expected_body = expected.get("frame").unwrap_or(&expected);
        // Never print the captured token or whole frame, including on failure.
        assert!(
            self.line == format!("{expected}\n"),
            "wire mismatch for {}: expected error code {}, got {}",
            expected_body["command"],
            expected_body["error"]["code"],
            body["error"]["code"]
        );
    }

    async fn send_to(&self, client: &mut DaemonClient) {
        client.reader.get_mut().write_all(self.line.as_bytes()).await.unwrap();
    }
}

async fn receive(client: &mut DaemonClient, matches: impl Fn(&Value) -> bool) -> Wire {
    tokio::time::timeout(TIMEOUT, async {
        let mut line = String::new();
        loop {
            assert_ne!(
                client.reader.read_line(&mut line).await.unwrap(),
                0,
                "grant wire closed"
            );
            let frame = serde_json::from_str(&line).expect("grant frame is JSON");
            if matches(&frame) {
                return Wire { frame, line };
            }
            line.clear();
        }
    })
    .await
    .expect("grant frame timed out")
}
