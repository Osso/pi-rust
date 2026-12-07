use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, RsaKeyPair, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use pi_coding_agent::core::session_control_db::{
    PostUserQuestionInput, post_user_question, record_user_question_answer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::process::Child;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::device_listener::{
    DeviceKey, TEST_FINGERPRINT, approve, assert_failure, connect_device, hello, reserve_address, seed_inbox_question,
    settings, signed, write_settings,
};
use super::{RealDaemonFixture, connect_to_starting_daemon, daemon_data, daemon_request};

const PROJECT_ID: &str = "test-project";
const CLIENT_EMAIL: &str = "pi-push@test-project.iam.gserviceaccount.com";
const ACCESS_TOKEN: &str = "test-access-token";
const PHONE_TOKEN: &str = "phone-registration-token";
const SEND_PATH: &str = "/v1/projects/test-project/messages:send";
const COALESCE_WINDOW: Duration = Duration::from_secs(10);

struct MockReply {
    status: u16,
    headers: Vec<(&'static str, &'static str)>,
    body: Value,
}

struct RecordedRequest {
    path: String,
    headers: Vec<(String, String)>,
    body: String,
    at: Instant,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// Local stand-in for Google's OAuth token endpoint and FCM `messages:send`.
struct MockGoogle {
    address: SocketAddr,
    requests: mpsc::UnboundedReceiver<RecordedRequest>,
    token_requests: Vec<RecordedRequest>,
    key: RsaKeyPair,
}

impl MockGoogle {
    async fn start(fcm_replies: Vec<MockReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, requests) = mpsc::unbounded_channel();
        let replies = Arc::new(Mutex::new(VecDeque::from(fcm_replies)));
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                tokio::spawn(serve_mock_connection(socket, sender.clone(), Arc::clone(&replies)));
            }
        });
        Self {
            address,
            requests,
            token_requests: Vec::new(),
            key: RsaKeyPair::generate(KeySize::Rsa2048).unwrap(),
        }
    }

    fn token_uri(&self) -> String {
        format!("http://{}/token", self.address)
    }

    /// Returns the next FCM send within `within`, recording token requests on the way.
    async fn next_send(&mut self, within: Duration) -> Option<RecordedRequest> {
        let deadline = Instant::now() + within;
        loop {
            let request = tokio::time::timeout_at(deadline, self.requests.recv()).await.ok()??;
            if request.path == "/token" {
                self.token_requests.push(request);
                continue;
            }
            assert_eq!(request.path, SEND_PATH);
            return Some(request);
        }
    }

    fn assert_one_valid_token_request(&self) {
        assert_eq!(self.token_requests.len(), 1, "the access token is reused");
        let request = &self.token_requests[0];
        assert_eq!(
            request.header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        let (grant, assertion) = request.body.split_once('&').unwrap();
        assert_eq!(
            grant,
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"
        );
        let assertion = assertion.strip_prefix("assertion=").unwrap();
        let (signing_input, signature) = assertion.rsplit_once('.').unwrap();
        let public_key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, self.key.public_key().as_ref());
        public_key
            .verify(signing_input.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap())
            .expect("assertion is signed with the service-account key");
        let (header, claims) = signing_input.split_once('.').unwrap();
        let decode = |part: &str| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
        assert_eq!(decode(header), json!({"alg":"RS256","typ":"JWT"}));
        let claims = decode(claims);
        assert_eq!(claims["iss"], CLIENT_EMAIL);
        assert_eq!(claims["scope"], "https://www.googleapis.com/auth/firebase.messaging");
        assert_eq!(claims["aud"], self.token_uri());
        assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), 3600);
    }
}

