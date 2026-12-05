#[path = "support/archive_list.rs"]
mod archive_list;
#[path = "support/executable_script.rs"]
mod executable_script;
#[path = "support/oracle.rs"]
mod oracle;

use pi_js_compat::js_json::JsValueParts;
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{
    AnsweredDirectQuestion, Attachment, AttachmentMode, Client, DirectQuestion, RevisionCounters, ServerState,
    SessionTurn, Worker,
};
use pi_coding_agent::cli::server_command_handlers::handle_command;
use pi_coding_agent::cli::server_hub::ServerHub;
use pi_coding_agent::cli::server_hub_requests::HubRequest;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, RuntimeMailboxAddress, SupervisorReplyRoute, SupervisorRequestKind,
    WritableSessionMetadata, claim_next_supervisor_request, complete_supervisor_request, get_control_db_path,
    post_supervisor_request, read_session_metadata, register_runtime_mailbox_listener, write_session_metadata,
};
use pi_coding_agent::utils::iso_time::{format_iso_millis, now_iso_string};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Copy)]
enum WorkerSetup {
    DirectQuestion,
    DirectQuestionAnswered,
    Observer,
    Control,
    ManagedRunning,
    ControlConflict,
}

static SERVER_ENVIRONMENT_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

#[tokio::test]
async fn restore_keeps_a_session_already_reserved_by_a_client() {
    use pi_coding_agent::cli::server_command_handlers::restore_owned_sessions;
    use pi_coding_agent::cli::server_restore::{owned_sessions_path, read_owned_sessions, remember_owned_session};
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let agent = directory.path().join("agent");
    let state_root = directory.path().join("state");
    std::fs::create_dir(&agent).unwrap();
    std::fs::create_dir(&state_root).unwrap();
    let _environment = EnvironmentGuard::new(&[
        (pi_coding_agent::config::env_agent_dir(), agent.display().to_string()),
        (
            pi_coding_agent::config::env_state_dir(),
            state_root.display().to_string(),
        ),
    ]);
    let path = owned_sessions_path().unwrap();
    remember_owned_session(&path, &"s1".into(), &"/tmp".into()).unwrap();
    remember_owned_session(&path, &"missing".into(), &"/tmp".into()).unwrap();
    let worker = Arc::new(Mutex::new(worker_state(WorkerSetup::Control)));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::from([("s1".into(), worker.clone())]))),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    restore_owned_sessions(&state).await.unwrap();
    assert!(Arc::ptr_eq(state.workers.lock().unwrap().get("s1").unwrap(), &worker));
    let saved = read_owned_sessions(&path).unwrap();
    assert_eq!(
        JsValue::Array(saved.into_iter().map(JsValue::Object).collect()),
        json!([{"sessionId":"s1","cwd":"/tmp"}]).into()
    );
}

#[tokio::test]
async fn dispatch_and_question_errors_match_the_frozen_command_handler() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    seed_ended_session(source_state.path(), "saved-ended");
    seed_ended_session(native_state.path(), "saved-ended");
    let non_directory_cwd = native_state.path().join("not-a-directory");
    std::fs::write(&non_directory_cwd, "file").expect("create non-directory cwd");
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut requests = question_and_session_error_requests(native_state.path());
    requests.extend(attachment_and_rpc_error_requests(&non_directory_cwd));
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    for request in requests {
        let expected = source_request(&mut source, &request);
        let setup = match request.get("worker") {
            Some(worker) if worker.get("answeredDirectQuestion").and_then(Value::as_bool) == Some(true) => {
                Some(WorkerSetup::DirectQuestionAnswered)
            }
            Some(worker) if worker.get("controlConflict").and_then(Value::as_bool) == Some(true) => {
                Some(WorkerSetup::ControlConflict)
            }
            Some(worker) if worker.get("sessionPath").is_some() => Some(WorkerSetup::ManagedRunning),
            Some(worker) if worker.get("directQuestion").and_then(Value::as_bool) == Some(true) => {
                Some(WorkerSetup::DirectQuestion)
            }
            Some(worker) if worker.get("attachmentMode").and_then(Value::as_str) == Some("observe") => {
                Some(WorkerSetup::Observer)
            }
            Some(worker) if worker.get("attachmentMode").and_then(Value::as_str) == Some("control") => {
                Some(WorkerSetup::Control)
            }
            Some(_) => Some(WorkerSetup::ManagedRunning),
            None => None,
        };
        let actual = run_command(request["frame"].clone(), setup).await;
        let expected = expected.get("result").expect("oracle result");
        assert_eq!(actual, stringify_lossless(expected), "frozen request: {request}");
    }
}

