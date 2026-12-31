use super::*;
use pi_coding_agent::cli::server_hub::ServerHub;
use pi_coding_agent::cli::server_hub_requests::LinkRequestHandler;
use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
use pi_coding_agent_base::server_wire::server_host_id;

fn success(command: &str, data: Value) -> Value {
    json!({"type":"response","id":"test","command":command,"success":true,"data":data})
}

pub(super) fn failure(command: &str, code: &str, message: &str) -> Value {
    json!({"type":"response","id":"test","command":command,"success":false,"error":{"code":code,"message":message}})
}

pub(super) struct Fixture {
    state: Arc<ServerState>,
    client: Arc<Mutex<Client>>,
    responses: Arc<Mutex<Vec<JsValue>>>,
}

impl Fixture {
    pub(super) fn new(via_hub_link: bool, hub_request: Option<HubRequest>) -> Self {
        let responses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&responses);
        let client = Arc::new(Mutex::new(Client {
            send: Arc::new(move |frame| sink.lock().unwrap().push(frame)),
            attachments: Mutex::new(IndexMap::new()),
            subscriptions: Mutex::new(IndexSet::new()),
            hub_client: None,
            via_hub_link,
            peer: pi_coding_agent::cli::server_command::ClientPeer::User,
            peer_details: Default::default(),
        }));
        let state = Arc::new(ServerState {
            workers: Arc::new(Mutex::new(IndexMap::new())),
            worker_hub_channels: Default::default(),
            server_instance_id: "fixture-instance".into(),
            revisions: Arc::new(Mutex::new(RevisionCounters::default())),
            publish_updates: Arc::new(|| {}),
            hub: Arc::new(Mutex::new(None)),
            file_manager_pilot: false,
            authsudo_proof: None,
            default_worker_executable: std::env::current_exe().unwrap(),
            worker_executables: Default::default(),
            allow_remote_execution: false,
            hub_request: Mutex::new(hub_request),
            spoke_link: Default::default(),
            clients: Default::default(),
            crashed_sessions: None,
            worker_requests: None,
            restoring: Default::default(),
            logins: Default::default(),
            devices: None,
        });
        Self {
            state,
            client,
            responses,
        }
    }

    pub(super) async fn request(&self, mut frame: Value) -> Value {
        frame["id"] = json!("test");
        handle_command(parse_frame(frame), self.client.clone(), &self.state).await;
        let mut responses = self.responses.lock().unwrap();
        assert_eq!(responses.len(), 1);
        serde_json::from_str(&stringify_lossless(&responses.pop().unwrap())).unwrap()
    }
}

fn grant_directory(root: &std::path::Path) -> std::path::PathBuf {
    let path = root.join("remote-grants-issued");
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn seed_record(dir: &std::path::Path, number: usize, record: &Value) -> std::path::PathBuf {
    let path = dir.join(format!("{number:064x}.json"));
    std::fs::write(&path, record.to_string()).unwrap();
    path
}

const CREATED: &str = "2026-12-02T00:00:00.000Z";

#[tokio::test]
async fn native_grant_list_and_revoke_exact_pairs() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let fixture = Fixture::new(false, None);
    let list = json!({"type":"list_remote_grants","hostId":"peer"});
    assert_eq!(
        fixture.request(list.clone()).await,
        success("list_remote_grants", json!({"grants":[]}))
    );
    let pair = json!({"hostId":"peer","sessionId":" session ","createdAt":CREATED});
    let neighbor = json!({"hostId":"peer","sessionId":"session","createdAt":CREATED});
    let dir = grant_directory(root.path());
    let mut foreign = pair.clone();
    foreign["token"] = json!("synthetic-canary");
    foreign["hash"] = json!("synthetic-hash");
    seed_record(&dir, 0, &foreign);
    seed_record(&dir, 1, &pair);
    seed_record(&dir, 2, &neighbor);
    assert_eq!(
        fixture.request(list.clone()).await,
        success("list_remote_grants", json!({"grants":[pair,pair,neighbor]}))
    );
    let revoke = json!({"type":"revoke_remote_execution","hostId":"peer","sessionId":" session "});
    for _ in 0..2 {
        assert_eq!(
            fixture.request(revoke.clone()).await,
            success("revoke_remote_execution", json!({}))
        );
        assert_eq!(
            fixture.request(list.clone()).await,
            success("list_remote_grants", json!({"grants":[neighbor]}))
        );
    }
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
}