async fn serve_mock_connection(
    socket: TcpStream,
    requests: mpsc::UnboundedSender<RecordedRequest>,
    replies: Arc<Mutex<VecDeque<MockReply>>>,
) {
    let mut socket = BufReader::new(socket);
    while let Some(request) = read_mock_request(&mut socket).await {
        let reply = match request.path.as_str() {
            "/token" => MockReply {
                status: 200,
                headers: Vec::new(),
                body: json!({"access_token":ACCESS_TOKEN,"expires_in":3599,"token_type":"Bearer"}),
            },
            SEND_PATH => replies.lock().unwrap().pop_front().unwrap_or(MockReply {
                status: 200,
                headers: Vec::new(),
                body: json!({"name":"projects/test-project/messages/1"}),
            }),
            _ => MockReply {
                status: 404,
                headers: Vec::new(),
                body: json!({}),
            },
        };
        let _ = requests.send(request);
        let body = reply.body.to_string();
        let extra: String = reply
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let response = format!(
            "HTTP/1.1 {} Mock\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}\r\n{body}",
            reply.status,
            body.len()
        );
        socket.get_mut().write_all(response.as_bytes()).await.unwrap();
    }
}

async fn read_mock_request(socket: &mut BufReader<TcpStream>) -> Option<RecordedRequest> {
    let mut line = String::new();
    if socket.read_line(&mut line).await.ok()? == 0 {
        return None;
    }
    let at = Instant::now();
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        socket.read_line(&mut header).await.ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.parse().unwrap());
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await.ok()?;
    Some(RecordedRequest {
        path,
        headers,
        body: String::from_utf8(body).unwrap(),
        at,
    })
}

fn write_service_account(fixture: &RealDaemonFixture, key: &RsaKeyPair, token_uri: &str) -> PathBuf {
    let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(key).unwrap();
    let encoded = STANDARD.encode(der.as_ref());
    let lines: Vec<_> = encoded
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        lines.join("\n")
    );
    let account = json!({
        "type":"service_account","project_id":PROJECT_ID,"private_key_id":"test-key-id","private_key":pem,
        "client_email":CLIENT_EMAIL,"client_id":"1","token_uri":token_uri,
    });
    let path = fixture.path("agent/push-service-account.json");
    std::fs::write(&path, account.to_string()).unwrap();
    path
}

fn push_settings(address: SocketAddr, service_account: Value) -> Value {
    let mut server = settings(address, "127.0.0.0/8");
    server["push"] = service_account;
    server
}

fn register(id: &str, nonce: u32, token: Value) -> Value {
    let mut request = hello(id, nonce);
    request["type"] = json!("register_push_token");
    request["token"] = token;
    request
}

/// A daemon with a device listener, push configured against [`MockGoogle`], and one paired phone.
struct PushHost {
    fixture: RealDaemonFixture,
    google: MockGoogle,
    server: Child,
    admin: BufReader<UnixStream>,
    address: SocketAddr,
}

impl PushHost {
    async fn start(fcm_replies: Vec<MockReply>) -> Self {
        let fixture = RealDaemonFixture::new();
        let google = MockGoogle::start(fcm_replies).await;
        let address = reserve_address();
        let key_file = write_service_account(&fixture, &google.key, &google.token_uri());
        write_settings(&fixture, push_settings(address, json!({"serviceAccountFile":key_file})));
        let mut server = fixture
            .server_command()
            .env("PI_FCM_ENDPOINT", format!("http://{}", google.address))
            .spawn()
            .unwrap();
        let socket = fixture.path("runtime/pi/server.sock");
        let admin = BufReader::new(connect_to_starting_daemon(&mut server, &socket).await);
        Self {
            fixture,
            google,
            server,
            admin,
            address,
        }
    }

    async fn pair_phone(&mut self) {
        let key = DeviceKey::fixture();
        let mut phone = connect_device(self.address).await;
        let pending = signed(&mut phone, &key, hello("pair", 1)).await;
        assert_eq!(pending["error"]["code"], "device_not_approved");
        approve(&mut self.admin, TEST_FINGERPRINT).await;
        let registered = signed(&mut phone, &key, register("register", 2, json!(PHONE_TOKEN))).await;
        assert_eq!(daemon_data(registered), json!({}));
    }

    fn devices_file(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.fixture.path("agent/devices.json")).unwrap()).unwrap()
    }

    async fn list_devices(&mut self) -> Value {
        daemon_data(daemon_request(&mut self.admin, json!({"type":"list_devices","id":"list"})).await)
    }

    async fn stop(mut self) {
        self.fixture.stop(&mut self.server).await;
    }
}

fn question_message(kind: &str) -> Value {
    json!({"message":{"fid":PHONE_TOKEN,"data":{"kind":kind},"android":{"priority":"high","collapse_key":kind,"ttl":"3600s"}}})
}