fn question_and_session_error_requests(native_state: &std::path::Path) -> Vec<Value> {
    vec![
        json!({"id":1,"frame":{"id":"u-1","type":"mystery"}}),
        json!({"id":2,"frame":{"id":7,"type":"hello","version":2}}),
        json!({
            "id":3,
            "frame":{"id":"q-1","type":"answer_question","questionId":"q1","answers":{}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","directQuestion":true,"stdinWritable":false}
        }),
        json!({
            "id":4,
            "frame":{"id":"rpc-1","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"set_model"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":5,
            "frame":{"id":"q-2","type":"answer_question","questionId":"q1","answers":{"Name":42}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","directQuestion":true,"stdinWritable":true}
        }),
        json!({"id":6,"frame":{"id":"q-3","type":"answer_question","questionId":7,"answers":{"Name":"Alice"}}}),
        json!({
            "id":7,
            "frame":{"id":"q-4","type":"answer_question","questionId":"q1","answers":{"Name":"Alice"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","answeredDirectQuestion":true,"answeredAnswers":{"Name":"Alice"}}
        }),
        json!({
            "id":8,
            "frame":{"id":"q-5","type":"answer_question","questionId":"q1","answers":{"Name":"Bob"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","answeredDirectQuestion":true,"answeredAnswers":{"Name":"Alice"}}
        }),
        json!({"id":9,"frame":{"id":"q-6","type":"answer_question","questionId":"q1","answers":[]}}),
        json!({"id":10,"frame":{"id":"start-1","type":"start_session"}}),
        json!({
            "id":11,
            "frame":{"id":"start-2","type":"start_session","cwd":format!("{}/missing", native_state.display())}
        }),
        json!({"id":12,"frame":{"id":"start-3","type":"start_session","cwd":"/tmp","resumeSessionId":7}}),
        json!({
            "id":13,
            "frame":{"id":"start-4","type":"start_session","cwd":"/tmp","resumeSessionId":"s1"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1"}
        }),
        json!({"id":14,"frame":{"id":"stop-1","type":"stop_session","sessionId":"absent-session"}}),
        json!({
            "id":15,
            "frame":{"id":"stop-2","type":"stop_session","sessionId":"s1","runtimeInstanceId":"wrong-runtime"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1"}
        }),
        json!({"id":16,"frame":{"id":"delete-1","type":"delete_session","sessionId":"absent-session"}}),
        json!({
            "id":17,
            "frame":{"id":"delete-2","type":"delete_session","sessionId":"s1"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","sessionPath":"/tmp/server-managed-session.jsonl"}
        }),
    ]
}

fn attachment_and_rpc_error_requests(non_directory_cwd: &std::path::Path) -> Vec<Value> {
    vec![
        json!({
            "id":18,
            "frame":{"id":"attach-1","type":"attach_session","sessionId":"s1","mode":"invalid"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1"}
        }),
        json!({
            "id":19,
            "frame":{"id":"attach-2","type":"attach_session","sessionId":"s1","mode":"control"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","controlConflict":true}
        }),
        json!({"id":20,"frame":{"id":"detach-1","type":"detach_session","sessionId":"s1"}}),
        json!({
            "id":34,
            "frame":{"id":"detach-2","type":"detach_session","sessionId":"s1"},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"control"}
        }),
        json!({"id":21,"frame":{"id":"rpc-2","type":"session_rpc"}}),
        json!({
            "id":22,
            "frame":{"id":"rpc-3","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"get_state"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1"}
        }),
        json!({
            "id":23,
            "frame":{"id":"rpc-4","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"wrong-runtime","command":{"type":"get_state"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":24,
            "frame":{"id":"rpc-5","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"fork"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":31,
            "frame":{"id":"rpc-new-session","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"new_session"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":32,
            "frame":{"id":"rpc-switch-session","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"switch_session"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":33,
            "frame":{"id":"rpc-clone","type":"session_rpc","sessionId":"s1","runtimeInstanceId":"runtime-1","command":{"type":"clone"}},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","attachmentMode":"observe"}
        }),
        json!({
            "id":25,
            "frame":{"id":"start-5","type":"start_session","cwd":"/tmp","resumeSessionId":"absent-session"}
        }),
        json!({"id":26,"frame":{"id":"attach-3","type":"attach_session","sessionId":"absent-session","mode":"observe"}}),
        json!({"id":27,"frame":{"id":"start-empty-cwd","type":"start_session","cwd":""}}),
        json!({
            "id":28,
            "frame":{"id":"start-file-cwd","type":"start_session","cwd":non_directory_cwd.display().to_string()}
        }),
        json!({
            "id":29,
            "frame":{"id":"attach-ended","type":"attach_session","sessionId":"saved-ended","mode":"observe"}
        }),
        json!({
            "id":35,
            "frame":{"id":"start-parent-invalid","type":"start_session","cwd":"/tmp","parent":{"hostId":"hub/id","sessionId":"parent","agentId":"child"}}
        }),
        json!({
            "id":36,
            "frame":{"id":"start-parent-resume","type":"start_session","cwd":"/tmp","resumeSessionId":"saved-ended","parent":{"hostId":"hub-id","sessionId":"parent","agentId":"child"}}
        }),
        json!({"id":30,"frame":{"id":"machines-local","type":"list_machines"}}),
    ]
}

#[tokio::test]
async fn parity_rpc_reports_missing_attachment_before_stale_runtime() {
    let response = run_command(
        json!({
            "id":"rpc-reconnect","type":"session_rpc","sessionId":"s1",
            "runtimeInstanceId":"previous-runtime","command":{"type":"get_state"}
        }),
        Some(WorkerSetup::ManagedRunning),
    )
    .await;
    assert_eq!(
        response,
        r#"{"responses":[{"type":"response","id":"rpc-reconnect","command":"session_rpc","success":false,"error":{"code":"not_attached","message":"Attach to the session first"}}],"writes":[]}"#
    );
}

#[tokio::test]
async fn parity_rename_reports_where_to_rename_a_live_terminal_session() {
    let state = tempfile::tempdir().expect("session state directory");
    let agent = tempfile::tempdir().expect("agent settings directory");
    let session_id = "live-terminal";
    seed_ended_session(state.path(), session_id);
    let database = get_control_db_path(state.path().display().to_string());
    let session_path = state.path().join("sessions/live-terminal.jsonl");
    register_runtime_mailbox_listener(
        database,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id.into(),
        },
        std::process::id(),
        Some(&JsString::from(session_path.display().to_string())),
        Default::default(),
    )
    .expect("register a live external session");
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            state.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            agent.path().display().to_string(),
        ),
    ]);
    let response = run_command(
        json!({"id":"rename-live","type":"rename_session","sessionId":session_id,"name":"New title"}),
        None,
    )
    .await;
    assert_eq!(
        response,
        r#"{"responses":[{"type":"response","id":"rename-live","command":"rename_session","success":false,"error":{"code":"running","message":"The session runs in a terminal: rename it there"}}],"writes":[]}"#
    );
}

#[tokio::test]
async fn session_rpc_extension_ui_response_matches_frozen_worker_line() {
    let session_id = JsString::from("s1");
    let runtime_id = JsString::from("runtime-1");
    let frame = JsValue::object([
        ("id", JsValue::String("rpc-ui-response".into())),
        ("type", JsValue::String("session_rpc".into())),
        ("sessionId", JsValue::String(session_id.clone())),
        ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        (
            "command",
            JsValue::object([
                ("type", JsValue::String("extension_ui_response".into())),
                ("id", JsValue::String("dialog-1".into())),
                ("answers", JsValue::object([("Name", JsValue::String("yes".into()))])),
            ]),
        ),
    ]);
    let mut source = oracle::TsOracle::spawn(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
    );
    let expected = source.request(&JsValue::object([
        ("id", JsValue::Number(1.0)),
        ("frame", frame.clone()),
        (
            "worker",
            JsValue::object([
                ("sessionId", JsValue::String(session_id.clone())),
                ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
                ("attachmentMode", JsValue::String("control".into())),
                ("directQuestion", JsValue::Bool(true)),
                ("directQuestionKey", JsValue::String("s1:dialog-1".into())),
                ("captureQuestions", JsValue::Bool(true)),
            ]),
        ),
    ]));
    let expected_result = expected.get("result").expect("frozen result");
    let expected_response = expected_result
        .get("responses")
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen response");
    let expected_write = expected_result
        .get("writes")
        .and_then(JsValue::as_array)
        .and_then(|writes| writes.first())
        .and_then(JsValue::as_string)
        .expect("frozen worker line")
        .to_utf8_lossy();

    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("start line-capturing worker");
    let stdin = child.stdin.take().expect("worker stdin");
    let stdout = child.stdout.take().expect("worker stdout");
    let (worker, client, responses) = line_capture_worker(stdin, &session_id, &runtime_id);
    let workers = Arc::new(Mutex::new(IndexMap::from([(session_id.clone(), Arc::clone(&worker))])));
    let published = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&published);
    let state = ServerState {
        workers: Arc::clone(&workers),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    let JsValueParts::Object(frame) = frame.into_parts() else {
        unreachable!();
    };
    handle_command(frame, Arc::clone(&client), &state).await;
    let response = responses
        .lock()
        .expect("response lock")
        .first()
        .cloned()
        .expect("native response");
    assert_eq!(stringify_lossless(&response), stringify_lossless(expected_response));
    assert!(worker.lock().unwrap().direct_questions.is_empty());
    assert_eq!(expected_result["pendingQuestions"], JsValue::Array(vec![]));
    assert_eq!(published.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(expected_result["publishCount"], JsValue::Number(1.0));

    let mut stdout = BufReader::new(stdout);
    assert_worker_ui_response_line(&mut stdout, &expected_write).await;
    worker.lock().expect("worker lock").stdin.take();
    drop(state);
    drop(workers);
    drop(worker);
    drop(client);
    let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .expect("line-capturing worker exits")
        .expect("line-capturing worker is readable");
    assert!(status.success());
}

async fn assert_worker_ui_response_line(stdout: &mut BufReader<tokio::process::ChildStdout>, expected_write: &str) {
    let mut written_line = String::new();
    let bytes = tokio::time::timeout(Duration::from_secs(2), stdout.read_line(&mut written_line))
        .await
        .expect("fake worker receives extension UI response")
        .expect("fake worker line is readable");
    assert_ne!(bytes, 0, "fake worker stdout stays open");
    assert_eq!(written_line, expected_write);
}

fn line_capture_worker(
    stdin: tokio::process::ChildStdin,
    session_id: &JsString,
    runtime_id: &JsString,
) -> (
    pi_coding_agent::cli::server_command::SharedWorker,
    pi_coding_agent::cli::server_command::SharedClient,
    Arc<Mutex<Vec<JsValue>>>,
) {
    let worker = Arc::new(Mutex::new(Worker {
        child: None,
        stdin: Some(Arc::new(AsyncMutex::new(stdin))),
        session_id: session_id.clone(),
        session_path: None,
        cwd: "/tmp".into(),
        name: None,
        runtime_instance_id: runtime_id.clone(),
        turn: fixture_idle_turn(),
        sequence: 0,
        request_number: 0,
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
    }));
    let responses = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let response_sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |response| response_sink.lock().expect("response lock").push(response)),
        attachments: Mutex::new(IndexMap::from([(
            session_id.clone(),
            Attachment {
                mode: AttachmentMode::Control,
                buffering: false,
                events: Vec::new(),
            },
        )])),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    {
        let mut worker = worker.lock().unwrap();
        worker.clients.push(Arc::clone(&client));
        pi_coding_agent::cli::server_worker::parse_worker_line(
            &mut worker,
            r#"{"type":"extension_ui_request","method":"questions","id":"dialog-1","toolCallId":"tool-1","blocking":true,"questions":[{"question":"Name"}]}"#,
        );
    }
    responses.lock().unwrap().clear();
    (worker, client, responses)
}

#[tokio::test]
async fn missing_escalated_questions_match_frozen_handler_errors() {
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    for (case, settings, expected) in [
        (
            "local-missing",
            r#"{"supervisor":{"sessionId":"supervisor-local"}}"#,
            "Question not found",
        ),
        (
            "remote-store",
            r#"{"supervisor":{"host":"remote-host"}}"#,
            "Question not found on this host; the question store is on remote-host",
        ),
    ] {
        let source_state = tempfile::tempdir().expect("source state directory");
        let source_agent = tempfile::tempdir().expect("source agent directory");
        let native_state = tempfile::tempdir().expect("native state directory");
        let native_agent = tempfile::tempdir().expect("native agent directory");
        std::fs::write(source_agent.path().join("settings.json"), settings).expect("write source settings");
        std::fs::write(native_agent.path().join("settings.json"), settings).expect("write native settings");
        let state_env_name = pi_coding_agent::config::env_state_dir();
        let agent_env_name = pi_coding_agent::config::env_agent_dir();
        let source_env = [
            (
                state_env_name.as_str(),
                OsString::from(source_state.path().display().to_string()),
            ),
            (
                agent_env_name.as_str(),
                OsString::from(source_agent.path().display().to_string()),
            ),
        ];
        let native_env = [
            (state_env_name.clone(), native_state.path().display().to_string()),
            (agent_env_name.clone(), native_agent.path().display().to_string()),
        ];
        let _environment = EnvironmentGuard::new(&native_env);
        let mut source = oracle::TsOracle::spawn_with_environment(
            "server-command-oracle.ts",
            "packages/coding-agent/src/cli/server-command.ts",
            &source_env,
        );
        let frame = json!({
            "id":format!("missing-{case}"),
            "type":"answer_question",
            "questionId":"a404",
            "answers":{"Name":"Alice"}
        });
        let expected_result = source_request(&mut source, &json!({"id":1,"frame":frame}));
        let expected_result = expected_result.get("result").expect("oracle result");
        let actual_result = run_command(frame.clone(), None).await;
        assert_eq!(actual_result, stringify_lossless(expected_result), "{case}: {frame}");
        let response = parse_lossless(&actual_result).expect("response parses");
        let frames = response
            .get("responses")
            .and_then(JsValue::as_array)
            .expect("response frames");
        let error = frames
            .first()
            .and_then(|frame| frame.get("error"))
            .expect("command error");
        let message = error.get("message").and_then(JsValue::as_string);
        assert_eq!(message, Some(&JsString::from(expected)));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn failed_direct_answer_write_keeps_the_question_pending() {
    let temp = tempfile::tempdir().expect("create pipe marker directory");
    let marker = temp.path().join("stdin-closed");
    let script = "exec 0<&-; printf ready > \"$1\"; sleep 30";
    let mut child = tokio::process::Command::new("sh")
        .args(["-c", script, "sh"])
        .arg(&marker)
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn worker with closed stdin");
    let stdin = child.stdin.take().expect("worker stdin pipe");
    tokio::time::timeout(Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worker closed stdin");

    let worker = Arc::new(Mutex::new(Worker {
        child: None,
        stdin: Some(Arc::new(AsyncMutex::new(stdin))),
        session_id: "s1".into(),
        session_path: None,
        cwd: "/tmp".into(),
        name: None,
        runtime_instance_id: "runtime-1".into(),
        turn: fixture_idle_turn(),
        sequence: 0,
        request_number: 0,
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::from([(
            JsString::from("q1"),
            DirectQuestion {
                dialog_id: "dialog-1".into(),
                tool_call_id: "tool-1".into(),
                blocking: true,
                created_at: now_iso_string().into(),
                questions: JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
                supervisor_review: false,
                supervisor_escalated: false,
            },
        )]),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
    }));
    let workers = Arc::new(Mutex::new(IndexMap::from([("s1".into(), Arc::clone(&worker))])));
    let responses = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let response_sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| response_sink.lock().expect("response lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let state = ServerState {
        workers,
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };

    handle_command(
        parse_frame(json!({
            "id":"answer-failure",
            "type":"answer_question",
            "questionId":"q1",
            "answers":{"Name":"Alice"}
        })),
        client,
        &state,
    )
    .await;

    let worker = worker.lock().expect("worker state lock");
    assert!(worker.direct_questions.contains_key("q1"));
    assert!(!worker.answered_direct_questions.contains_key("q1"));
    let response = responses
        .lock()
        .expect("response lock")
        .last()
        .cloned()
        .expect("write failure response");
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        response
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("server_error"))
    );
}

#[tokio::test]
async fn remote_dispatch_forwards_only_when_the_spoke_is_online() {
    let source_frame = json!({"id":"sessions","type":"list_sessions","hostId":"spoke-host"});
    let mut command_source = oracle::TsOracle::spawn(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
    );
    assert_frozen_remote_forwarding(&mut command_source, &source_frame);
    let mut hub_source = oracle::TsOracle::spawn("server-hub-oracle.ts", "packages/coding-agent/src/cli/server-hub.ts");
    let hub_request =
        parse_lossless(json!({"id":1,"operation":"listResponses"}).to_string()).expect("hub oracle request parses");
    let hub_expected: JsValue = hub_source.request(&hub_request);
    let frozen_forwarded = hub_expected
        .get("result")
        .and_then(|result| result.get("forwarded"))
        .and_then(JsValue::as_array)
        .and_then(|frames| frames.first())
        .expect("source hub forwards the sessions request");

    let sent_to_spoke = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let spoke_sink = Arc::clone(&sent_to_spoke);
    let mut hub = ServerHub::new("hub-host".into());
    let link = hub
        .register(
            "spoke-host".into(),
            "spoke-instance".into(),
            Arc::new(move |frame| spoke_sink.lock().expect("spoke output lock").push(frame)),
            None,
        )
        .expect("spoke registers");
    let hub_client = hub.add_client(Arc::new(|_| {}));
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_copy = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| output_copy.lock().expect("client output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: Some(hub_client),
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::new())),
        server_instance_id: "hub-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(Some(hub)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };

    handle_command(parse_frame(source_frame), Arc::clone(&client), &state).await;
    let actual_forwarded = sent_to_spoke
        .lock()
        .expect("spoke output lock")
        .last()
        .cloned()
        .expect("forwarded sessions request");
    assert_eq!(
        stringify_lossless(&actual_forwarded),
        stringify_lossless(frozen_forwarded)
    );
    assert_eq!(
        sent_to_spoke
            .lock()
            .expect("spoke output lock")
            .last()
            .and_then(|frame| frame.get("type"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("list_sessions"))
    );
    assert!(
        client
            .lock()
            .expect("client lock")
            .subscriptions
            .lock()
            .expect("subscriptions lock")
            .contains(&pi_coding_agent::cli::server_command::Subscription::Sessions)
    );

    state
        .hub
        .lock()
        .expect("server hub lock")
        .as_mut()
        .expect("hub state")
        .disconnect(&link);
    client
        .lock()
        .expect("client lock")
        .subscriptions
        .lock()
        .expect("subscriptions lock")
        .clear();
    assert_offline_dispatch(&mut command_source, &client, &state, &output).await;
}

fn assert_frozen_remote_forwarding(command_source: &mut oracle::TsOracle, source_frame: &Value) {
    let command_expected = source_request(
        command_source,
        &json!({
            "id":1,
            "frame":source_frame,
            "hub":{"hostId":"hub-host","onlineHost":"spoke-host","hasClient":true,"captureForwarding":true,"sessions":[]}
        }),
    );
    let command_result = command_expected.get("result").expect("command oracle result");
    let source_forwarded = command_result
        .get("forwarded")
        .and_then(JsValue::as_array)
        .and_then(|frames| frames.first())
        .expect("source command forwards the remote frame");
    let source_frame_value =
        parse_lossless(json!({"id":"sessions","type":"list_sessions","hostId":"spoke-host"}).to_string())
            .expect("source frame parses");
    assert_eq!(
        stringify_lossless(source_forwarded),
        stringify_lossless(&source_frame_value)
    );
    assert_eq!(
        command_result
            .get("subscriptions")
            .and_then(JsValue::as_array)
            .and_then(|subscriptions| subscriptions.first())
            .and_then(JsValue::as_string),
        Some(&JsString::from("sessions"))
    );
}

async fn assert_offline_dispatch(
    command_source: &mut oracle::TsOracle,
    client: &pi_coding_agent::cli::server_command::SharedClient,
    state: &ServerState,
    output: &Mutex<Vec<JsValue>>,
) {
    let offline_frame = json!({"id":"questions","type":"list_questions","hostId":"spoke-host"});
    let offline_expected = source_request(
        command_source,
        &json!({
            "id":2,
            "frame":offline_frame,
            "hub":{"hostId":"hub-host","onlineHost":"other-host","hasClient":true,"captureForwarding":true,"sessions":[]}
        }),
    );
    let offline_result = offline_expected.get("result").expect("offline command oracle result");
    let frozen_offline_response = offline_result
        .get("responses")
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("source command returns offline response");
    assert!(
        offline_result
            .get("subscriptions")
            .and_then(JsValue::as_array)
            .is_some_and(|subscriptions| subscriptions.is_empty())
    );
    let frame = parse_lossless(offline_frame.to_string()).expect("remote frame parses");
    let JsValueParts::Object(frame) = frame.into_parts() else {
        panic!("frame is an object")
    };
    handle_command(frame, Arc::clone(client), state).await;
    let response = output
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("offline response");
    assert_eq!(
        stringify_lossless(&response),
        stringify_lossless(frozen_offline_response)
    );
    assert_eq!(
        response
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("machine_offline"))
    );
    assert!(
        !client
            .lock()
            .expect("client lock")
            .subscriptions
            .lock()
            .expect("subscriptions lock")
            .contains(&pi_coding_agent::cli::server_command::Subscription::Questions)
    );
}

#[tokio::test]
async fn list_sessions_combines_local_and_cached_spoke_sessions() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    seed_ended_session(source_state.path(), "local-session");
    seed_ended_session(native_state.path(), "local-session");

    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let remote_session_value = json!({"sessionId":"spoke-session","status":"ended"});
    let frame = json!({"id":"list-mixed","type":"list_sessions"});
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let expected = source_request(
        &mut source,
        &json!({
            "id":1,
            "frame":frame.clone(),
            "hub":{"hostId":"hub-host","spokeHostId":"spoke-host","sessions":[remote_session_value.clone()]}
        }),
    );

    let hub = cached_spoke_hub(&remote_session_value);
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |response| output_sink.lock().expect("client output lock").push(response)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::new())),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters {
            sessions: 3,
            questions: 4,
        })),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(Some(hub)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    handle_command(parse_frame(frame), Arc::clone(&client), &state).await;

    let (actual, expected) = server_command_wires(&output, &expected, source_state.path(), native_state.path());
    assert_eq!(actual, expected);
    assert!(
        client
            .lock()
            .expect("client lock")
            .subscriptions
            .lock()
            .expect("subscriptions lock")
            .contains(&pi_coding_agent::cli::server_command::Subscription::Sessions)
    );

    assert_filtered_session_lists(
        &mut source,
        &client,
        &state,
        &output,
        source_state.path(),
        native_state.path(),
        remote_session_value,
    )
    .await;
}

async fn assert_filtered_session_lists(
    source: &mut oracle::TsOracle,
    client: &pi_coding_agent::cli::server_command::SharedClient,
    state: &ServerState,
    output: &Mutex<Vec<JsValue>>,
    source_state: &std::path::Path,
    native_state: &std::path::Path,
    remote_session_value: Value,
) {
    let local_host_frame = json!({
        "id":"list-local-host",
        "type":"list_sessions",
        "hostId":"hub-host"
    });
    let expected = source_request(
        source,
        &json!({
            "id":2,
            "frame":local_host_frame.clone(),
            "hub":{"hostId":"hub-host","spokeHostId":"spoke-host","sessions":[remote_session_value.clone()]}
        }),
    );
    output.lock().expect("output lock").clear();
    handle_command(parse_frame(local_host_frame), Arc::clone(client), state).await;
    let (actual, expected) = server_command_wires(output, &expected, source_state, native_state);
    assert_eq!(actual, expected, "local hostId excludes cached spoke sessions");

    let include_ended_frame = json!({
        "id":"list-not-ended",
        "type":"list_sessions",
        "includeEnded":false
    });
    let expected = source_request(
        source,
        &json!({
            "id":3,
            "frame":include_ended_frame.clone(),
            "hub":{"hostId":"hub-host","spokeHostId":"spoke-host","sessions":[remote_session_value]}
        }),
    );
    output.lock().expect("output lock").clear();
    handle_command(parse_frame(include_ended_frame), Arc::clone(client), state).await;
    let (actual, expected) = server_command_wires(output, &expected, source_state, native_state);
    assert_eq!(
        actual, expected,
        "includeEnded=false filters ended local and spoke sessions"
    );
}

fn cached_spoke_hub(remote_session_value: &Value) -> ServerHub {
    let remote_session = parse_lossless(remote_session_value.to_string())
        .expect("remote row parses")
        .into_object()
        .expect("remote session is an object");
    let mut hub = ServerHub::new("hub-host".into());
    let link = hub
        .register("spoke-host".into(), "spoke-instance".into(), Arc::new(|_| {}), None)
        .expect("register spoke");
    hub.accept(
        &link,
        &JsValue::object([
            ("type", JsValue::String("response".into())),
            ("id", JsValue::String("hub-1".into())),
            ("success", JsValue::Bool(true)),
            (
                "data",
                JsValue::object([("sessions", JsValue::Array(vec![JsValue::Object(remote_session)]))]),
            ),
        ]),
    );
    hub
}

fn server_command_wires(
    output: &Mutex<Vec<JsValue>>,
    expected: &JsValue,
    source_state: &std::path::Path,
    native_state: &std::path::Path,
) -> (String, String) {
    let actual = stringify_lossless(&JsValue::object([
        (
            "responses",
            JsValue::Array(output.lock().expect("client output lock").clone()),
        ),
        ("writes", JsValue::Array(Vec::new())),
    ]));
    let expected = stringify_lossless(expected.get("result").expect("oracle result"));
    let expected = expected.replace(&source_state.display().to_string(), &native_state.display().to_string());
    (actual, expected)
}

#[tokio::test]
async fn list_questions_merges_local_and_cached_spoke_summaries() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
        ("PI_SERVER_HOST_ID", OsString::from("hub-host")),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
        ("PI_SERVER_HOST_ID".to_owned(), "hub-host".to_owned()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let remote_question = json!({"questionId":"spoke-q","sessionId":"spoke-session","state":"pending"});
    let frame = json!({"id":"questions","type":"list_questions"});
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let expected = source_request(
        &mut source,
        &json!({
            "id":1,
            "frame":frame.clone(),
            "hub":{"hostId":"hub-host","spokeHostId":"spoke-host","questions":[remote_question.clone()]},
            "worker":{"sessionId":"s1","runtimeInstanceId":"runtime-1","directQuestion":true}
        }),
    );

    let mut hub = ServerHub::new("hub-host".into());
    let link = hub
        .register("spoke-host".into(), "spoke-instance".into(), Arc::new(|_| {}), None)
        .expect("register spoke");
    let remote_event = parse_lossless(
        json!({
            "type":"question_updated",
            "client":"hub",
            "question":remote_question
        })
        .to_string(),
    )
    .expect("remote question event parses");
    hub.accept(&link, &remote_event);
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |response| output_sink.lock().expect("client output lock").push(response)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::from([(
            JsString::from("s1"),
            Arc::new(Mutex::new(worker_state(WorkerSetup::DirectQuestion))),
        )]))),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters {
            sessions: 3,
            questions: 4,
        })),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(Some(hub)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    handle_command(parse_frame(frame), Arc::clone(&client), &state).await;
    let (actual, expected) = server_command_wires(&output, &expected, source_state.path(), native_state.path());
    assert_eq!(actual, expected);
    assert_questions_subscription(&client);
}

fn assert_questions_subscription(client: &Arc<Mutex<Client>>) {
    let client = client.lock().expect("client lock");
    assert!(
        client
            .subscriptions
            .lock()
            .expect("subscriptions lock")
            .contains(&pi_coding_agent::cli::server_command::Subscription::Questions)
    );
}

#[tokio::test]
async fn list_machines_returns_hub_snapshot_and_subscribes() {
    let state_dir = tempfile::tempdir().expect("state directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(state_dir.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(agent_dir.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), state_dir.path().display().to_string()),
        (agent_env_name.clone(), agent_dir.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let home =
        pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::node_os::homedir().expect("server home directory"));
    let machine_snapshot = json!([{
        "hostId":"hub-host",
        "status":"online",
        "lastSeenAt":now_iso_string(),
        "home":home,
        "load":{"cpu":13,"memory":47}
    }]);
    let frame = json!({"id":"machines","type":"list_machines"});
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let expected = source_request(
        &mut source,
        &json!({
            "id":1,
            "frame":frame.clone(),
            "hub":{"hostId":"hub-host","sessions":[],"machines":machine_snapshot,"captureForwarding":true}
        }),
    );

    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |response| output_sink.lock().expect("client output lock").push(response)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::new())),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(Some(ServerHub::new("hub-host".into()))),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    handle_command(parse_frame(frame), Arc::clone(&client), &state).await;
    let actual = stringify_lossless(&JsValue::object([
        (
            "responses",
            JsValue::Array(output.lock().expect("client output lock").clone()),
        ),
        ("writes", JsValue::Array(Vec::new())),
        ("forwarded", JsValue::Array(Vec::new())),
        (
            "subscriptions",
            JsValue::Array(vec![JsValue::String("machines".into())]),
        ),
    ]));
    let mut actual: Value = serde_json::from_str(&actual).expect("native response is JSON");
    let mut expected: Value = expected
        .get("result")
        .expect("oracle result")
        .to_serde()
        .expect("oracle response is scalar JSON");
    let actual_machine = actual["responses"][0]["data"]["machines"][0]
        .as_object_mut()
        .expect("native hub machine");
    assert_eq!(actual_machine.get("home").and_then(Value::as_str), Some(home.as_str()));
    let actual_load = actual_machine
        .get("load")
        .and_then(Value::as_object)
        .expect("native machine load");
    for field in ["cpu", "memory"] {
        let percentage = actual_load[field].as_f64().expect("load percentage");
        assert!(percentage.is_finite() && (0.0..=100.0).contains(&percentage));
        assert_eq!(percentage.fract(), 0.0);
    }
    let expected_load = expected["responses"][0]["data"]["machines"][0]["load"].clone();
    actual_machine.insert("load".into(), expected_load.clone());
    expected["responses"][0]["data"]["machines"][0]["lastSeenAt"] = Value::Null;
    actual["responses"][0]["data"]["machines"][0]["lastSeenAt"] = Value::Null;
    assert_eq!(actual, expected, "only timestamps and sampled load are volatile");
}

#[tokio::test]
async fn remote_start_tools_and_parent_sessions_match_frozen_refusal() {
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let native_env = [
        ("PI_SERVER_HOST_ID".to_owned(), "spoke-id".to_owned()),
        (agent_env.clone(), agent_dir.path().display().to_string()),
        (state_env.clone(), state_dir.path().display().to_string()),
    ];
    let source_env = [
        ("PI_SERVER_HOST_ID", OsString::from("spoke-id")),
        (agent_env.as_str(), agent_dir.path().as_os_str().to_owned()),
        (state_env.as_str(), state_dir.path().as_os_str().to_owned()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );

    for (request_id, frame, via_hub_link) in [
        (1, json!({"id":"tool","type":"start_session","toolSession":true}), true),
        (2, json!({"id":"parent","type":"start_session","parent":null}), true),
        (
            3,
            json!({"id":"local-tool","type":"start_session","toolSession":true}),
            false,
        ),
    ] {
        let expected: JsValue = source_request(
            &mut source,
            &json!({
                "id":request_id,
                "frame":frame,
                "hub":{
                    "hostId":"spoke-id",
                    "viaHubLink":via_hub_link,
                    "allowRemoteExecution":false
                }
            }),
        );
        let expected = expected
            .get("result")
            .and_then(|result| result.get("responses"))
            .and_then(JsValue::as_array)
            .and_then(|responses| responses.first())
            .expect("frozen command response")
            .clone();
        let responses = Arc::new(Mutex::new(Vec::<JsValue>::new()));
        let response_sink = Arc::clone(&responses);
        let client = Arc::new(Mutex::new(Client {
            send: Arc::new(move |response| response_sink.lock().expect("response lock").push(response)),
            attachments: Mutex::new(IndexMap::new()),
            subscriptions: Mutex::new(IndexSet::new()),
            hub_client: None,
            via_hub_link,
        }));
        let state = ServerState {
            workers: Arc::new(Mutex::new(IndexMap::new())),
            server_instance_id: "server-instance".into(),
            revisions: Arc::new(Mutex::new(RevisionCounters::default())),
            publish_updates: Arc::new(|| {}),
            hub: Mutex::new(None),
            default_worker_executable: std::env::current_exe().unwrap(),
            worker_executables: Default::default(),
            allow_remote_execution: false,
            hub_request: Mutex::new(None),
        };
        handle_command(parse_frame(frame), client, &state).await;
        let actual = responses
            .lock()
            .expect("response lock")
            .first()
            .expect("command response")
            .clone();
        assert_eq!(
            actual.to_serde().expect("response is scalar JSON"),
            expected.to_serde().unwrap()
        );
    }
}

/// One frame through the native handler on a hub-link client; returns its single response.
async fn native_hub_link_response(frame: &Value) -> Value {
    let responses = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |response| sink.lock().expect("response lock").push(response)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: true,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::new())),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: false,
        hub_request: Mutex::new(None),
    };
    handle_command(parse_frame(frame.clone()), client, &state).await;
    let responses = responses.lock().expect("response lock");
    assert_eq!(responses.len(), 1, "one response for {frame}");
    responses[0].to_serde().expect("response is scalar JSON")
}

/// Agent, state and session directories under `root`; the session directory is created.
fn move_receive_environment(root: &std::path::Path) -> [(String, std::path::PathBuf); 3] {
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    [
        (pi_coding_agent::config::env_agent_dir(), root.join("agent")),
        (pi_coding_agent::config::env_state_dir(), root.join("state")),
        (pi_coding_agent::config::env_session_dir(), root.join("sessions")),
    ]
}

fn session_dir_entries(root: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(root.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// The frozen target keeps an open transfer until commit or abort; a short commit or an
/// abort removes the temporary files. Responses are compared with transfer IDs and
/// session directories replaced.
#[tokio::test]
async fn move_receive_discards_partial_files_on_incomplete_commit_and_abort_like_frozen() {
    let native_root = tempfile::tempdir().unwrap();
    let source_root = tempfile::tempdir().unwrap();
    let native_env: Vec<_> = move_receive_environment(native_root.path())
        .into_iter()
        .map(|(name, path)| (name, path.display().to_string()))
        .collect();
    let source_env_owned = move_receive_environment(source_root.path());
    let source_env: Vec<_> = source_env_owned
        .iter()
        .map(|(name, path)| (name.as_str(), path.as_os_str().to_owned()))
        .collect();
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let metadata = json!({"sessionPath":"/source/s.jsonl","id":"moved-session","cwd":"/project",
        "createdAt":"2026-01-01T00:00:00.000Z","modifiedAt":"2026-01-01T00:00:00.000Z",
        "messageCount":0,"firstMessage":"","updatedAt":"2026-01-01T00:00:00.000Z"});
    let begin = json!({"id":"move-test","type":"move_session_receive","step":"begin",
        "files":[{"sourcePath":"/source/s.jsonl","size":10,"metadata":metadata}]});
    let mut request_id = 0;
    let mut frozen = |frame: &Value| {
        request_id += 1;
        let response = source_request(
            &mut source,
            &json!({"id":request_id,"frame":frame,"hub":{"hostId":"target-id","viaHubLink":true}}),
        );
        response["result"]["responses"][0].to_serde().expect("frozen response")
    };
    let normalize = |response: &Value, root: &std::path::Path, transfer: Option<&str>| {
        let mut text = response
            .to_string()
            .replace(&root.join("sessions").display().to_string(), "<sessions>");
        if let Some(transfer) = transfer {
            text = text.replace(transfer, "<transfer>");
        }
        text
    };
    for ending in ["commit", "abort"] {
        let mut transcript = Vec::new();
        for (engine_root, is_native) in [(native_root.path(), true), (source_root.path(), false)] {
            let begun = if is_native {
                native_hub_link_response(&begin).await
            } else {
                frozen(&begin)
            };
            let transfer = begun["data"]["transferId"].as_str().expect("transfer id").to_owned();
            let steps = [
                json!({"id":"move-test","type":"move_session_receive","step":"chunk","transferId":transfer,
                    "index":0,"offset":0,"data":"YWJjZA=="}),
                json!({"id":"move-test","type":"move_session_receive","step":"chunk","transferId":transfer,
                    "index":0,"offset":0,"data":"YWJjZA=="}),
            ];
            let mut responses = vec![normalize(&begun, engine_root, Some(&transfer))];
            for step in &steps {
                let response = if is_native {
                    native_hub_link_response(step).await
                } else {
                    frozen(step)
                };
                responses.push(normalize(&response, engine_root, Some(&transfer)));
            }
            assert_eq!(
                session_dir_entries(engine_root),
                vec![format!("s.jsonl.move-temp-{transfer}")],
                "partial file before {ending}"
            );
            let end = json!({"id":"move-test","type":"move_session_receive","step":ending,"transferId":transfer});
            for _ in 0..2 {
                let response = if is_native {
                    native_hub_link_response(&end).await
                } else {
                    frozen(&end)
                };
                responses.push(normalize(&response, engine_root, Some(&transfer)));
            }
            assert!(session_dir_entries(engine_root).is_empty(), "{ending} leaves no files");
            transcript.push(responses);
        }
        assert_eq!(transcript[0], transcript[1], "{ending} responses");
    }
}

fn source_request(source: &mut oracle::TsOracle, request: &Value) -> JsValue {
    let request = parse_lossless(request.to_string()).expect("source request parses");
    source.request(&request)
}

fn parse_frame(value: Value) -> JsObject {
    parse_lossless(value.to_string())
        .expect("frame parses")
        .into_object()
        .expect("frame is an object")
}

#[tokio::test]
async fn move_folder_mkdir_failure_reports_node_server_error() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let target = tempfile::tempdir().unwrap();
    let _environment =
        EnvironmentGuard::new(&[("PI_SERVER_MOVE_TARGET_ROOT".into(), target.path().display().to_string())]);
    let occupied = target.path().join("project");
    std::fs::write(&occupied, "target file").unwrap();

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session_receive","step":"prepare_cwd","cwd":"/project","plan":{"action":"create"}}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session_receive",
        "server_error",
        &format!("EEXIST: file already exists, mkdir '{}'", occupied.display()),
    );
    assert_eq!(std::fs::read_to_string(occupied).unwrap(), "target file");
}

#[tokio::test]
async fn move_worktree_fetches_when_main_repo_path_is_a_file() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let target = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        ("PI_SERVER_MOVE_TARGET_ROOT".into(), target.path().display().to_string()),
        ("LC_ALL".into(), "C".into()),
    ]);
    let repo = target.path().join("project");
    std::fs::write(&repo, "not a repository").unwrap();
    let origin = target.path().join("origin.git");
    let initialized = Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&origin)
        .output()
        .await
        .unwrap();
    assert!(initialized.status.success());

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session_receive","step":"prepare_cwd","cwd":"/project-feature","plan":{
            "action":"worktree","origin":origin,"branch":"feature","repoPath":"/project","worktreePath":"/project-feature"
        }}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session_receive",
        "folder_failed",
        &format!(
            "git -C {repo} fetch origin failed: fatal: cannot change to '{repo}': Not a directory",
            repo = repo.display()
        ),
    );
    assert_eq!(std::fs::read_to_string(repo).unwrap(), "not a repository");
    assert!(!target.path().join("project-feature").exists());
}

