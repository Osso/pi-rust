use super::*;
use crate::cli::server_command::{Client, RevisionCounters};
use crate::cli::server_command_handlers::handle_command;
use crate::core::runtime_process::read_process_identity;
use crate::core::session_control_db::{register_server_session, with_control_db};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::SocketAddr;
use tokio::task::JoinHandle;

struct Fixture {
    _dir: tempfile::TempDir,
    name: String,
    session: String,
    start: u64,
    state: ServerState,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// No peer uid is simulated as authd.
const NO_AUTHD_UID: u32 = u32::MAX;

/// A listener that admits `broker_uid` and attests this test process as a fresh session.
fn fixture(broker_uid: u32) -> Fixture {
    fixture_with(broker_uid, NO_AUTHD_UID, None)
}

/// A listener that admits this test process as authd (`authd_uid`) and verifies answers with `key`.
fn fixture_authd(authd_uid: u32, key: &Ed25519KeyPair) -> Fixture {
    fixture_with(
        NO_AUTHD_UID,
        authd_uid,
        Some(STANDARD.encode(key.public_key().as_ref())),
    )
}

fn fixture_with(broker_uid: u32, authd_uid: u32, authsudo_key: Option<String>) -> Fixture {
    fixture_with_hub(broker_uid, authd_uid, authsudo_key, None)
}

fn fixture_with_hub(
    broker_uid: u32,
    authd_uid: u32,
    authsudo_key: Option<String>,
    hub: Option<crate::cli::server_hub_requests::HubRequest>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = JsString::from(dir.path().join("control.sqlite").to_str().unwrap());
    let session = format!("approve-{}", pi_ai::utils::random_uuid::random_uuid().unwrap());
    with_control_db(&db, |conn| {
        conn.execute("INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES (?,?,'/tmp','Test label',?,'now','now',0,'','now')", [format!("/{session}.jsonl"), session.clone(), format!("{}/{}", pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy(), session)])?;
        Ok(())
    }).unwrap();
    register_server_session(&db, &format!("/{session}.jsonl").into(), None, false, None).unwrap();
    let identity = read_process_identity(std::process::id()).unwrap();
    let start = identity.start_time_ticks;
    let worker = JsString::from(session.as_str());
    let approver = Approver {
        peer_uids: vec![broker_uid, authd_uid],
        authd_uid,
        db,
        workers: Arc::new(move || vec![(identity.clone(), worker.clone())]),
        publish: Arc::new(|| {}),
        hub,
    };
    let name = format!("pi-approve-test-{session}");
    let task = tokio::spawn(serve(bind_listener(&name).unwrap(), Arc::new(approver)));
    Fixture {
        _dir: dir,
        name,
        session,
        start,
        state: server_state_with_proof(authsudo_key.as_deref()),
        task,
    }
}

fn server_state_with_proof(authsudo_key: Option<&str>) -> ServerState {
    ServerState {
        workers: Default::default(),
        worker_hub_channels: Default::default(),
        server_instance_id: "test".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        allow_remote_execution: false,
        file_manager_pilot: false,
        authsudo_proof: authsudo_key.and_then(|key| {
            crate::cli::server_authsudo_proof::AuthsudoProof::read(Some(&JsValue::String(key.into()))).unwrap()
        }),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        devices: None,
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
    }
}

fn own_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

impl Fixture {
    async fn ask(&self, pid: u32, start: u64, timeout_secs: u64) -> UnixStream {
        let request = json!({
            "pid":pid,"startTime":start,"title":"Secrets Broker","message":"Unlock mysql-gc:prod?",
            "detail":"Requested by mysql","options":["Allow once","Allow for this pi session","Deny"],
            "timeoutSecs":timeout_secs
        });
        self.send(request).await
    }

    async fn send(&self, request: Value) -> UnixStream {
        let addr = SocketAddr::from_abstract_name(&self.name).unwrap();
        let stream = std::os::unix::net::UnixStream::connect_addr(&addr).unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut stream = UnixStream::from_std(stream).unwrap();
        // A refused peer may be closed before the request is written.
        if let Err(error) = stream.write_all(format!("{request}\n").as_bytes()).await {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        }
        stream
    }

