use pi_js_compat::js_json::JsValueParts;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{
    Attachment, AttachmentMode, Client, DirectQuestion, RevisionCounters, ServerState, SessionTurn, Worker,
};
use pi_coding_agent::cli::server_command_handlers::handle_command;
use pi_coding_agent::cli::server_hub_requests::HubRequest;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, WritableSessionMetadata, get_control_db_path, register_runtime_mailbox_listener,
    write_session_metadata,
};
use pi_coding_agent::utils::iso_time::now_iso_string;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Copy)]
enum WorkerSetup {
    Control,
    ManagedRunning,
}

static SERVER_ENVIRONMENT_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

#[path = "server_remote/grant_command_native.rs"]
mod grant_command_native;

#[path = "server_command/archive.rs"]
mod archive;
#[path = "server_remote/computer_use_command_native.rs"]
mod computer_use_command_native;
#[path = "server_remote/local_network_command_native.rs"]
mod local_network_command_native;
#[path = "server_command/move_session.rs"]
mod move_session;

#[tokio::test]
async fn project_quotas_require_local_enabled_administration() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    for command in ["list_project_quotas", "set_project_quota", "set_account_quota"] {
        for (linked, host) in [(true, None), (false, Some("other-machine")), (false, None)] {
            let fixture = grant_command_native::Fixture::new(linked, None);
            let mut request = json!({"type":command});
            if let Some(host) = host {
                request["hostId"] = json!(host);
            }
            let reply = fixture.request(request).await;
            let code = if linked || host.is_some() {
                "not_allowed"
            } else {
                "unavailable"
            };
            assert_eq!(reply["error"]["code"], code, "{reply}");
        }
    }
}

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
        worker_hub_channels: Default::default(),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
    };
    let (_shutdown, running) = tokio::sync::watch::channel(false);
    restore_owned_sessions(&state, &running).await.unwrap();
    assert!(Arc::ptr_eq(state.workers.lock().unwrap().get("s1").unwrap(), &worker));
    let saved = read_owned_sessions(&path).unwrap();
    assert_eq!(
        JsValue::Array(saved.into_iter().map(JsValue::Object).collect()),
        json!([{"sessionId":"s1","cwd":"/tmp"}]).into()
    );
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
        stdin: Some(Arc::new(AsyncMutex::new(stdin))),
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
        ..worker_state(WorkerSetup::Control)
    }));
    let workers = Arc::new(Mutex::new(IndexMap::from([("s1".into(), Arc::clone(&worker))])));
    let (client, responses) = response_recording_client();
    let state = ServerState {
        workers,
        worker_hub_channels: Default::default(),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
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

fn response_recording_client() -> (Arc<Mutex<Client>>, Arc<Mutex<Vec<JsValue>>>) {
    let responses = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let response_sink = Arc::clone(&responses);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| response_sink.lock().expect("response lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
        peer: pi_coding_agent::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
    }));
    (client, responses)
}

fn parse_frame(value: Value) -> JsObject {
    parse_lossless(value.to_string())
        .expect("frame parses")
        .into_object()
        .expect("frame is an object")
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
        peer: pi_coding_agent::cli::server_command::ClientPeer::User,
        peer_details: Default::default(),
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
                    session_id,
                    Attachment {
                        mode,
                        runtime_instance_id: "runtime-1".into(),
                        buffering: false,
                        events: Vec::new(),
                    },
                );
            worker.lock().expect("worker lock").clients.push(Arc::clone(&client));
        }
    }
    let state = ServerState {
        workers,
        worker_hub_channels: Default::default(),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters {
            sessions: 3,
            questions: 4,
        })),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
    };
    handle_command(frame, client, &state).await;
    let responses = output.lock().expect("output lock").clone();
    stringify_lossless(&JsValue::object([
        ("responses", JsValue::Array(responses)),
        ("writes", JsValue::Array(Vec::new())),
    ]))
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

fn fixture_idle_turn() -> SessionTurn {
    SessionTurn {
        busy: false,
        since: "2026-01-01T00:00:00.000Z".into(),
        outcome: None,
        supervisor_wait: false,
    }
}

fn worker_state(setup: WorkerSetup) -> Worker {
    let session_path =
        matches!(setup, WorkerSetup::ManagedRunning).then(|| JsString::from("/tmp/server-managed-session.jsonl"));

    Worker {
        waits_for_schedule: false,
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
        unload: Arc::default(),
        pending: IndexMap::new(),
        clients: Vec::new(),
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        project_worker: false,
        #[cfg(target_os = "linux")]
        deployment: None,
        project_inbox: None,
        request_queue: None,
        project_model: None,
        project_goal_active: false,
        project_agents: Default::default(),
        remote_tool_grant_hash: None,
        spawn_error: false,
        pid: None,
        process_identity: None,
        #[cfg(target_os = "linux")]
        project_runners: Vec::new(),
        message_updates: Default::default(),
    }
}

/// One frame through the native handler on a hub-link client; returns its single response.
async fn native_hub_link_response(frame: &Value) -> Value {
    let (client, responses) = response_recording_client();
    client.lock().unwrap().via_hub_link = true;
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::new())),
        worker_hub_channels: Default::default(),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        file_manager_pilot: false,
        authsudo_proof: None,
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: false,
        hub_request: Mutex::new(None),
        spoke_link: Default::default(),
        clients: Default::default(),
        crashed_sessions: None,
        worker_requests: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
    };
    handle_command(parse_frame(frame.clone()), client, &state).await;
    let responses = responses.lock().expect("response lock");
    assert_eq!(responses.len(), 1, "one response for {frame}");
    responses[0].to_serde().expect("response is scalar JSON")
}