#[tokio::test]
async fn move_unresponsive_worker_reports_server_error() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
    ]);
    seed_ended_session(root.path(), "s1");
    let session_path = root.path().join("sessions/s1.jsonl");
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut worker = worker_state(WorkerSetup::ManagedRunning);
    worker.session_path = Some(session_path.display().to_string().into());
    worker.cwd = root.path().display().to_string().into();
    worker.stdin = Some(Arc::new(AsyncMutex::new(child.stdin.take().unwrap())));

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session","sessionId":"s1","toHostId":"move-target"}),
        Some(worker),
    )
    .await;
    assert!(started.elapsed() >= Duration::from_secs(30));
    tokio::time::resume();

    // The child receives get_state but never sends a response frame.
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(2), stdout.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"type":"get_state","id":"server-1"})
    );
    let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    assert_move_error(
        response,
        "move_session",
        "server_error",
        "RPC worker did not answer within 30 seconds",
    );
    assert!(session_path.is_file());
}

/// A source sends each transcript in 1 MiB `chunk` frames and waits for the target's answer
/// before reading the next one (server-move-source.ts `sendFile`).
#[tokio::test]
async fn move_streams_one_mebibyte_chunks_one_acknowledgement_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
    ]);
    let id = "chunked-session";
    seed_ended_session(root.path(), id);
    let session_path = root.path().join(format!("sessions/{id}.jsonl"));
    let header = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\"}}\n");
    let mut transcript = header.into_bytes();
    transcript.resize(2 * 1_048_576 + 12_345, b'x');
    transcript.push(b'\n');
    std::fs::write(&session_path, &transcript).unwrap();

    let frames = Arc::new(Mutex::new(Vec::<JsObject>::new()));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let most_in_flight = Arc::new(AtomicUsize::new(0));
    let (recorded, active, most) = (Arc::clone(&frames), Arc::clone(&in_flight), Arc::clone(&most_in_flight));
    let target = HubRequest::new(move |frame| {
        recorded.lock().unwrap().push(frame.clone());
        let (active, most) = (Arc::clone(&active), Arc::clone(&most));
        Box::pin(async move {
            most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(5)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            let data = match frame
                .get("step")
                .and_then(JsValue::as_string)
                .map(JsString::to_utf8_lossy)
            {
                Some(step) if step == "prepare_cwd" => json!({"message":"Uses the existing folder."}),
                Some(step) if step == "probe" => json!({"cwdExists":true,"existingSession":null}),
                Some(step) if step == "begin" => json!({"transferId":"transfer-1","paths":["/target/s.jsonl"]}),
                Some(step) if step == "commit" => json!({"sessionPath":"/target/s.jsonl"}),
                _ => json!({}),
            };
            parse_lossless(json!({"success":true,"data":data}).to_string()).unwrap()
        })
    });

    let response = run_move_command(
        json!({"id":"move-test","type":"move_session","sessionId":id,"toHostId":"move-target"}),
        None,
        target,
    )
    .await;
    assert_eq!(
        response.get("success").and_then(JsValue::as_bool),
        Some(true),
        "{}",
        stringify_lossless(&response)
    );
    assert_eq!(most_in_flight.load(Ordering::SeqCst), 1);
    let frames = frames.lock().unwrap();
    let steps: Vec<String> = frames
        .iter()
        .map(|frame| frame.get("step").and_then(JsValue::as_string).unwrap().to_utf8_lossy())
        .collect();
    assert_eq!(
        steps,
        ["probe", "prepare_cwd", "begin", "chunk", "chunk", "chunk", "commit"]
    );
    let mut received = Vec::new();
    let mut chunk_sizes = Vec::new();
    for frame in frames.iter().filter(|frame| {
        frame
            .get("step")
            .and_then(JsValue::as_string)
            .is_some_and(|step| step.to_utf8_lossy() == "chunk")
    }) {
        assert_eq!(
            frame
                .get("transferId")
                .and_then(JsValue::as_string)
                .unwrap()
                .to_utf8_lossy(),
            "transfer-1"
        );
        assert_eq!(frame.get("index"), Some(&JsValue::Number(0.0)));
        assert_eq!(frame.get("offset"), Some(&JsValue::Number(received.len() as f64)));
        let data = frame.get("data").and_then(JsValue::as_string).unwrap().clone();
        let bytes = pi_js_compat::base64::buffer_from_base64(data);
        chunk_sizes.push(bytes.len());
        received.extend(bytes);
    }
    assert_eq!(chunk_sizes, [1_048_576, 1_048_576, 12_346]);
    assert_eq!(received, transcript);
}

