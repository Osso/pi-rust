//! A user-approved authsudo session grant: authd asks pi server for approval while the grant request
//! waits, and the same client lists and answers that approval.
use super::*;
use crate::cli::server_approve::serve_test_approvals;
use crate::cli::server_command_handlers::dispatch_command;
use crate::core::runtime_process::ProcessIdentity;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const ALLOW_SESSION: &str = "Allow for this pi session";
const MESSAGE: &str = "Allow authsudo for this Pi session?";

type Responses = Arc<Mutex<Vec<Value>>>;

fn approval_text(root: &str) -> String {
    format!("{MESSAGE}\n\n{root}: no command runs now.")
}

/// Fake authd: checks the PiGrant request, asks pi server like authd does and grants on approval.
fn fake_authd(socket: &Path, approvals: String, root: String, worker: ProcessIdentity) -> thread::JoinHandle<()> {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        let mut stream = accept(&listener);
        assert_eq!(
            rustix::net::sockopt::socket_peercred(&stream).unwrap().pid.as_raw_pid() as u32,
            std::process::id()
        );
        let request: Value = rmp_serde::from_read(&mut stream).unwrap();
        assert_eq!(
            request,
            json!({"PiGrant":[root,{"Grant":[worker.pid, worker.start_time_ticks]}]})
        );
        assert_eq!(
            ask_approval(&approvals, &root, &worker),
            json!({"status":"answered","choice":ALLOW_SESSION})
        );
        stream
            .write_all(&rmp_serde::to_vec(&json!({"State":true})).unwrap())
            .unwrap();
    })
}

fn ask_approval(name: &str, root: &str, worker: &ProcessIdentity) -> Value {
    let address = SocketAddr::from_abstract_name(name).unwrap();
    let mut stream = UnixStream::connect_addr(&address).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let request = json!({
        "pid":worker.pid,"startTime":worker.start_time_ticks,"title":"Allow authsudo","message":MESSAGE,
        "detail":format!("{root}: no command runs now."),"options":[ALLOW_SESSION,"Deny"],"timeoutSecs":60
    });
    writeln!(stream, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn shared_client() -> (Arc<Mutex<ServerClient>>, Responses) {
    let responses: Responses = Default::default();
    let output = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(ServerClient {
        send: Arc::new(move |reply| {
            let reply = serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&reply)).unwrap();
            output.lock().unwrap().push(reply);
        }),
        attachments: Default::default(),
        subscriptions: Default::default(),
        hub_client: None,
        via_hub_link: false,
        peer: crate::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    (client, responses)
}

/// Waits for the reply to the request with frame ID `id`.
async fn reply_to(responses: &Responses, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let mut responses = responses.lock().unwrap();
            if let Some(index) = responses.iter().position(|reply| reply["id"] == id) {
                return responses.remove(index);
            }
        }
        assert!(Instant::now() < deadline, "no reply to {id}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn command(
    client: &Arc<Mutex<ServerClient>>,
    responses: &Responses,
    state: &Arc<ServerState>,
    frame: Value,
) -> Value {
    let id = frame["id"].as_str().unwrap().to_owned();
    dispatch_command(JsValue::from(frame).into_object().unwrap(), Arc::clone(client), state);
    reply_to(responses, &id).await
}

/// The approval questions of session `id` as the client lists them.
async fn listed(
    client: &Arc<Mutex<ServerClient>>,
    responses: &Responses,
    state: &Arc<ServerState>,
    id: &str,
) -> Vec<Value> {
    let reply = command(client, responses, state, json!({"id":"list","type":"list_questions"})).await;
    let questions = reply["data"]["questions"].as_array().unwrap().clone();
    questions
        .into_iter()
        .filter(|question| question["sessionId"] == id)
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn authsudo_grant_waits_for_approval_answered_on_the_same_client() {
    let temp = tempfile::tempdir().unwrap();
    let db = JsString::from(temp.path().join("control.sqlite").to_str().unwrap());
    let id = format!("authsudo-{}", pi_ai::utils::random_uuid::random_uuid().unwrap());
    let root = format!(
        "{}/{id}",
        pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy()
    );
    seed(&db, &id, &root, &format!("/{id}.jsonl"));
    let state = Arc::new(state());
    let worker = register_worker(&state, &id);
    let approvals = format!("pi-approve-test-{id}");
    let approver = serve_test_approvals(&approvals, db.clone(), &state);
    let socket = temp.path().join("authd.sock");
    let authd = fake_authd(&socket, approvals, root.clone(), worker);
    let (client, responses) = shared_client();
    let frame = JsValue::from(authsudo_frame(&id, "grant")).into_object().unwrap();
    let context = CommandContext {
        frame: &frame,
        client: &client,
        state: &state,
    };
    let daemons = GrantDaemons {
        authd: socket,
        ..Default::default()
    };
    let grant = async {
        session_grants_with(&context, &db, daemons).await.unwrap();
        reply_to(&responses, "a1").await
    };
    let approve = async {
        let deadline = Instant::now() + Duration::from_secs(10);
        let question = loop {
            if let Some(question) = listed(&client, &responses, &state, &id).await.pop() {
                break question;
            }
            assert!(Instant::now() < deadline, "approval was never listed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let text = approval_text(&root);
        assert_eq!(question["state"], "pending");
        assert_eq!(
            question["questions"],
            json!([{"question":text,"header":"Allow authsudo","options":[{"label":ALLOW_SESSION},{"label":"Deny"}],"multiSelect":false}])
        );
        let mut answers = serde_json::Map::new();
        answers.insert(text, json!(ALLOW_SESSION));
        let answer =
            json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":answers});
        command(&client, &responses, &state, answer).await
    };
    let (granted, answered) = tokio::join!(grant, approve);
    assert_eq!(answered["data"]["question"]["state"], "answered", "{answered}");
    assert_eq!(granted["success"], true, "{granted}");
    assert_eq!(granted["data"], json!({"status":"ok","granted":true}));
    assert!(listed(&client, &responses, &state, &id).await.is_empty());
    authd.join().unwrap();
    approver.abort();
}
