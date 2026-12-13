use super::*;
use crate::cli::server_command::{Client, RevisionCounters};
use crate::cli::server_command_handlers::handle_command;
use crate::core::runtime_process::read_process_identity;
use crate::core::session_control_db::{register_server_session, with_control_db};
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

/// A listener that admits `broker_uid` and attests this test process as a fresh session.
fn fixture(broker_uid: u32) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = JsString::from(dir.path().join("control.sqlite").to_str().unwrap());
    let session = format!("approve-{}", pi_ai::utils::random_uuid::random_uuid().unwrap());
    with_control_db(&db, |conn| {
        conn.execute("INSERT INTO session_metadata (session_path,id,cwd,name,root_ref,created_at,modified_at,message_count,first_message,updated_at) VALUES (?,?,'/tmp','Test label','test-host/root','now','now',0,'','now')", [format!("/{session}.jsonl"), session.clone()])?;
        Ok(())
    }).unwrap();
    register_server_session(&db, &format!("/{session}.jsonl").into(), None, false, None).unwrap();
    let identity = read_process_identity(std::process::id()).unwrap();
    let start = identity.start_time_ticks;
    let worker = JsString::from(session.as_str());
    let approver = Approver {
        peer_uids: vec![broker_uid],
        db,
        workers: Arc::new(move || vec![(identity.clone(), worker.clone())]),
        publish: Arc::new(|| {}),
    };
    let name = format!("pi-approve-test-{session}");
    let task = tokio::spawn(serve(bind_listener(&name).unwrap(), Arc::new(approver)));
    Fixture {
        _dir: dir,
        name,
        session,
        start,
        state: server_state(),
        task,
    }
}

fn server_state() -> ServerState {
    ServerState {
        workers: Default::default(),
        server_instance_id: "test".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        allow_remote_execution: false,
        file_manager_pilot: false,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        hub_request: Mutex::new(None),
        devices: None,
        crashed_sessions: None,
        restoring: Default::default(),
        logins: Default::default(),
    }
}

fn own_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

impl Fixture {
    async fn ask(&self, pid: u32, start: u64, timeout_secs: u64) -> UnixStream {
        let addr = SocketAddr::from_abstract_name(&self.name).unwrap();
        let stream = std::os::unix::net::UnixStream::connect_addr(&addr).unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut stream = UnixStream::from_std(stream).unwrap();
        let request = json!({
            "pid":pid,"startTime":start,"title":"Secrets Broker","message":"Unlock mysql-gc:prod?",
            "detail":"Requested by mysql","options":["Allow once","Allow for this pi session","Deny"],
            "timeoutSecs":timeout_secs
        });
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
async fn approval_broker_disconnect_withdraws_the_question() {
    let fixture = fixture(own_uid());
    let broker = fixture.ask(std::process::id(), fixture.start, 60).await;
    let question = fixture.wait_listed(1).await.remove(0);
    drop(broker);
    assert!(fixture.wait_listed(0).await.is_empty());
    let late = fixture.answer(&question, json!({"answers":{TEXT:"Deny"}})).await;
    assert_eq!(late["error"]["code"], "not_found");
}