#[tokio::test]
async fn native_grant_admin_rejects_invalid_fields_and_corrupt_records() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let fixture = Fixture::new(false, None);
    let corrupt = grant_directory(root.path()).join(format!("{:064x}.json", 1));
    std::fs::write(corrupt, "malformed synthetic-canary").unwrap();
    for command in ["revoke_remote_execution", "grant_remote_execution"] {
        for mut input in [
            json!({"hostId":"peer"}),
            json!({"sessionId":"s1"}),
            json!({"hostId":7,"sessionId":"s1"}),
            json!({"hostId":"peer","sessionId":null}),
            json!({"hostId":"","sessionId":"s1"}),
            json!({"hostId":"peer","sessionId":""}),
        ] {
            input["type"] = json!(command);
            assert_eq!(
                fixture.request(input).await,
                failure(
                    command,
                    "invalid_request",
                    &format!("{command} needs hostId and sessionId")
                )
            );
        }
    }
    for input in [
        json!({"type":"list_remote_grants"}),
        json!({"type":"revoke_remote_execution","hostId":"peer","sessionId":"s1"}),
    ] {
        let command = input["type"].as_str().unwrap().to_owned();
        assert_eq!(
            fixture.request(input).await,
            failure(&command, "server_error", "Invalid JSON in a remote grant record")
        );
    }
}

#[tokio::test]
async fn native_grant_issuance_requires_remote_host_and_hub() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let fixture = Fixture::new(false, None);
    let command = "grant_remote_execution";
    let local = json!({"type":command,"hostId":server_host_id(),"sessionId":"s1"});
    assert_eq!(
        fixture.request(local).await,
        failure(command, "invalid_request", "The grantee must be on another machine")
    );
    let remote = json!({"type":command,"hostId":"peer","sessionId":"s1"});
    assert_eq!(
        fixture.request(remote).await,
        failure(command, "not_hub", "Remote grants require server.hub to be configured")
    );
    assert!(!root.path().join("remote-grants-issued").exists());
}

#[tokio::test]
async fn native_grant_admin_denied_on_both_link_origins() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let corrupt = grant_directory(root.path()).join(format!("{:064x}.json", 1));
    std::fs::write(&corrupt, "malformed").unwrap();
    let fixture = Fixture::new(true, None);
    *fixture.state.hub.lock().unwrap() = Some(ServerHub::new("hub".into()));
    let (send, mut received) = tokio::sync::mpsc::unbounded_channel();
    let link = LinkRequestHandler::new(
        &fixture.state,
        "peer".into(),
        Arc::new(move |reply| send.send(reply).unwrap()),
        false,
    )
    .unwrap();
    for command in [
        "grant_remote_execution",
        "list_remote_grants",
        "revoke_remote_execution",
    ] {
        for params in [json!({}), json!({"hostId":"other","sessionId":"s1"})] {
            let mut input = params;
            input["id"] = json!("test");
            input["type"] = json!(command);
            assert_eq!(
                fixture.request(input.clone()).await,
                failure(
                    command,
                    "not_allowed",
                    &format!("{command} requires a local connection to the grantor")
                )
            );
            link.receive(&json!({"type":"link_request","frame":input}).into());
            let actual = tokio::time::timeout(Duration::from_secs(3), received.recv())
                .await
                .unwrap()
                .unwrap();
            let actual: Value = serde_json::from_str(&stringify_lossless(&actual)).unwrap();
            assert_eq!(
                actual,
                json!({"type":"link_reply","frame":failure(command,"not_allowed",&format!("A spoke link cannot send {command}"))})
            );
        }
    }
    assert_eq!(std::fs::read_to_string(corrupt).unwrap(), "malformed");
    link.close();
}