#[tokio::test]
async fn move_large_uncompacted_session_rounds_megabytes_like_javascript() {
    use std::io::Write;

    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let _environment = EnvironmentGuard::new(&[
        (
            pi_coding_agent::config::env_state_dir(),
            root.path().display().to_string(),
        ),
        (
            pi_coding_agent::config::env_agent_dir(),
            root.path().display().to_string(),
        ),
        ("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES".into(), "50000000".into()),
    ]);
    let id = "large-uncompacted";
    seed_ended_session(root.path(), id);
    let session_path = root.path().join("sessions/large-uncompacted.jsonl");
    let header = json!({"type":"session","version":3,"id":id,"timestamp":"2026-11-27T12:00:00.000Z","cwd":root.path()});
    let message_prefix = r#"{"type":"message","id":"e1","parentId":null,"timestamp":"2026-11-27T12:00:00.000Z","message":{"role":"user","content":[{"type":"text","text":""#;
    let prefix = format!("{header}\n{message_prefix}");
    let suffix = "\"}],\"timestamp\":1795780800000}}\n";
    let total_bytes = 50_250_000;
    let mut file = std::fs::File::create(&session_path).unwrap();
    file.write_all(prefix.as_bytes()).unwrap();
    file.write_all(&vec![b'x'; total_bytes - prefix.len() - suffix.len()])
        .unwrap();
    file.write_all(suffix.as_bytes()).unwrap();
    assert_eq!(file.metadata().unwrap().len(), total_bytes as u64);
    drop(file);

    let response = run_refused_move(
        json!({"id":"move-test","type":"move_session","sessionId":id,"toHostId":"move-target"}),
        None,
    )
    .await;
    assert_move_error(
        response,
        "move_session",
        "no_compaction",
        "The session is 50.3 MB on disk, over the 50.0 MB limit for a full copy, and it has no compaction to move from. Compact it first.",
    );
    assert!(session_path.is_file());
}