#[tokio::test]
async fn device_push_stores_lists_and_revokes_registered_tokens() {
    let mut host = PushHost::start(Vec::new()).await;
    let key = DeviceKey::fixture();
    let mut phone = connect_device(host.address).await;
    let pending = signed(&mut phone, &key, hello("pair", 1)).await;
    assert_eq!(pending["error"]["code"], "device_not_approved");
    approve(&mut host.admin, TEST_FINGERPRINT).await;
    let mut missing = register("missing", 5, Value::Null);
    missing.as_object_mut().unwrap().remove("token");
    for request in [
        register("empty", 3, json!("")),
        register("number", 4, json!(5)),
        missing,
    ] {
        let id = request["id"].clone();
        let result = signed(&mut phone, &key, request).await;
        assert_failure(&result, &id, "register_push_token", "invalid_request");
        assert_eq!(result["error"]["message"], "token is required");
    }
    assert_eq!(host.list_devices().await["devices"][0]["push"], false);

    let mut elsewhere = register("register", 6, json!(PHONE_TOKEN));
    elsewhere["hostId"] = json!("another-host");
    let result = signed(&mut phone, &key, elsewhere).await;
    assert!(
        result.get("hostId").is_none(),
        "registration is never forwarded: {result}"
    );
    assert_eq!(daemon_data(result), json!({}));
    assert_eq!(host.devices_file()[0]["pushToken"], PHONE_TOKEN);
    let listed = host.list_devices().await;
    let device = &listed["devices"][0];
    assert_eq!(device["fingerprint"], TEST_FINGERPRINT);
    assert_eq!(device["push"], true);
    assert!(!listed.to_string().contains(PHONE_TOKEN), "{listed}");

    let revoke = json!({"type":"revoke_device","id":"revoke","fingerprint":TEST_FINGERPRINT});
    assert_eq!(daemon_data(daemon_request(&mut host.admin, revoke).await), json!({}));
    assert_eq!(host.devices_file(), json!([]));
    assert_eq!(host.list_devices().await, json!({"devices":[]}));
    host.stop().await;
}

#[tokio::test]
async fn device_push_sends_one_content_free_question_push_and_coalesces_bursts() {
    let mut host = PushHost::start(Vec::new()).await;
    host.pair_phone().await;
    seed_inbox_question(&host.fixture);
    let first = host
        .google
        .next_send(Duration::from_secs(10))
        .await
        .expect("question push");
    assert_eq!(first.header("authorization"), Some("Bearer test-access-token"));
    assert_eq!(first.json(), question_message("question"));
    host.google.assert_one_valid_token_request();

    seed_inbox_question(&host.fixture);
    seed_inbox_question(&host.fixture);
    let inside_window = first.at + COALESCE_WINDOW - Duration::from_millis(500) - Instant::now();
    assert!(
        host.google.next_send(inside_window).await.is_none(),
        "burst waits for the window"
    );
    let second = host
        .google
        .next_send(Duration::from_secs(5))
        .await
        .expect("coalesced push");
    assert_eq!(second.json(), question_message("question"));
    assert!(
        host.google.next_send(Duration::from_secs(3)).await.is_none(),
        "one push per burst"
    );
    host.google.assert_one_valid_token_request();
    host.stop().await;
}

#[tokio::test]
async fn device_push_sends_ask_answer_when_a_user_question_is_answered() {
    let mut host = PushHost::start(Vec::new()).await;
    host.pair_phone().await;
    let db = host.fixture.db();
    let input = PostUserQuestionInput {
        target_host: None,
        target_session_id: "target-session".into(),
        question: "Which branch is deployed?".into(),
        parent_id: None,
    };
    let id = post_user_question(db.clone(), &input).unwrap();
    assert!(
        host.google.next_send(Duration::from_secs(2)).await.is_none(),
        "asking is not pushed"
    );
    assert!(record_user_question_answer(db, id, &"main".into()).unwrap());
    let push = host
        .google
        .next_send(Duration::from_secs(10))
        .await
        .expect("ask_answer push");
    assert_eq!(push.json(), question_message("ask_answer"));
    assert!(host.google.next_send(Duration::from_secs(2)).await.is_none());
    host.stop().await;
}