#[tokio::test]
async fn native_grant_recipient_requires_managed_session_and_valid_fields() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let fixture = Fixture::new(true, None);
    let store = RemoteGrantStore::new(root.path());
    let command = "store_remote_grant";
    let valid = json!({"type":command,"sessionId":"s1","grantorHostId":"peer","token":"synthetic-held"});
    for (key, value) in [
        ("sessionId", json!(null)),
        ("grantorHostId", json!(3)),
        ("token", json!("")),
        ("token", json!(false)),
    ] {
        let mut invalid = valid.clone();
        invalid[key] = value;
        assert_eq!(
            fixture.request(invalid).await,
            failure(
                command,
                "invalid_request",
                "store_remote_grant needs sessionId, grantorHostId and token"
            )
        );
    }
    assert_eq!(
        fixture.request(valid.clone()).await,
        failure(command, "not_managed", "Session is not owned by this server")
    );
    assert_eq!(store.read_held_remote_grant("s1", &"peer".into()).unwrap(), None);
    fixture.state.workers.lock().unwrap().insert(
        "s1".into(),
        Arc::new(Mutex::new(worker_state(WorkerSetup::ManagedRunning))),
    );
    assert_eq!(fixture.request(valid).await, success(command, json!({})));
    assert_eq!(
        store.read_held_remote_grant("s1", &"peer".into()).unwrap(),
        Some("synthetic-held".into())
    );
}

#[tokio::test]
async fn native_grant_delivery_through_hub_checks_origin() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let hub_fixture = Fixture::new(false, None);
    let mut hub = ServerHub::new("hub".into());
    let (outbound, mut frames) = tokio::sync::mpsc::unbounded_channel();
    let token = hub
        .register(
            &"recipient".into(),
            "instance".into(),
            Arc::new(move |frame| outbound.send(frame).unwrap()),
            None,
        )
        .unwrap();
    for _ in 0..2 {
        frames.try_recv().unwrap();
    }
    *hub_fixture.state.hub.lock().unwrap() = Some(hub);
    let (send, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let link = LinkRequestHandler::new(
        &hub_fixture.state,
        "issuer".into(),
        Arc::new(move |reply| send.send(reply).unwrap()),
        false,
    )
    .unwrap();
    let mut request = json!({"type":"store_remote_grant","id":"test","hostId":"recipient","sessionId":"s1","grantorHostId":"other","token":"synthetic-held"});
    link.receive(&json!({"type":"link_request","frame":request}).into());
    let denied = tokio::time::timeout(Duration::from_secs(3), replies.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(denied, json!({"type":"link_reply","frame":failure("store_remote_grant","not_allowed","A spoke link cannot send store_remote_grant")}).into());
    assert!(frames.try_recv().is_err());
    request["grantorHostId"] = json!("issuer");
    link.receive(&json!({"type":"link_request","frame":request}).into());
    let forwarded = tokio::time::timeout(Duration::from_secs(3), frames.recv())
        .await
        .unwrap()
        .unwrap();
    let forwarded: Value = serde_json::from_str(&stringify_lossless(&forwarded)).unwrap();
    assert_eq!(
        forwarded,
        json!({"type":"store_remote_grant","id":forwarded["id"],"client":forwarded["client"],"sessionId":"s1","grantorHostId":"issuer","token":"synthetic-held","callerPeer":"user","callerPeerDetails":{}})
    );
    assert!(forwarded["id"].is_string() && forwarded["client"].is_string());
    assert!(replies.try_recv().is_err());
    let response = json!({"type":"response","id":forwarded["id"],"client":forwarded["client"],"command":"store_remote_grant","success":true,"data":{}});
    hub_fixture
        .state
        .hub
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .accept(&token, &response.into());
    let reply = tokio::time::timeout(Duration::from_secs(3), replies.recv())
        .await
        .unwrap()
        .unwrap();
    let mut expected = success("store_remote_grant", json!({}));
    expected["hostId"] = json!("recipient");
    let reply: Value = serde_json::from_str(&stringify_lossless(&reply)).unwrap();
    assert_eq!(reply, json!({"type":"link_reply","frame":expected}));
    link.close();
}

#[tokio::test]
async fn native_grant_operator_waits_for_acknowledgement() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let (sent, mut delivery) = tokio::sync::mpsc::unbounded_channel();
    let hub = HubRequest::new(move |frame| {
        let (ack, response) = tokio::sync::oneshot::channel();
        sent.send((frame, ack)).unwrap();
        Box::pin(async move { response.await.unwrap() })
    });
    let operator = Arc::new(Fixture::new(false, Some(hub)));
    let caller = operator.clone();
    let result = tokio::spawn(async move {
        caller
            .request(json!({"type":"grant_remote_execution","hostId":"peer","sessionId":"s1"}))
            .await
    });
    let (frame, ack) = tokio::time::timeout(Duration::from_secs(3), delivery.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frame.get("grantorHostId"), Some(&JsValue::String(server_host_id())));
    assert!(operator.responses.lock().unwrap().is_empty());
    let store = RemoteGrantStore::new(root.path());
    let token = frame.get("token").and_then(JsValue::as_string).unwrap();
    assert!(store.find_issued_remote_grant_hash(Some(token)).is_some());
    let recipient = Fixture::new(true, None);
    recipient.state.workers.lock().unwrap().insert(
        "s1".into(),
        Arc::new(Mutex::new(worker_state(WorkerSetup::ManagedRunning))),
    );
    let mut frame: Value = serde_json::from_str(&stringify_lossless(&JsValue::Object(frame))).unwrap();
    frame.as_object_mut().unwrap().remove("hostId");
    let reply = recipient.request(frame).await;
    assert_eq!(reply, success("store_remote_grant", json!({})));
    assert!(operator.responses.lock().unwrap().is_empty());
    ack.send(reply.into()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), result)
            .await
            .unwrap()
            .unwrap(),
        success("grant_remote_execution", json!({}))
    );
}