    async fn command(&self, frame: Value) -> Value {
        let responses = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&responses);
        let client = Arc::new(Mutex::new(Client {
            send: Arc::new(move |reply| output.lock().unwrap().push(reply)),
            attachments: Default::default(),
            subscriptions: Default::default(),
            hub_client: None,
            via_hub_link: false,
            peer: crate::cli::server_command::ClientPeer::User,
            peer_details: Default::default(),
        }));
        handle_command(JsValue::from(frame).into_object().unwrap(), client, &self.state).await;
        let reply = responses.lock().unwrap().pop().unwrap();
        serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&reply)).unwrap()
    }

    /// This fixture's pending questions as `list_questions` returns them.
    async fn listed(&self) -> Vec<Value> {
        let reply = self.command(json!({"id":"list","type":"list_questions"})).await;
        let questions = reply["data"]["questions"].as_array().unwrap().clone();
        questions
            .into_iter()
            .filter(|question| question["sessionId"] == self.session.as_str())
            .collect()
    }

    async fn wait_listed(&self, count: usize) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let listed = self.listed().await;
            if listed.len() == count || tokio::time::Instant::now() > deadline {
                return listed;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn answer(&self, question: &Value, answer: Value) -> Value {
        let mut frame = json!({"id":"answer","type":"answer_question","questionId":question["questionId"]});
        frame
            .as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        self.command(frame).await
    }

    /// Connects like authd: an `Allow authsudo approval` prompt with the session-grant choices.
    async fn ask_authd(&self, pid: u32, start: u64, timeout_secs: u64) -> UnixStream {
        let request = json!({
            "pid":pid,"startTime":start,"title":"Allow authsudo approval","message":"Allow authsudo for this Pi session?",
            "detail":"Requested by authd","options":["Allow for this pi session","Deny"],
            "timeoutSecs":timeout_secs
        });
        self.send(request).await
    }

    /// Answers like a signed authsudo approval: the frame carries `authsudoProof` over the decision.
    async fn answer_signed(&self, question: &Value, answer: Value, key: &Ed25519KeyPair, nonce: [u8; 16]) -> Value {
        let text = question["questions"][0]["question"].as_str().unwrap();
        let decision = if answer.get("cancelled") == Some(&json!(true)) {
            "cancelled"
        } else {
            answer["answers"][text].as_str().unwrap()
        };
        let mut frame = json!({"id":"answer","type":"answer_question","questionId":question["questionId"]});
        frame
            .as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        frame
            .as_object_mut()
            .unwrap()
            .insert("authsudoProof".into(), signed_proof(key, question, decision, nonce));
        self.command(frame).await
    }
}

/// The `authsudoProof` object a signer attaches to an `answer_question` frame for `decision`.
fn signed_proof(key: &Ed25519KeyPair, question: &Value, decision: &str, nonce: [u8; 16]) -> Value {
    let issued_at_ms = pi_js_compat::date::js_now_millis() as u64;
    let nonce = STANDARD.encode(nonce);
    let payload = json!([
        "pi-authsudo-v1",
        pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy(),
        "test",
        "answer",
        "answer_question",
        "",
        question["sessionId"],
        question["questionId"].as_str().unwrap(),
        decision,
        issued_at_ms,
        nonce,
    ]);
    let signature = STANDARD.encode(key.sign(payload.to_string().as_bytes()).as_ref());
    json!({"issuedAtMs": issued_at_ms, "nonce": nonce, "signature": signature})
}

/// The broker's reply line, or `None` when the server closed the connection without one.
async fn reply_line(stream: &mut UnixStream) -> Option<Value> {
    let mut reply = String::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut reply))
        .await
        .unwrap();
    match read {
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return None,
        result => result.unwrap(),
    };
    let line = reply.strip_suffix('\n')?;
    assert!(!line.contains('\n'));
    Some(serde_json::from_str(line).unwrap())
}

const TEXT: &str = "Unlock mysql-gc:prod?\n\nRequested by mysql";

#[tokio::test]
async fn approval_is_listed_as_session_question_and_answer_reaches_broker() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let listed = fixture.wait_listed(1).await;
    let question = &listed[0];
    let question_id = format!("{}:{}", fixture.session, question["toolCallId"].as_str().unwrap());
    assert_eq!(question["questionId"], question_id.as_str());
    assert_eq!(
        question["questions"],
        json!([{"question":TEXT,"header":"Secrets Broker","options":[{"label":"Allow once"},{"label":"Allow for this pi session"},{"label":"Deny"}],"multiSelect":false}])
    );
    assert_eq!(
        (&question["state"], &question["answerable"], &question["review"]),
        (&json!("pending"), &json!(true), &json!("none"))
    );
    let answered = fixture
        .answer(question, json!({"answers":{TEXT:"Allow for this pi session"}}))
        .await;
    assert_eq!(answered["success"], true);
    assert_eq!(answered["data"]["question"]["state"], "answered");
    assert_eq!(
        reply_line(&mut broker).await,
        Some(json!({"status":"answered","choice":"Allow for this pi session"}))
    );
    assert!(fixture.listed().await.is_empty());
    let again = fixture.answer(question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(again["error"]["code"], "not_found");
}