async fn run_refused_move(frame: Value, worker: Option<Worker>) -> JsValue {
    run_move_command(
        frame,
        worker,
        HubRequest::new(|_| panic!("refused move contacted its target")),
    )
    .await
}

async fn run_move_command(frame: Value, worker: Option<Worker>, hub_request: HubRequest) -> JsValue {
    let responses = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| sink.lock().unwrap().push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let workers = worker
        .into_iter()
        .map(|worker| (worker.session_id.clone(), Arc::new(Mutex::new(worker))))
        .collect();
    let state = ServerState {
        workers: Arc::new(Mutex::new(workers)),
        server_instance_id: "move-test-server".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(Some(hub_request)),
    };
    handle_command(parse_frame(frame), client, &state).await;
    let mut responses = responses.lock().unwrap();
    assert_eq!(responses.len(), 1);
    responses.pop().unwrap()
}

fn assert_move_error(response: JsValue, command: &str, code: &str, message: &str) {
    let expected = json!({"type":"response","id":"move-test","command":command,"success":false,"error":{"code":code,"message":message}});
    assert_eq!(stringify_lossless(&response), expected.to_string());
}

async fn run_command(frame: Value, setup: Option<WorkerSetup>) -> String {
    let frame = parse_lossless(frame.to_string()).expect("command frame parses");
    let JsValueParts::Object(frame) = frame.into_parts() else {
        panic!("command frame is an object");
    };
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_copy = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| output_copy.lock().expect("output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let workers = Arc::new(Mutex::new(IndexMap::new()));
    if let Some(setup) = setup {
        let worker = Arc::new(Mutex::new(worker_state(setup)));
        let session_id = JsString::from("s1");
        workers
            .lock()
            .expect("workers lock")
            .insert(session_id.clone(), Arc::clone(&worker));
        let attachment_mode = match setup {
            WorkerSetup::Observer => Some(AttachmentMode::Observe),
            WorkerSetup::Control => Some(AttachmentMode::Control),
            _ => None,
        };
        if let Some(mode) = attachment_mode {
            client
                .lock()
                .expect("client lock")
                .attachments
                .lock()
                .expect("attachments lock")
                .insert(
                    session_id.clone(),
                    Attachment {
                        mode,
                        buffering: false,
                        events: Vec::new(),
                    },
                );
            worker.lock().expect("worker lock").clients.push(Arc::clone(&client));
        }
        if matches!(setup, WorkerSetup::ControlConflict) {
            let other_client = Arc::new(Mutex::new(Client {
                send: Arc::new(|_| {}),
                attachments: Mutex::new(IndexMap::from([(
                    session_id,
                    Attachment {
                        mode: AttachmentMode::Control,
                        buffering: false,
                        events: Vec::new(),
                    },
                )])),
                subscriptions: Mutex::new(IndexSet::new()),
                hub_client: None,
                via_hub_link: false,
            }));
            worker.lock().expect("worker lock").clients.push(other_client);
        }
    }
    let state = ServerState {
        workers,
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters {
            sessions: 3,
            questions: 4,
        })),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    handle_command(frame, client, &state).await;
    let responses = output.lock().expect("output lock").clone();
    stringify_lossless(&JsValue::object([
        ("responses", JsValue::Array(responses)),
        ("writes", JsValue::Array(Vec::new())),
    ]))
}

