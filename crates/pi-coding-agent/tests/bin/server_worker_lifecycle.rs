use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{Client, DirectQuestion, RevisionCounters, ServerState, SharedWorker};
use pi_coding_agent::cli::server_command_handlers::{handle_command, release_client};
use pi_coding_agent::cli::server_worker::{rpc_command, start_worker};
use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, get_control_db_path, write_session_metadata};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use tokio::runtime::Builder;

fn main() {
    if std::env::args().any(|argument| argument == "--mode") {
        run_worker();
    } else {
        Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("test runtime builds")
            .block_on(run_test());
    }
}

async fn run_test() {
    let _test_env = ProcessEnvironment::set("PI_SERVER_WORKER_TEST_VALUE", "from-overlay");
    let cwd = tempfile::tempdir().expect("worker cwd");
    let resume_path = JsString::from("/sessions/resume.jsonl");
    let name = JsString::from("worker-name");
    let worker = start_worker(
        JsString::from(cwd.path().display().to_string()),
        Some(resume_path.clone()),
        Some(name.clone()),
    )
    .await
    .expect("native worker starts");
    let response = rpc_command(&worker, command("get_state"))
        .await
        .expect("worker responds");
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    let data = response.get("data").expect("worker launch metadata");
    assert_eq!(
        data.get("cwd").and_then(JsValue::as_string),
        Some(&JsString::from(cwd.path().display().to_string()))
    );
    assert_eq!(data.get("resumePath").and_then(JsValue::as_string), Some(&resume_path));
    assert_eq!(data.get("name").and_then(JsValue::as_string), Some(&name));
    assert_eq!(
        data.get("testEnv").and_then(JsValue::as_string),
        Some(&JsString::from("from-overlay"))
    );
    assert_eq!(
        data.get("request")
            .and_then(|request| request.get("id"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("server-1"))
    );
    rpc_command(&worker, command("stderr"))
        .await
        .expect("stderr fixture responds");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if worker.lock().expect("worker state lock").stderr.len() == 16_384 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("stderr reader retains its UTF-16 tail");
    assert_eq!(
        worker.lock().expect("worker state lock").stderr,
        JsString::from("💥".repeat(8_192))
    );
    stop_worker(&worker).await;
    dispatch_process_lifecycle(cwd.path()).await;

    let missing_cwd = cwd.path().join("missing");
    let failed = start_worker(JsString::from(missing_cwd.display().to_string()), None, None)
        .await
        .expect("spawn failure remains a worker result");
    let error = rpc_command(&failed, command("get_state"))
        .await
        .expect_err("closed stdin rejects the command");
    assert_eq!(error, JsString::from("RPC worker stdin is closed"));
}

fn command(kind: &str) -> JsObject {
    let mut command = JsObject::new();
    command.insert("type".into(), JsValue::String(kind.into()));
    command
}

async fn stop_worker(worker: &SharedWorker) {
    let child = worker
        .lock()
        .expect("worker state lock")
        .child
        .clone()
        .expect("worker process handle");
    assert!(child.kill(), "worker termination request is accepted");
    child.wait_exit().await;
}

async fn dispatch_process_lifecycle(cwd: &std::path::Path) {
    let state_dir = tempfile::tempdir().expect("isolated session state");
    let agent_dir = tempfile::tempdir().expect("isolated agent config");
    let _state_env = ProcessEnvironment::set(
        pi_coding_agent::config::env_state_dir(),
        &state_dir.path().display().to_string(),
    );
    let _agent_env = ProcessEnvironment::set(
        pi_coding_agent::config::env_agent_dir(),
        &agent_dir.path().display().to_string(),
    );
    let answer_capture = tempfile::NamedTempFile::new().expect("answer capture path");
    let _answer_capture_env = ProcessEnvironment::set(
        "PI_SERVER_WORKER_ANSWER_CAPTURE",
        &answer_capture.path().display().to_string(),
    );
    let session_id = JsString::from("dispatch-session");
    let session_dir = state_dir.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("create session directory");
    let session_path = session_dir.join("dispatch-session.jsonl");
    std::fs::write(
        &session_path,
        "{\"type\":\"session\",\"version\":3,\"id\":\"dispatch-session\"}\n",
    )
    .expect("write session fixture");
    let _session_file_env = ProcessEnvironment::set(
        "PI_SERVER_WORKER_TEST_SESSION_FILE",
        &session_path.display().to_string(),
    );
    let metadata = WritableSessionMetadata {
        session_path: session_path.display().to_string().into(),
        id: session_id.clone(),
        cwd: cwd.display().to_string().into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: Some(false),
        is_subagent: Some(false),
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-11-27T12:00:00.000Z".into(),
        modified_at: "2026-11-27T12:00:00.000Z".into(),
        message_count: 1,
        first_message: "process fixture".into(),
    };
    write_session_metadata(get_control_db_path(state_dir.path().display().to_string()), &metadata)
        .expect("write session metadata");
    let workers = Arc::new(Mutex::new(IndexMap::new()));
    let sent = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let sent_copy = Arc::clone(&sent);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| sent_copy.lock().expect("client output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
    }));
    let state = ServerState {
        workers: Arc::clone(&workers),
        server_instance_id: "lifecycle-server".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
    };
    handle_command(
        frame([
            ("id", JsValue::String("start-1".into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd.display().to_string().into())),
            ("name", JsValue::String("dispatch-worker".into())),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let started = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("start response");
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    let worker = workers
        .lock()
        .expect("workers lock")
        .get(&session_id)
        .cloned()
        .expect("registered session worker");
    let runtime_id = worker.lock().expect("worker state lock").runtime_instance_id.clone();

    handle_command(
        frame([
            ("id", JsValue::String("attach-1".into())),
            ("type", JsValue::String("attach_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("mode", JsValue::String("control".into())),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let attached = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("attach response");
    assert_eq!(attached.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        attached
            .get("data")
            .and_then(|data| data.get("runtimeInstanceId"))
            .and_then(JsValue::as_string),
        Some(&runtime_id)
    );
    assert!(
        attached
            .get("data")
            .and_then(|data| data.get("snapshot"))
            .and_then(|snapshot| snapshot.get("get_agents"))
            .is_some()
    );

    worker.lock().expect("worker state lock").direct_questions.insert(
        "question-1".into(),
        DirectQuestion {
            dialog_id: "dialog-1".into(),
            tool_call_id: "tool-1".into(),
            blocking: true,
            created_at: "2026-11-27T12:00:00.000Z".into(),
            questions: JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
        },
    );
    handle_command(
        frame([
            ("id", JsValue::String("answer-1".into())),
            ("type", JsValue::String("answer_question".into())),
            ("questionId", JsValue::String("question-1".into())),
            ("answers", JsValue::object([("Name", JsValue::String("Alice".into()))])),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let answer = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("answer response");
    assert_eq!(answer.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        answer
            .get("data")
            .and_then(|data| data.get("delivery"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("accepted"))
    );
    assert!(worker.lock().expect("worker state lock").direct_questions.is_empty());
    assert!(
        worker
            .lock()
            .expect("worker state lock")
            .answered_direct_questions
            .contains_key("question-1")
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if std::fs::metadata(answer_capture.path()).is_ok_and(|metadata| metadata.len() > 0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("worker receives the direct answer over stdin");
    let delivered = parse_lossless(std::fs::read_to_string(answer_capture.path()).expect("read answer capture"))
        .expect("answer line is valid JSON");
    assert_eq!(
        delivered.get("type").and_then(JsValue::as_string),
        Some(&JsString::from("extension_ui_response"))
    );
    assert_eq!(
        delivered.get("id").and_then(JsValue::as_string),
        Some(&JsString::from("dialog-1"))
    );
    assert_eq!(
        delivered
            .get("answers")
            .and_then(|answers| answers.get("Name"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Alice"))
    );

    handle_command(
        frame([
            ("id", JsValue::String("rpc-1".into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String("get_agents".into()))]),
            ),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let rpc = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("RPC response");
    assert_eq!(rpc.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        rpc.get("id").and_then(JsValue::as_string),
        Some(&JsString::from("rpc-1"))
    );
    assert_eq!(
        rpc.get("data")
            .and_then(|data| data.get("response"))
            .and_then(|response| response.get("command"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("get_agents"))
    );

    verify_observer_rpc_policy(&state, &session_id, &runtime_id).await;

    release_client(&client, &workers);
    assert!(
        client
            .lock()
            .expect("client lock")
            .attachments
            .lock()
            .expect("attachments lock")
            .is_empty()
    );
    assert!(worker.lock().expect("worker state lock").clients.is_empty());
    assert_eq!(
        rpc_command(&worker, command("get_state"))
            .await
            .expect("release keeps worker alive")
            .get("success")
            .and_then(JsValue::as_bool),
        Some(true)
    );

    handle_command(
        frame([
            ("id", JsValue::String("rpc-2".into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String("get_agents".into()))]),
            ),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let released = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("released response");
    assert_eq!(released.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        released
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("not_attached"))
    );

    handle_command(
        frame([
            ("id", JsValue::String("stop-1".into())),
            ("type", JsValue::String("stop_session".into())),
            ("sessionId", JsValue::String(session_id)),
            ("runtimeInstanceId", JsValue::String(runtime_id)),
        ]),
        Arc::clone(&client),
        &state,
    )
    .await;
    let stopped = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("stop response");
    assert_eq!(stopped.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        stopped
            .get("data")
            .and_then(|data| data.get("session"))
            .and_then(|session| session.get("status"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("ended"))
    );
    assert!(!workers.lock().expect("workers lock").contains_key("dispatch-session"));
}

fn recording_client() -> (Arc<Mutex<Client>>, Arc<Mutex<Vec<JsValue>>>) {
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| output_sink.lock().expect("client output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
    }));
    (client, output)
}

fn last_sent_frame(output: &Arc<Mutex<Vec<JsValue>>>, context: &str) -> JsValue {
    output
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .unwrap_or_else(|| panic!("{context}"))
}

async fn attach_observer(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    output: &Arc<Mutex<Vec<JsValue>>>,
    session_id: &JsString,
) {
    handle_command(
        frame([
            ("id", JsValue::String("observer-attach".into())),
            ("type", JsValue::String("attach_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("mode", JsValue::String("observe".into())),
        ]),
        Arc::clone(client),
        state,
    )
    .await;
    let response = last_sent_frame(output, "observer attach response");
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
}

async fn send_session_rpc(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    output: &Arc<Mutex<Vec<JsValue>>>,
    session_id: &JsString,
    runtime_id: &JsString,
    request_id: &str,
    command_type: &str,
) -> JsValue {
    handle_command(
        frame([
            ("id", JsValue::String(request_id.into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String(command_type.into()))]),
            ),
        ]),
        Arc::clone(client),
        state,
    )
    .await;
    last_sent_frame(output, "session RPC response")
}

async fn verify_observer_rpc_policy(state: &ServerState, session_id: &JsString, runtime_id: &JsString) {
    let (client, output) = recording_client();
    attach_observer(state, &client, &output, session_id).await;
    let read = send_session_rpc(
        state,
        &client,
        &output,
        session_id,
        runtime_id,
        "observer-read",
        "get_state",
    )
    .await;
    assert_eq!(read.get("success").and_then(JsValue::as_bool), Some(true));
    assert_eq!(
        read.get("id").and_then(JsValue::as_string),
        Some(&JsString::from("observer-read"))
    );

    let write = send_session_rpc(
        state,
        &client,
        &output,
        session_id,
        runtime_id,
        "observer-write",
        "set_model",
    )
    .await;
    assert_eq!(write.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        write
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("read_only"))
    );
    release_client(&client, &state.workers);
}

fn frame(entries: impl IntoIterator<Item = (&'static str, JsValue)>) -> JsObject {
    match JsValue::object(entries) {
        JsValue::Object(object) => object,
        _ => unreachable!(),
    }
}

struct ProcessEnvironment {
    name: String,
    previous: Option<String>,
}

impl ProcessEnvironment {
    fn set(name: impl Into<String>, value: &str) -> Self {
        let name = name.into();
        let previous = pi_js_compat::process_env::get(&name);
        pi_js_compat::process_env::set(&name, value);
        Self { name, previous }
    }
}

impl Drop for ProcessEnvironment {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => pi_js_compat::process_env::set(&self.name, value),
            None => pi_js_compat::process_env::remove(&self.name),
        }
    }
}

fn run_worker() {
    let arguments = std::env::args().collect::<Vec<_>>();
    let resume_path = argument_value(&arguments, "--session");
    let name = argument_value(&arguments, "--name");
    let cwd = std::env::current_dir().expect("worker current directory");
    let test_env = std::env::var("PI_SERVER_WORKER_TEST_VALUE").unwrap_or_default();
    let session_file = std::env::var("PI_SERVER_WORKER_TEST_SESSION_FILE")
        .unwrap_or_else(|_| "/sessions/dispatch-session.jsonl".to_owned());
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("read worker request");
        let request = parse_lossless(line).expect("worker request is JSON");
        if request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("extension_ui_response"))
            && let Ok(path) = std::env::var("PI_SERVER_WORKER_ANSWER_CAPTURE")
        {
            std::fs::write(path, stringify_lossless(&request)).expect("capture direct answer frame");
        }
        if request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("stderr")) {
            let mut stderr = std::io::stderr();
            stderr
                .write_all("💥".repeat(10_000).as_bytes())
                .expect("write worker stderr");
            stderr.flush().expect("flush worker stderr");
        }
        let response = JsValue::object([
            ("type", JsValue::String("response".into())),
            ("id", request.get("id").cloned().unwrap_or(JsValue::Null)),
            (
                "command",
                request
                    .get("type")
                    .cloned()
                    .unwrap_or_else(|| JsValue::String("undefined".into())),
            ),
            ("success", JsValue::Bool(true)),
            (
                "data",
                JsValue::object([
                    ("cwd", JsValue::String(cwd.display().to_string().into())),
                    (
                        "resumePath",
                        resume_path
                            .as_ref()
                            .map(|value| JsValue::String(value.clone().into()))
                            .unwrap_or(JsValue::Null),
                    ),
                    (
                        "name",
                        name.as_ref()
                            .map(|value| JsValue::String(value.clone().into()))
                            .unwrap_or(JsValue::Null),
                    ),
                    ("sessionId", JsValue::String("dispatch-session".into())),
                    ("sessionFile", JsValue::String(session_file.clone().into())),
                    ("testEnv", JsValue::String(test_env.clone().into())),
                    ("request", request),
                ]),
            ),
        ]);
        writeln!(std::io::stdout(), "{}", stringify_lossless(&response)).expect("write worker response");
        std::io::stdout().flush().expect("flush worker response");
    }
}

fn argument_value(arguments: &[String], flag: &str) -> Option<String> {
    arguments
        .iter()
        .position(|argument| argument == flag)
        .and_then(|index| arguments.get(index + 1))
        .cloned()
}