#[tokio::test]
async fn remote_tool_approval_names_the_origin_root_and_answers_at_the_worker_host() {
    let fixture = fixture(own_uid());
    let root = "agent-server/f8484104-9eee-431f-b820-5bece4beb1db";
    let db = JsString::from(fixture._dir.path().join("control.sqlite").to_str().unwrap());
    with_control_db(&db, |conn| {
        conn.execute(
            "UPDATE session_metadata SET tool_session = 1, root_ref = ? WHERE id = ?",
            [root, fixture.session.as_str()],
        )?;
        Ok(())
    })
    .unwrap();
    let mut broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let listed = fixture.wait_listed(1).await;
    let [question] = listed.as_slice() else {
        panic!("expected one approval: {listed:?}")
    };
    assert_eq!(question["rootRef"], root);
    let answered = fixture.answer(question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(answered["data"]["question"]["rootRef"], root);
    assert_eq!(
        reply_line(&mut broker).await,
        Some(json!({"status":"answered","choice":"Deny"}))
    );
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn approval_rejects_an_answer_outside_its_options_and_keeps_waiting() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    for answer in [
        json!({"answers":{TEXT:"Allow forever"}}),
        json!({"answers":{"Other question":"Deny"}}),
        json!({"answers":{TEXT:"Deny","Extra":"Deny"}}),
    ] {
        let rejected = fixture.answer(&question, answer).await;
        assert_eq!(rejected["error"]["code"], "invalid_request");
    }
    assert_eq!(fixture.listed().await[0]["state"], "pending");
    fixture.answer(&question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(
        reply_line(&mut broker).await,
        Some(json!({"status":"answered","choice":"Deny"}))
    );
}

#[tokio::test]
async fn approval_dismissed_by_the_user_replies_cancelled() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    let cancelled = fixture.answer(&question, json!({"cancelled":true})).await;
    assert_eq!(cancelled["data"]["question"]["state"], "cancelled");
    assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"cancelled"})));
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn approval_refuses_a_peer_that_is_not_the_broker_user() {
    let fixture = fixture(own_uid() + 1);
    let mut stranger = fixture.ask(std::process::id(), fixture.start, 60).await;
    assert_eq!(reply_line(&mut stranger).await, None);
    assert!(fixture.listed().await.is_empty());
}

#[test]
fn approval_admits_authd_as_root_with_or_without_the_broker_user() {
    assert_eq!(approval_peers(Some(977)), [0, 977]);
    assert_eq!(approval_peers(None), [0]);
}

#[tokio::test]
async fn approval_for_an_unattested_process_replies_unknown_at_once() {
    let fixture = fixture(own_uid());
    let init = read_process_identity(1).unwrap();
    let mut broker = fixture.ask(init.pid, init.start_time_ticks, 60).await;
    assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"unknown"})));
    let mut wrong_start = fixture.ask(std::process::id(), fixture.start + 1, 60).await;
    assert_eq!(reply_line(&mut wrong_start).await, Some(json!({"status":"unknown"})));
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn approval_with_invalid_request_replies_error() {
    let fixture = fixture(own_uid());
    for timeout in [0, MAX_TIMEOUT_SECS + 1] {
        let mut broker = fixture.ask(std::process::id(), fixture.start, timeout).await;
        assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"error"})));
    }
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn approval_timeout_replies_timeout_and_withdraws_the_question() {
    let fixture = fixture(own_uid());
    let mut broker = fixture.ask(std::process::id(), fixture.start, 1).await;
    assert_eq!(fixture.wait_listed(1).await.len(), 1);
    assert_eq!(reply_line(&mut broker).await, Some(json!({"status":"timeout"})));
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn approval_open_at_server_shutdown_closes_without_a_reply() {
    let fixture = fixture(own_uid());
    let mut stream = fixture.ask(std::process::id(), fixture.start, 30).await;
    assert_eq!(fixture.wait_listed(1).await.len(), 1);

    fixture.task.abort();

    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut reply))
        .await
        .expect("the server closes the connection")
        .unwrap();
    assert_eq!(reply, "", "a restart is not a decision");
}