#[tokio::test]
async fn session_admin_commands_match_frozen_responses_and_persistence() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    let settings = r#"{"supervisor":{"sessionId":"supervisor-local"}}"#;
    std::fs::write(source_agent.path().join("settings.json"), settings).expect("write source settings");
    std::fs::write(native_agent.path().join("settings.json"), settings).expect("write native settings");
    let (created_at, revised_at) = question_fixture_timestamps(pi_js_compat::date::js_now_millis() as i64);
    for (root, agent) in [
        (source_state.path(), source_agent.path()),
        (native_state.path(), native_agent.path()),
    ] {
        for id in ["rename-session", "archive-session", "delete-session"] {
            seed_ended_session(root, id);
        }
        seed_answered_agent_question(root, &created_at, &revised_at);
        assert!(agent.join("settings.json").exists());
    }
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let mut metadata_source = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let source_db = get_control_db_path(source_state.path().display().to_string());
    let native_db = get_control_db_path(native_state.path().display().to_string());
    for frame in [
        json!({"id":"list","type":"list_sessions"}),
        json!({"id":"rename","type":"rename_session","sessionId":"rename-session","name":"  New title  "}),
        json!({"id":"rename-clear","type":"rename_session","sessionId":"rename-session","name":""}),
        json!({"id":"archive","type":"archive_session","sessionId":"archive-session"}),
        json!({"id":"delete","type":"delete_session","sessionId":"delete-session"}),
        json!({"id":"answer-retry","type":"answer_question","questionId":"a1","answers":{"Name":"Alice"}}),
        json!({"id":"answer-conflict","type":"answer_question","questionId":"a1","answers":{"Name":"Bob"}}),
    ] {
        let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
        let actual = run_command(frame.clone(), None).await;
        let expected = expected.get("result").expect("oracle result");
        let expected = stringify_lossless(expected);
        let expected = if frame["type"] == "list_sessions" {
            expected.replace(
                &source_state.path().display().to_string(),
                &native_state.path().display().to_string(),
            )
        } else {
            expected
        };
        assert_eq!(actual, expected, "frozen admin frame: {frame}");
        if frame["type"] == "answer_question" {
            let accepted_answers = (frame["id"] == "answer-retry").then_some(&frame["answers"]);
            assert_agent_answer_result(&actual, accepted_answers);
            continue;
        }
        if frame["type"] == "list_sessions" {
            continue;
        }
        assert_admin_metadata(
            &mut metadata_source,
            &frame,
            source_state.path(),
            native_state.path(),
            &source_db,
            &native_db,
        );
    }
    assert!(!native_state.path().join("sessions/delete-session.jsonl").exists());
    assert!(!native_state.path().join("sessions/archive-session.jsonl").exists());
    assert!(native_state.path().join("sessions/archive-session.jsonl.zst").exists());
}

#[tokio::test]
async fn archived_session_admin_commands_match_frozen_responses_and_persistence() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    for root in [source_state.path(), native_state.path()] {
        seed_ended_session(root, "archive-session");
    }
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let mut metadata_source = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let source_db = get_control_db_path(source_state.path().display().to_string());
    let native_db = get_control_db_path(native_state.path().display().to_string());
    for frame in [
        json!({"id":"archive","type":"archive_session","sessionId":"archive-session"}),
        json!({"id":"archived-list","type":"list_archived_sessions"}),
        json!({"id":"unarchive","type":"unarchive_session","sessionId":"archive-session"}),
    ] {
        let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
        let expected = stringify_lossless(expected.get("result").expect("oracle result"));
        let expected = if matches!(
            frame["type"].as_str(),
            Some("list_archived_sessions" | "unarchive_session")
        ) {
            expected.replace(
                &source_state.path().display().to_string(),
                &native_state.path().display().to_string(),
            )
        } else {
            expected
        };
        let actual = run_command(frame.clone(), None).await;
        assert_eq!(actual, expected, "frozen archived-session frame: {frame}");
        if frame["type"] != "list_archived_sessions" {
            assert_admin_metadata(
                &mut metadata_source,
                &frame,
                source_state.path(),
                native_state.path(),
                &source_db,
                &native_db,
            );
        }
    }
    assert!(native_state.path().join("sessions/archive-session.jsonl").exists());
    assert!(!native_state.path().join("sessions/archive-session.jsonl.zst").exists());
}

#[tokio::test]
async fn archived_session_listing_omits_empty_and_resident_sessions() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    let settings = r#"{"supervisor":{"sessionId":"supervisor-local"}}"#;
    for agent in [source_agent.path(), native_agent.path()] {
        std::fs::write(agent.join("settings.json"), settings).expect("write resident session settings");
    }
    for root in [source_state.path(), native_state.path()] {
        seed_ended_session(root, "archived-session");
        seed_ended_session(root, "empty-archived-session");
        seed_ended_session(root, "supervisor");
        let db = get_control_db_path(root.display().to_string());
        Connection::open(db.to_utf8_lossy())
            .expect("open session database")
            .execute(
                "UPDATE session_metadata SET message_count = 0 WHERE session_path = ?1",
                params![root.join("sessions/empty-archived-session.jsonl").display().to_string()],
            )
            .expect("mark empty archived fixture");
        for id in ["archived-session", "empty-archived-session", "supervisor"] {
            pi_coding_agent::core::session_archive_storage::archive_persisted_session(
                &db,
                &JsString::from(root.join(format!("sessions/{id}.jsonl")).display().to_string()),
            )
            .expect("archive listing fixture");
        }
    }

    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let frame = json!({"id":"archived-list","type":"list_archived_sessions"});
    let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
    assert!(
        expected.get("result").is_some(),
        "archived list oracle response: {}",
        stringify_lossless(&expected)
    );
    let expected = stringify_lossless(expected.get("result").expect("oracle result"));
    let expected = expected.replace(
        &source_state.path().display().to_string(),
        &native_state.path().display().to_string(),
    );
    let actual = run_command(frame, None).await;
    assert_eq!(actual, expected);
    let value: Value = serde_json::from_str(&actual).expect("decode archived list response");
    assert_eq!(value["responses"][0]["data"]["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["responses"][0]["data"]["sessions"][0]["sessionId"],
        "archived-session"
    );
}