#[tokio::test]
async fn native_grant_delivery_failure_rolls_back_only_new_record() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _env = EnvironmentGuard::new(&[(
        pi_coding_agent::config::env_agent_dir(),
        root.path().display().to_string(),
    )]);
    let dir = grant_directory(root.path());
    let prior = json!({"hostId":"peer","sessionId":"s1","createdAt":CREATED});
    let prior_path = seed_record(&dir, 1, &prior);
    let delivery_dir = dir.clone();
    let hub = HubRequest::new(move |frame| {
        assert_eq!(frame.get("type"), Some(&JsValue::String("store_remote_grant".into())));
        assert_eq!(frame.get("hostId"), Some(&JsValue::String("peer".into())));
        assert_eq!(frame.get("sessionId"), Some(&JsValue::String("s1".into())));
        assert_eq!(frame.get("grantorHostId"), Some(&JsValue::String(server_host_id())));
        assert!(
            frame
                .get("token")
                .and_then(JsValue::as_string)
                .is_some_and(|token| !token.is_empty())
        );
        assert_eq!(std::fs::read_dir(&delivery_dir).unwrap().count(), 2);
        Box::pin(async { json!({"success":false,"error":{"code":"not_managed","message":"not owned"}}).into() })
    });
    let fixture = Fixture::new(false, Some(hub));
    let command = "grant_remote_execution";
    let result = fixture
        .request(json!({"type":command,"hostId":"peer","sessionId":"s1"}))
        .await;
    assert_eq!(
        result,
        failure(
            command,
            "not_managed",
            "Session s1 on peer is not a running server worker. Start it first."
        )
    );
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(prior_path).unwrap(), prior.to_string());
}