#[tokio::test]
async fn approval_broker_disconnect_withdraws_the_question() {
    let fixture = fixture(own_uid());
    let broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    drop(broker);
    assert!(fixture.wait_listed(0).await.is_empty());
    let late = fixture.answer(&question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(late["error"]["code"], "not_found");
}

const AUTHSUDO_TEXT: &str = "Allow authsudo for this Pi session?\n\nRequested by authd";

#[tokio::test]
async fn authsudo_approval_lists_marker_and_signed_answer_reaches_authd() {
    let key = Ed25519KeyPair::generate().unwrap();
    let fixture = fixture_authd(own_uid(), &key);
    let mut authd = fixture.ask_authd(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    assert_eq!(question["authsudo"], true);
    assert_eq!(
        question["questions"],
        json!([{"question":AUTHSUDO_TEXT,"header":"Allow authsudo approval","options":[{"label":"Allow for this pi session"},{"label":"Deny"}],"multiSelect":false}])
    );
    let answered = fixture
        .answer_signed(
            &question,
            json!({"answers":{AUTHSUDO_TEXT:"Allow for this pi session"}}),
            &key,
            [1; 16],
        )
        .await;
    assert_eq!(answered["success"], true, "{answered}");
    assert_eq!(answered["data"]["question"]["state"], "answered");
    assert_eq!(
        reply_line(&mut authd).await,
        Some(json!({"status":"answered","choice":"Allow for this pi session"}))
    );
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn broker_approval_carries_no_authsudo_marker_and_keeps_unsigned_answers() {
    let key = Ed25519KeyPair::generate().unwrap();
    let fixture = fixture_with(
        own_uid(),
        NO_AUTHD_UID,
        Some(STANDARD.encode(key.public_key().as_ref())),
    );
    let mut broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    assert_eq!(question.get("authsudo"), None);
    let answered = fixture.answer(&question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(answered["success"], true);
    assert_eq!(
        reply_line(&mut broker).await,
        Some(json!({"status":"answered","choice":"Deny"}))
    );
}

#[tokio::test]
async fn authsudo_approval_rejects_unsigned_and_forged_answers_without_consuming_the_prompt() {
    let key = Ed25519KeyPair::generate().unwrap();
    let fixture = fixture_authd(own_uid(), &key);
    let mut authd = fixture.ask_authd(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    let unsigned = fixture
        .answer(&question, json!({"answers":{AUTHSUDO_TEXT:"Deny"}}))
        .await;
    assert_eq!(unsigned["error"]["code"], "not_allowed", "{unsigned}");
    let other_key = Ed25519KeyPair::generate().unwrap();
    let forged = fixture
        .answer_signed(
            &question,
            json!({"answers":{AUTHSUDO_TEXT:"Deny"}}),
            &other_key,
            [2; 16],
        )
        .await;
    assert_eq!(forged["error"]["code"], "not_allowed", "{forged}");
    // A proof for another decision does not authorize this one.
    let mut frame = json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{AUTHSUDO_TEXT:"Allow for this pi session"}});
    frame
        .as_object_mut()
        .unwrap()
        .insert("authsudoProof".into(), signed_proof(&key, &question, "Deny", [3; 16]));
    let tampered = fixture.command(frame).await;
    assert_eq!(tampered["error"]["code"], "not_allowed", "{tampered}");
    assert_eq!(fixture.listed().await[0]["state"], "pending");
    let signed_for_deny = fixture
        .answer_signed(&question, json!({"answers":{AUTHSUDO_TEXT:"Deny"}}), &key, [4; 16])
        .await;
    assert_eq!(signed_for_deny["success"], true, "{signed_for_deny}");
    assert_eq!(
        reply_line(&mut authd).await,
        Some(json!({"status":"answered","choice":"Deny"}))
    );
    assert!(fixture.listed().await.is_empty());
}

#[tokio::test]
async fn authsudo_cancel_requires_a_signed_proof() {
    let key = Ed25519KeyPair::generate().unwrap();
    let fixture = fixture_authd(own_uid(), &key);
    let mut authd = fixture.ask_authd(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    let unsigned = fixture.answer(&question, json!({"cancelled":true})).await;
    assert_eq!(unsigned["error"]["code"], "not_allowed", "{unsigned}");
    assert_eq!(fixture.listed().await[0]["state"], "pending");
    let cancelled = fixture
        .answer_signed(&question, json!({"cancelled":true}), &key, [5; 16])
        .await;
    assert_eq!(cancelled["success"], true, "{cancelled}");
    assert_eq!(cancelled["data"]["question"]["state"], "cancelled");
    assert_eq!(reply_line(&mut authd).await, Some(json!({"status":"cancelled"})));
    assert!(fixture.listed().await.is_empty());
}

const FOREIGN_ROOT: &str = "origin-host/root-session";

type HubFrames = Arc<Mutex<Vec<String>>>;

/// A tool session of `FOREIGN_ROOT`, the hub frames sent for it, and its home host's authsudo grant.
fn foreign_root_fixture(key: &Ed25519KeyPair) -> (Fixture, HubFrames, Arc<std::sync::atomic::AtomicBool>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (asked_hub, enabled_hub) = (Arc::clone(&asked), Arc::clone(&enabled));
    let hub = crate::cli::server_hub_requests::HubRequest::new(move |frame| {
        asked_hub
            .lock()
            .unwrap()
            .push(pi_js_compat::js_json::stringify_lossless(&JsValue::Object(frame)));
        let enabled = enabled_hub.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            JsValue::object([
                ("success", JsValue::Bool(true)),
                ("data", JsValue::object([("enabled", JsValue::Bool(enabled))])),
            ])
        })
    });
    let fixture = fixture_with_hub(
        own_uid(),
        own_uid(),
        Some(STANDARD.encode(key.public_key().as_ref())),
        Some(hub),
    );
    let db = JsString::from(fixture._dir.path().join("control.sqlite").to_str().unwrap());
    with_control_db(&db, |conn| {
        conn.execute(
            "UPDATE session_metadata SET tool_session = 1, root_ref = ? WHERE id = ?",
            [FOREIGN_ROOT, fixture.session.as_str()],
        )?;
        Ok(())
    })
    .unwrap();
    (fixture, asked, enabled)
}

#[tokio::test]
async fn remote_tool_authsudo_approval_checks_the_home_host_root_grant_via_hub() {
    let key = Ed25519KeyPair::generate().unwrap();
    let (fixture, asked, enabled) = foreign_root_fixture(&key);
    let mut authd = fixture.ask_authd(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    assert_eq!(question["authsudo"], true);
    assert_eq!(question["rootRef"], FOREIGN_ROOT);
    let frames = asked.lock().unwrap().clone();
    let frame: serde_json::Value = serde_json::from_str(&frames[0]).unwrap();
    assert_eq!(frame["type"], "check_remote_authsudo");
    assert_eq!(frame["hostId"], "origin-host");
    assert_eq!(frame["sessionId"], "root-session");
    let answered = fixture
        .answer_signed(
            &question,
            json!({"answers":{AUTHSUDO_TEXT:"Allow for this pi session"}}),
            &key,
            [3; 16],
        )
        .await;
    assert_eq!(answered["success"], true, "{answered}");
    assert_eq!(
        reply_line(&mut authd).await,
        Some(json!({"status":"answered","choice":"Allow for this pi session"}))
    );
    assert!(fixture.listed().await.is_empty());

    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut refused = fixture.ask_authd(std::process::id(), fixture.start, 60).await;
    assert_eq!(reply_line(&mut refused).await, Some(json!({"status":"error"})));
    assert!(fixture.wait_listed(0).await.is_empty());
}

/// Incident 2026-12-23: a config-guard file question of an agent-server root needed an authsudo
/// grant on aso, so it was refused without a prompt.
#[tokio::test]
async fn file_question_of_a_foreign_root_needs_no_authsudo_grant() {
    let key = Ed25519KeyPair::generate().unwrap();
    let (fixture, asked, enabled) = foreign_root_fixture(&key);
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    let request = |kind: &str| {
        json!({
            "kind":kind,"pid":std::process::id(),"startTime":fixture.start,"title":"File access",
            "message":"Allow rg to read portals.conf?","detail":"Requested by config-guard",
            "options":["Allow once","Deny"],"timeoutSecs":60
        })
    };
    for kind in ["authsudo", "other"] {
        let mut refused = fixture.send(request(kind)).await;
        assert_eq!(
            reply_line(&mut refused).await,
            Some(json!({"status":"error"})),
            "{kind}"
        );
    }
    asked.lock().unwrap().clear();

    let mut authd = fixture.send(request("file")).await;
    let question = fixture.wait_listed(1).await.remove(0);
    assert_eq!(question["rootRef"], FOREIGN_ROOT);
    assert!(asked.lock().unwrap().is_empty());
    let answer = json!({"answers":{"Allow rg to read portals.conf?\n\nRequested by config-guard":"Allow once"}});
    let unsigned = fixture.answer(&question, answer.clone()).await;
    assert_eq!(unsigned["success"], false, "{unsigned}");
    let answered = fixture.answer_signed(&question, answer, &key, [5; 16]).await;
    assert_eq!(answered["success"], true, "{answered}");
    assert_eq!(
        reply_line(&mut authd).await,
        Some(json!({"status":"answered","choice":"Allow once"}))
    );
}