#[tokio::test]
async fn device_push_clears_installation_ids_fcm_reports_unregistered() {
    let unregistered = json!({"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND","details":[
        {"@type":"type.googleapis.com/google.firebase.fcm.v1.FcmError","errorCode":"UNREGISTERED"}
    ]}});
    assert_dead_installation_id_cleared(unregistered).await;
}

#[tokio::test]
async fn device_push_clears_installation_ids_fcm_reports_not_found() {
    let not_found = json!({"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND"}});
    assert_dead_installation_id_cleared(not_found).await;
}

async fn assert_dead_installation_id_cleared(body: Value) {
    let dead = MockReply {
        status: 404,
        headers: Vec::new(),
        body,
    };
    let mut host = PushHost::start(vec![dead]).await;
    host.pair_phone().await;
    seed_inbox_question(&host.fixture);
    host.google
        .next_send(Duration::from_secs(10))
        .await
        .expect("question push");
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.devices_file()[0].get("pushToken").is_some() {
        assert!(Instant::now() < deadline, "token was not cleared");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(host.list_devices().await["devices"][0]["push"], false);
    assert!(
        host.google.next_send(Duration::from_secs(2)).await.is_none(),
        "not retried"
    );
    let log = std::fs::read_to_string(host.fixture.path("daemon.log")).unwrap();
    let failure = log
        .lines()
        .find(|line| line.contains(TEST_FINGERPRINT))
        .expect("failure is logged");
    assert!(failure.contains("404"), "{failure}");
    assert!(!log.contains(PHONE_TOKEN));
    host.stop().await;
}

#[tokio::test]
async fn device_push_retries_unavailable_fcm_after_retry_after() {
    let unavailable = MockReply {
        status: 503,
        headers: vec![("retry-after", "1")],
        body: json!({"error":{"code":503,"message":"The service is currently unavailable.","status":"UNAVAILABLE"}}),
    };
    let mut host = PushHost::start(vec![unavailable]).await;
    host.pair_phone().await;
    seed_inbox_question(&host.fixture);
    let first = host
        .google
        .next_send(Duration::from_secs(10))
        .await
        .expect("first attempt");
    let retry = host.google.next_send(Duration::from_secs(10)).await.expect("retry");
    assert!(retry.at - first.at >= Duration::from_secs(1), "Retry-After is honoured");
    assert_eq!(retry.json(), question_message("question"));
    assert!(host.google.next_send(Duration::from_secs(2)).await.is_none());
    assert_eq!(host.devices_file()[0]["pushToken"], PHONE_TOKEN);
    host.stop().await;
}

#[tokio::test]
async fn device_push_rejects_malformed_settings_before_listening() {
    let fixture = RealDaemonFixture::new();
    let address = reserve_address();
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let valid = write_service_account(&fixture, &key, "http://127.0.0.1:9/token");
    let missing_key = fixture.path("agent/missing-key.json");
    std::fs::write(
        &missing_key,
        json!({"project_id":PROJECT_ID,"client_email":CLIENT_EMAIL,"token_uri":"http://127.0.0.1:9/token"}).to_string(),
    )
    .unwrap();
    let bad_key = fixture.path("agent/bad-key.json");
    std::fs::write(&bad_key, json!({"project_id":PROJECT_ID,"client_email":CLIENT_EMAIL,"private_key":"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n","token_uri":"http://127.0.0.1:9/token"}).to_string()).unwrap();
    for malformed in [
        Value::Null,
        json!({"serviceAccountFile":"agent/push-service-account.json"}),
        json!({"serviceAccountFile":fixture.path("agent/absent.json")}),
        json!({"serviceAccountFile":missing_key}),
        json!({"serviceAccountFile":bad_key}),
        json!({"serviceAccountFile":valid,"extra":true}),
    ] {
        write_settings(&fixture, push_settings(address, malformed.clone()));
        let child = fixture.spawn_server();
        let result = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(!result.status.success(), "{malformed}");
        assert!(!fixture.path("runtime/pi/server.sock").exists());
        assert!(TcpStream::connect(address).await.is_err());
    }
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert_eq!(log.matches("server.push").count(), 6, "{log}");
}