fn assert_admin_metadata(
    metadata_source: &mut oracle::TsOracle,
    frame: &Value,
    source_state: &std::path::Path,
    native_state: &std::path::Path,
    source_db: &JsString,
    native_db: &JsString,
) {
    let (id, source_path, native_path) = match frame["type"].as_str().unwrap() {
        "rename_session" => (
            "rename-session",
            source_state.join("sessions/rename-session.jsonl"),
            native_state.join("sessions/rename-session.jsonl"),
        ),
        "archive_session" => (
            "archive-session",
            source_state.join("sessions/archive-session.jsonl.zst"),
            native_state.join("sessions/archive-session.jsonl.zst"),
        ),
        "unarchive_session" => (
            "archive-session",
            source_state.join("sessions/archive-session.jsonl"),
            native_state.join("sessions/archive-session.jsonl"),
        ),
        _ => (
            "delete-session",
            source_state.join("sessions/delete-session.jsonl"),
            native_state.join("sessions/delete-session.jsonl"),
        ),
    };
    let frozen_metadata = source_request(
        metadata_source,
        &json!({
            "id":id,
            "op":"metadata",
            "db":source_db.to_utf8_lossy(),
            "path":source_path.display().to_string()
        }),
    );
    let frozen_metadata = frozen_metadata.get("output").expect("metadata oracle output");
    let native_metadata = read_session_metadata(native_db, JsString::from(native_path.display().to_string()))
        .expect("read native metadata");
    if frame["type"] == "delete_session" {
        assert!(matches!(frozen_metadata, JsValue::Null));
        assert!(native_metadata.is_none());
    } else {
        let native_metadata = native_metadata.expect("native metadata row");
        assert_eq!(
            native_metadata.name.as_ref(),
            frozen_metadata.get("name").and_then(JsValue::as_string),
            "persisted name for {id}"
        );
        assert_eq!(
            native_metadata.is_archived,
            frozen_metadata.get("isArchived").and_then(JsValue::as_bool),
            "archive flag for {id}"
        );
        let frozen_path = frozen_metadata
            .get("sessionPath")
            .and_then(JsValue::as_string)
            .expect("persisted path")
            .to_utf8_lossy();
        let native_path = native_metadata.session_path.to_utf8_lossy();
        let frozen_relative = std::path::Path::new(&frozen_path)
            .strip_prefix(source_state)
            .expect("source path is under its state root");
        let native_relative = std::path::Path::new(&native_path)
            .strip_prefix(native_state)
            .expect("native path is under its state root");
        assert_eq!(frozen_relative, native_relative, "persisted path for {id}");
    }
}

#[tokio::test]
async fn session_admin_error_responses_match_frozen_handlers() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    for root in [source_state.path(), native_state.path()] {
        seed_ended_session(root, "rename-db-failure");
        seed_ended_session(root, "archive-failure");
        std::fs::create_dir_all(root.join("sessions/archive-failure.jsonl.zst"))
            .expect("create conflicting archive target");
        let database = get_control_db_path(root.display().to_string());
        Connection::open(database.to_utf8_lossy())
            .expect("open session database")
            .execute_batch(
                "CREATE TRIGGER reject_session_name_update
                 BEFORE UPDATE OF name ON session_metadata
                 BEGIN SELECT RAISE(ABORT, 'rename rejected by fixture'); END;",
            )
            .expect("install name update failure trigger");
    }

    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    for frame in [
        json!({"id":"invalid-name","type":"rename_session","sessionId":"missing","name":42}),
        json!({"id":"invalid-unarchive","type":"unarchive_session","sessionId":42}),
        json!({"id":"missing-unarchive","type":"unarchive_session","sessionId":"missing"}),
        json!({"id":"missing-rename","type":"rename_session","sessionId":"missing","name":"Title"}),
        json!({"id":"missing-archive","type":"archive_session","sessionId":"missing"}),
        json!({"id":"db-rename-failure","type":"rename_session","sessionId":"rename-db-failure","name":"Title"}),
        json!({"id":"archive-failure","type":"archive_session","sessionId":"archive-failure"}),
    ] {
        let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
        let actual = run_command(frame.clone(), None).await;
        let expected = stringify_lossless(expected.get("result").expect("oracle result")).replace(
            &source_state.path().display().to_string(),
            &native_state.path().display().to_string(),
        );
        assert_eq!(actual, expected, "frozen admin error frame: {frame}");
    }
}

#[tokio::test]
async fn delete_command_worker() {
    let Ok(result_path) = std::env::var("PI_SERVER_DELETE_COMMAND_RESULT") else {
        return;
    };
    let response = run_command(
        json!({"id":"delete-failure","type":"delete_session","sessionId":"delete-failure"}),
        None,
    )
    .await;
    std::fs::write(result_path, response).expect("write child delete response");
}

#[cfg(unix)]
#[tokio::test]
async fn delete_failure_response_matches_the_frozen_command_handler() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let source_home = tempfile::tempdir().expect("source home directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    let native_home = tempfile::tempdir().expect("native home directory");
    let native_result = tempfile::NamedTempFile::new().expect("native response path");
    let tool_dir = tempfile::tempdir().expect("fake trash directory");
    let trash = tool_dir.path().join("trash");
    executable_script::write_executable_script(
        &trash,
        "#!/bin/sh\nfor path in \"$@\"; do\n  if [ -f \"$path\" ]; then\n    rm -f \"$path\"\n    mkdir \"$path\"\n  fi\ndone\nprintf 'fixture trash failure\\n' >&2\nexit 1\n",
    );
    seed_ended_session(source_state.path(), "delete-failure");
    seed_ended_session(native_state.path(), "delete-failure");

    let path = format!(
        "{}:{}",
        tool_dir.path().display(),
        std::env::var("PATH").expect("PATH is set")
    );
    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
        ("HOME", OsString::from(source_home.path().as_os_str())),
        ("PATH", OsString::from(path.clone())),
    ];
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let frame = json!({"id":"delete-failure","type":"delete_session","sessionId":"delete-failure"});
    let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
    let expected = stringify_lossless(expected.get("result").expect("oracle result")).replace(
        &source_state.path().display().to_string(),
        &native_state.path().display().to_string(),
    );
    let output = Command::new(std::env::current_exe().expect("test executable path"))
        .args(["--exact", "delete_command_worker"])
        .env("PI_SERVER_DELETE_COMMAND_RESULT", native_result.path())
        .env(&state_env_name, native_state.path())
        .env(&agent_env_name, native_agent.path())
        .env("HOME", native_home.path())
        .env("PATH", &path)
        .output()
        .await
        .expect("native delete command worker starts");
    assert!(
        output.status.success(),
        "native delete command worker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = parse_lossless(std::fs::read_to_string(native_result.path()).expect("read native delete response"))
        .expect("native delete response parses");
    assert_eq!(stringify_lossless(&actual), expected);
    assert_eq!(
        actual
            .get("responses")
            .and_then(JsValue::as_array)
            .and_then(|responses| responses.first())
            .and_then(|response| response.get("error"))
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("delete_failed"))
    );
    assert!(native_state.path().join("sessions/delete-failure.jsonl").is_dir());
}

#[tokio::test]
async fn escalated_open_and_cancelled_answers_match_frozen_handler() {
    let source_state = tempfile::tempdir().expect("source state directory");
    let source_agent = tempfile::tempdir().expect("source agent directory");
    let native_state = tempfile::tempdir().expect("native state directory");
    let native_agent = tempfile::tempdir().expect("native agent directory");
    let settings = r#"{"supervisor":{"sessionId":"supervisor-local"}}"#;
    std::fs::write(source_agent.path().join("settings.json"), settings).expect("write source settings");
    std::fs::write(native_agent.path().join("settings.json"), settings).expect("write native settings");

    let (created_at, cancelled_at) = question_fixture_timestamps(pi_js_compat::date::js_now_millis() as i64);
    let source_open = seed_open_agent_question(source_state.path(), &created_at);
    let source_cancelled = seed_open_agent_question(source_state.path(), &created_at);
    let native_open = seed_open_agent_question(native_state.path(), &created_at);
    let native_cancelled = seed_open_agent_question(native_state.path(), &created_at);
    assert_eq!((source_open, source_cancelled), (native_open, native_cancelled));
    mark_question_cancelled(source_state.path(), source_cancelled, &cancelled_at);
    mark_question_cancelled(native_state.path(), native_cancelled, &cancelled_at);

    let state_env_name = pi_coding_agent::config::env_state_dir();
    let agent_env_name = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (
            state_env_name.as_str(),
            OsString::from(source_state.path().display().to_string()),
        ),
        (
            agent_env_name.as_str(),
            OsString::from(source_agent.path().display().to_string()),
        ),
    ];
    let native_env = [
        (state_env_name.clone(), native_state.path().display().to_string()),
        (agent_env_name.clone(), native_agent.path().display().to_string()),
    ];
    let _environment_lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&native_env);
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    for (id, answers, status, response_kind) in [
        (source_open, json!({"Name":"Alice"}), "completed", "answer"),
        (source_cancelled, json!({"Name":"Bob"}), "cancelled", "error"),
    ] {
        let frame = json!({
            "id":format!("answer-{id}"),
            "type":"answer_question",
            "questionId":format!("a{id}"),
            "answers":answers
        });
        let expected = source_request(&mut source, &json!({"id":1,"frame":frame}));
        let actual = run_command(frame.clone(), None).await;
        assert_eq!(
            actual,
            stringify_lossless(expected.get("result").expect("oracle result")),
            "frozen answer frame: {frame}"
        );
        let accepted_answers = (status == "completed").then_some(&frame["answers"]);
        assert_agent_answer_result(&actual, accepted_answers);
        let (source_status, source_response) =
            read_question_response(&get_control_db_path(source_state.path().display().to_string()), id);
        let (native_status, native_response) =
            read_question_response(&get_control_db_path(native_state.path().display().to_string()), id);
        assert_eq!(source_status, status);
        assert_eq!(native_status, status);
        assert_eq!(
            source_response.get("kind").and_then(JsValue::as_string),
            Some(&JsString::from(response_kind))
        );
        assert_eq!(
            normalized_question_response(source_response),
            normalized_question_response(native_response)
        );
    }
}

fn assert_agent_answer_result(actual: &str, accepted_answers: Option<&Value>) {
    let result: Value = serde_json::from_str(actual).expect("answer result is JSON");
    let response = &result["responses"][0];
    if let Some(answers) = accepted_answers {
        assert_eq!(response["success"], json!(true));
        assert_eq!(response["data"]["question"]["state"], "answered");
        assert_eq!(&response["data"]["question"]["answers"], answers);
        assert_eq!(response["data"]["delivery"], "delivered");
    } else {
        assert_eq!(response["success"], json!(false));
        assert_eq!(response["error"]["code"], "already_resolved");
    }
}

fn question_fixture_timestamps(now_ms: i64) -> (String, String) {
    const HOUR_MS: i64 = 60 * 60 * 1_000;
    (
        format_iso_millis(now_ms - 2 * HOUR_MS),
        format_iso_millis(now_ms - HOUR_MS),
    )
}

fn seed_open_agent_question(root: &std::path::Path, created_at: &str) -> i64 {
    let db = get_control_db_path(root.display().to_string());
    let route = SupervisorReplyRoute {
        session_id: "requester-session".into(),
        agent_id: None,
        request_id: "request-1".into(),
        host: None,
    };
    let request_id = post_supervisor_request(
        db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "requester-session".into(),
            project_id: "server-command-tests".into(),
            kind: SupervisorRequestKind::Question,
            payload: IndexMap::from([
                (
                    JsString::from("questions"),
                    JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
                ),
                (JsString::from("inbox"), JsValue::Bool(true)),
            ]),
            reply_to: Some(js_json::to_value(&route).expect("serialize reply route")),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .expect("post pending agent question");
    let claim_token = JsString::from("server-command-open-question");
    let claimed = claim_next_supervisor_request(db.clone(), &claim_token)
        .expect("claim escalated question")
        .expect("question is claimable");
    assert_eq!(claimed.id, request_id);
    complete_supervisor_request(
        db.clone(),
        request_id,
        &claim_token,
        &js_json::to_value(&json!({"kind":"escalate"})).expect("serialize escalation response"),
    )
    .expect("mark question escalated");
    Connection::open(db.to_utf8_lossy())
        .expect("open question control database")
        .execute(
            "UPDATE supervisor_requests SET created_at = ?1 WHERE id = ?2",
            params![created_at, request_id],
        )
        .expect("set deterministic question timestamp");
    request_id
}

fn mark_question_cancelled(root: &std::path::Path, request_id: i64, completed_at: &str) {
    let db = get_control_db_path(root.display().to_string());
    let response = stringify_lossless(&JsValue::object([
        ("kind", JsValue::String("error".into())),
        ("reason", JsValue::String("cancelled by test".into())),
    ]));
    Connection::open(db.to_utf8_lossy())
        .expect("open question control database")
        .execute(
            "UPDATE supervisor_requests SET status = 'cancelled', completed_at = ?1, response_json = ?2 WHERE id = ?3",
            params![completed_at, response, request_id],
        )
        .expect("mark question cancelled");
}

fn read_question_response(db: &JsString, request_id: i64) -> (String, JsObject) {
    let (status, response): (String, String) = Connection::open(db.to_utf8_lossy())
        .expect("open question control database")
        .query_row(
            "SELECT status, response_json FROM supervisor_requests WHERE id = ?1",
            params![request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read persisted question response");
    let JsValueParts::Object(response) = parse_lossless(&response)
        .expect("parse persisted question response")
        .into_parts()
    else {
        panic!("persisted question response is an object");
    };
    (status, response)
}

fn normalized_question_response(mut response: JsObject) -> JsObject {
    response.shift_remove("revisedAt");
    response
}

fn seed_answered_agent_question(root: &std::path::Path, created_at: &str, revised_at: &str) {
    let db = get_control_db_path(root.display().to_string());
    let route = SupervisorReplyRoute {
        session_id: "requester-session".into(),
        agent_id: None,
        request_id: "request-1".into(),
        host: None,
    };
    let request_id = post_supervisor_request(
        db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "requester-session".into(),
            project_id: "server-command-tests".into(),
            kind: SupervisorRequestKind::Question,
            payload: IndexMap::from([
                (
                    JsString::from("questions"),
                    JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
                ),
                (JsString::from("inbox"), JsValue::Bool(true)),
            ]),
            reply_to: Some(js_json::to_value(&route).expect("serialize reply route")),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .expect("post answered agent question");
    let claim_token = JsString::from("server-command-claim");
    let claimed = claim_next_supervisor_request(db.clone(), &claim_token)
        .expect("claim question request")
        .expect("question is claimable");
    assert_eq!(claimed.id, request_id);
    complete_supervisor_request(
        db.clone(),
        request_id,
        &claim_token,
        &js_json::to_value(&json!({
            "kind":"answer",
            "answers":{"Name":{"answer":"Alice","reason":""}},
            "answeredBy":"user",
            "revisedAt":revised_at
        }))
        .expect("serialize frozen response"),
    )
    .expect("complete question request");
    Connection::open(db.to_utf8_lossy())
        .expect("open question control database")
        .execute(
            "UPDATE supervisor_requests SET created_at = ?1 WHERE id = ?2",
            params![created_at, request_id],
        )
        .expect("set deterministic question timestamp");
}

fn seed_ended_session(root: &std::path::Path, id: &str) {
    let session_dir = root.join("sessions");
    std::fs::create_dir_all(&session_dir).expect("create session directory");
    let path = session_dir.join(format!("{id}.jsonl"));
    std::fs::write(
        &path,
        format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\"}}\n"),
    )
    .expect("write session file");
    let row = WritableSessionMetadata {
        session_path: path.display().to_string().into(),
        id: id.into(),
        cwd: root.display().to_string().into(),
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
        first_message: "frozen admin fixture".into(),
    };
    let db = get_control_db_path(root.display().to_string());
    write_session_metadata(db, &row).expect("write session metadata");
}

struct EnvironmentGuard(Vec<(String, Option<String>)>);

impl EnvironmentGuard {
    fn new(values: &[(String, String)]) -> Self {
        let mut previous = Vec::new();
        for (name, value) in values {
            previous.push((name.clone(), pi_js_compat::process_env::get(name)));
            pi_js_compat::process_env::set(name, value);
        }
        Self(previous)
    }
}

impl Drop for EnvironmentGuard {
    fn drop(&mut self) {
        for (name, value) in &self.0 {
            match value {
                Some(value) => pi_js_compat::process_env::set(name, value),
                None => pi_js_compat::process_env::remove(name),
            }
        }
    }
}

fn answered_direct_question_state(setup: WorkerSetup) -> IndexMap<JsString, AnsweredDirectQuestion> {
    if !matches!(setup, WorkerSetup::DirectQuestionAnswered) {
        return IndexMap::new();
    }
    let mut answers = JsObject::new();
    answers.insert("Name".into(), JsValue::String("Alice".into()));
    let question = JsValue::object([
        ("questionId", JsValue::String("q1".into())),
        ("sessionId", JsValue::String("s1".into())),
        ("originSessionId", JsValue::String("s1".into())),
        ("agentId", JsValue::Null),
        ("toolCallId", JsValue::String("tool-1".into())),
        ("blocking", JsValue::Bool(true)),
        (
            "questions",
            JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
        ),
        ("createdAt", JsValue::String("2026-11-27T12:00:00.000Z".into())),
        ("state", JsValue::String("answered".into())),
        ("review", JsValue::String("none".into())),
        ("answerable", JsValue::Bool(false)),
        ("answers", JsValue::Object(answers.clone())),
        ("answeredBy", JsValue::String("user".into())),
        ("delivery", JsValue::String("accepted".into())),
    ])
    .into_object()
    .expect("direct answer summary is an object");
    IndexMap::from([(JsString::from("q1"), AnsweredDirectQuestion { answers, question })])
}

fn fixture_idle_turn() -> SessionTurn {
    SessionTurn {
        busy: false,
        since: "2026-01-01T00:00:00.000Z".into(),
    }
}

fn worker_state(setup: WorkerSetup) -> Worker {
    let session_path = matches!(setup, WorkerSetup::ManagedRunning | WorkerSetup::ControlConflict)
        .then(|| JsString::from("/tmp/server-managed-session.jsonl"));
    let mut direct_questions = IndexMap::new();
    if matches!(setup, WorkerSetup::DirectQuestion) {
        direct_questions.insert(
            JsString::from("q1"),
            DirectQuestion {
                dialog_id: "dialog-1".into(),
                tool_call_id: "tool-1".into(),
                blocking: true,
                created_at: "2026-11-27T12:00:00.000Z".into(),
                questions: JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
                supervisor_review: false,
                supervisor_escalated: false,
            },
        );
    }
    Worker {
        child: None,
        stdin: None,
        session_id: "s1".into(),
        session_path,
        cwd: "/tmp".into(),
        name: None,
        runtime_instance_id: "runtime-1".into(),
        turn: fixture_idle_turn(),
        sequence: 0,
        request_number: 0,
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions,
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: answered_direct_question_state(setup),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
    }
}
