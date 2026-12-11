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

#[path = "server_remote/computer_use_command_native.rs"]
mod computer_use_command_native;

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
        hub: Arc::new(Mutex::new(None)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        crashed_sessions: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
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
        pid: None,
        process_identity: None,
        message_updates: Default::default(),
    }));
    let workers = Arc::new(Mutex::new(IndexMap::from([("s1".into(), Arc::clone(&worker))])));
    let (client, responses) = response_recording_client();
    let state = ServerState {
        workers,
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        crashed_sessions: None,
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
    }));
    (client, responses)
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
        hub: Arc::new(Mutex::new(None)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(Some(hub_request)),
        crashed_sessions: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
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

const ARCHIVE_DATE: &str = "2026-11-27T12:00:00.000Z";

enum ArchiveRow {
    Main,
    Empty,
    Child,
}

struct ArchiveFixture {
    _environment: EnvironmentGuard,
    root: tempfile::TempDir,
    db: JsString,
}

impl ArchiveFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir(&agent).unwrap();
        let environment = EnvironmentGuard::new(&[
            (
                pi_coding_agent::config::env_state_dir(),
                root.path().display().to_string(),
            ),
            (pi_coding_agent::config::env_agent_dir(), agent.display().to_string()),
        ]);
        let db = get_control_db_path(root.path().display().to_string());
        Self {
            _environment: environment,
            root,
            db,
        }
    }

    fn write_session(&self, file: &str, id: &str, row: ArchiveRow) -> JsString {
        let path = self.root.path().join("sessions").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let empty = matches!(row, ArchiveRow::Empty);
        let header = json!({"type":"session","version":3,"id":id,"timestamp":ARCHIVE_DATE,"cwd":self.root.path()});
        let mut text = format!("{header}\n");
        if !empty {
            let timestamp = pi_js_compat::date::date_parse_millis(ARCHIVE_DATE).unwrap();
            let entry = json!({"type":"message","id":"first","parentId":null,"timestamp":ARCHIVE_DATE,
                "message":{"role":"user","content":"Fixture prompt","timestamp":timestamp}});
            text.push_str(&format!("{entry}\n"));
        }
        std::fs::write(&path, text).unwrap();
        let path: JsString = path.display().to_string().into();
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath":path,"id":id,"cwd":self.root.path(),"name":"Saved notes",
            "createdAt":ARCHIVE_DATE,"modifiedAt":ARCHIVE_DATE,"messageCount":u64::from(!empty),
            "firstMessage":if empty { "" } else { "Fixture prompt" },
            "isSubagent":matches!(row, ArchiveRow::Child)
        }))
        .unwrap();
        write_session_metadata(&self.db, &metadata).unwrap();
        path
    }

    fn write_archive(&self, file: &str, id: &str, row: ArchiveRow) -> JsString {
        let path = self.write_session(file, id, row);
        pi_coding_agent::core::session_archive_storage::archive_persisted_session(&self.db, &path).unwrap()
    }

    fn set_archive_order(&self, path: &JsString, modified: &str, updated: &str) {
        let connection = rusqlite::Connection::open(self.db.to_utf8_lossy()).unwrap();
        connection
            .execute(
                "UPDATE session_metadata SET modified_at = ?1, updated_at = ?2 WHERE session_path = ?3",
                rusqlite::params![modified, updated, path.to_utf8_lossy()],
            )
            .unwrap();
    }
}

async fn archive_response(frame: Value) -> Value {
    let result: Value = serde_json::from_str(&run_command(frame, None).await).unwrap();
    result["responses"][0].clone()
}

async fn archive_list() -> Vec<Value> {
    let response = archive_response(json!({"id":"archives","type":"list_archived_sessions"})).await;
    assert_eq!(response["success"], true, "{response}");
    response["data"]["sessions"].as_array().unwrap().clone()
}

async fn assert_unarchive_error(id: Value, code: &str, message: &str) {
    let response = archive_response(json!({"id":"restore","type":"unarchive_session","sessionId":id})).await;
    assert_eq!(
        response,
        json!({"type":"response","id":"restore","command":"unarchive_session","success":false,"error":{"code":code,"message":message}})
    );
}

#[tokio::test]
async fn native_gap_archive_summary_shape() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let path = fixture.write_archive("notes.jsonl", "notes", ArchiveRow::Main);
    assert_eq!(
        archive_list().await,
        vec![json!({
            "sessionId":"notes","name":"Saved notes","cwd":fixture.root.path(),
            "firstMessage":"Fixture prompt","status":"ended","checkStatus":"never",
            "eligibleToReceive":false,"agentGeneration":0,"lastActiveAt":ARCHIVE_DATE,
            "owner":"external","attachment":"none","sessionPath":path
        })]
    );
}

#[tokio::test]
async fn native_gap_archive_filters_list_and_restore() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_archive("valid.jsonl", "valid", ArchiveRow::Main);
    let excluded = [
        ("empty.jsonl", "empty", ArchiveRow::Empty),
        ("supervisor.jsonl", "supervisor", ArchiveRow::Main),
        ("architect-sessions/job.jsonl", "resident-path", ArchiveRow::Main),
        ("child.jsonl", "child", ArchiveRow::Child),
    ];
    for (file, id, row) in excluded {
        let archived = fixture.write_archive(file, id, row);
        assert_unarchive_error(json!(id), "not_found", "No archived session has this ID").await;
        assert!(std::path::Path::new(&archived.to_utf8_lossy()).is_file());
    }
    let rows = archive_list().await;
    assert_eq!(
        rows.iter()
            .map(|row| row["sessionId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["valid"]
    );
}

#[tokio::test]
async fn native_gap_archive_visibility_and_order() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_session("visible.jsonl", "visible", ArchiveRow::Main);
    fixture.write_archive("visible-archive.jsonl", "visible", ArchiveRow::Main);
    fixture.write_session("empty-active.jsonl", "empty-active", ArchiveRow::Empty);
    let newest = fixture.write_archive("a-newest.jsonl", "empty-active", ArchiveRow::Main);
    let older = fixture.write_archive("z-older.jsonl", "empty-active", ArchiveRow::Main);
    let updated = fixture.write_archive("a-updated.jsonl", "updated", ArchiveRow::Main);
    let path_first = fixture.write_archive("z-tie.jsonl", "path-first", ArchiveRow::Main);
    let path_last = fixture.write_archive("b-tie.jsonl", "path-last", ArchiveRow::Main);
    fixture.set_archive_order(&newest, "2026-11-29T00:00:00.000Z", ARCHIVE_DATE);
    fixture.set_archive_order(&older, ARCHIVE_DATE, "2026-11-30T00:00:00.000Z");
    fixture.set_archive_order(&updated, ARCHIVE_DATE, "2026-11-28T00:00:00.000Z");
    for path in [&path_first, &path_last] {
        fixture.set_archive_order(path, ARCHIVE_DATE, ARCHIVE_DATE);
    }
    let rows = archive_list().await;
    assert_eq!(
        rows.iter().map(|row| row["sessionPath"].clone()).collect::<Vec<_>>(),
        [json!(newest), json!(updated), json!(path_first), json!(path_last)]
    );
    assert_unarchive_error(json!("visible"), "not_found", "No archived session has this ID").await;
}

#[tokio::test]
async fn native_gap_archive_cap_after_filtering_and_deduplication() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let last = fixture.write_archive("tail.jsonl", "tail", ArchiveRow::Main);
    fixture.set_archive_order(&last, "2026-11-01T00:00:00.000Z", ARCHIVE_DATE);
    // Metadata-only fixtures represent the already-indexed archives; the tail is a real compressed file.
    for i in 0..500 {
        let id = format!("saved-{i:03}");
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath":fixture.root.path().join(format!("sessions/{id}.jsonl.zst")),
            "id":id,"cwd":fixture.root.path(),"createdAt":ARCHIVE_DATE,"modifiedAt":ARCHIVE_DATE,
            "messageCount":1,"firstMessage":"Fixture prompt","archivedAt":ARCHIVE_DATE
        }))
        .unwrap();
        write_session_metadata(&fixture.db, &metadata).unwrap();
    }
    let duplicate = fixture.write_archive("duplicate.jsonl", "saved-001", ArchiveRow::Main);
    let empty = fixture.write_archive("excluded.jsonl", "excluded", ArchiveRow::Empty);
    for path in [&duplicate, &empty] {
        fixture.set_archive_order(path, "2026-11-30T00:00:00.000Z", ARCHIVE_DATE);
    }
    let rows = archive_list().await;
    let mut ids = rows
        .iter()
        .map(|row| row["sessionId"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, (0..500).map(|i| format!("saved-{i:03}")).collect::<Vec<_>>());
    let response = archive_response(json!({"id":"restore","type":"unarchive_session","sessionId":"tail"})).await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["session"]["sessionId"], "tail");
    assert!(fixture.root.path().join("sessions/tail.jsonl").is_file());
    assert!(!std::path::Path::new(&last.to_utf8_lossy()).exists());
}

#[tokio::test]
async fn native_gap_archive_disjoint_ids_do_not_retire_listeners() {
    use pi_coding_agent::core::session_control_db::read_runtime_mailbox_listener;
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let active = fixture.write_session("active.jsonl", "active", ArchiveRow::Main);
    fixture.write_archive("saved.jsonl", "saved", ArchiveRow::Main);
    // Excluded archive rows must not cause an active directory reconciliation either.
    fixture.write_archive("empty.jsonl", "active", ArchiveRow::Empty);
    fixture.write_archive("child.jsonl", "active", ArchiveRow::Child);
    let address = RuntimeMailboxAddress {
        session_id: "active".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &fixture.db,
        &address,
        i32::MAX as u32,
        Some(&active),
        Default::default(),
    )
    .unwrap();
    let before = read_runtime_mailbox_listener(&fixture.db, &address).unwrap().unwrap();
    assert_eq!(archive_list().await[0]["sessionId"], "saved");
    assert_unarchive_error(json!("active"), "not_found", "No archived session has this ID").await;
    assert_eq!(
        read_runtime_mailbox_listener(&fixture.db, &address)
            .unwrap()
            .unwrap()
            .pid,
        before.pid
    );
    let result = archive_response(json!({"id":"active","type":"list_sessions","includeEnded":true})).await;
    assert_eq!(result["success"], true);
    assert!(read_runtime_mailbox_listener(&fixture.db, &address).unwrap().is_none());
}

#[tokio::test]
async fn native_gap_unarchive_validates_id_and_reports_missing() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_archive("saved.jsonl", "saved", ArchiveRow::Main);
    assert_unarchive_error(json!(42), "invalid_request", "sessionId must be a string").await;
    assert_unarchive_error(json!("missing"), "not_found", "No archived session has this ID").await;
    let response = archive_response(json!({"id":"restore","type":"unarchive_session"})).await;
    assert_eq!(
        response["error"],
        json!({"code":"invalid_request","message":"sessionId must be a string"})
    );
    assert_eq!(response["success"], false);
    assert_eq!(archive_list().await[0]["sessionId"], "saved");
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
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters {
            sessions: 3,
            questions: 4,
        })),
        publish_updates: Arc::new(|| {}),
        hub: Arc::new(Mutex::new(None)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
        crashed_sessions: None,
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
    }
}

fn worker_state(setup: WorkerSetup) -> Worker {
    let session_path =
        matches!(setup, WorkerSetup::ManagedRunning).then(|| JsString::from("/tmp/server-managed-session.jsonl"));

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
        direct_questions: IndexMap::new(),
        pending_dialogs: IndexMap::new(),
        answered_direct_questions: IndexMap::new(),
        stderr: JsString::default(),
        tool_session: false,
        tool_owner: None,
        remote_tool_grant_hash: None,
        spawn_error: false,
        pid: None,
        process_identity: None,
        message_updates: Default::default(),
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
        hub: Arc::new(Mutex::new(None)),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: false,
        hub_request: Mutex::new(None),
        crashed_sessions: None,
        restoring: Default::default(),
        logins: Default::default(),
        devices: None,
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

#[tokio::test]
async fn move_receive_discards_partial_files_on_incomplete_commit_and_abort() {
    let root = tempfile::tempdir().unwrap();
    let env: Vec<_> = move_receive_environment(root.path())
        .into_iter()
        .map(|(name, path)| (name, path.display().to_string()))
        .collect();
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let _environment = EnvironmentGuard::new(&env);
    let metadata = json!({"sessionPath":"/source/s.jsonl","id":"moved-session","cwd":"/project",
        "createdAt":"2026-01-01T00:00:00.000Z","modifiedAt":"2026-01-01T00:00:00.000Z",
        "messageCount":0,"firstMessage":"","updatedAt":"2026-01-01T00:00:00.000Z"});
    let begin = json!({"id":"move-test","type":"move_session_receive","step":"begin",
        "files":[{"sourcePath":"/source/s.jsonl","size":10,"metadata":metadata}]});
    for ending in ["commit", "abort"] {
        let begun = native_hub_link_response(&begin).await;
        assert_eq!(begun["success"], true, "{begun}");
        let transfer = begun["data"]["transferId"].as_str().unwrap();
        assert_eq!(begun["data"]["paths"], json!([root.path().join("sessions/s.jsonl")]));
        let chunk = json!({"id":"move-test","type":"move_session_receive","step":"chunk","transferId":transfer,
                    "index":0,"offset":0,"data":"YWJjZA=="});
        let accepted = native_hub_link_response(&chunk).await;
        assert_eq!(accepted["success"], true, "{accepted}");
        assert_eq!(accepted["data"], json!({"written":4}));
        let repeated = native_hub_link_response(&chunk).await;
        assert_eq!(repeated["success"], false);
        assert_eq!(
            repeated["error"],
            json!({"code":"invalid_request","message":"Expected offset 4, got 0"})
        );
        let filename = format!("s.jsonl.move-temp-{transfer}");
        assert_eq!(session_dir_entries(root.path()), vec![filename.clone()]);
        assert_eq!(
            std::fs::read(root.path().join("sessions").join(filename)).unwrap(),
            b"abcd"
        );
        let end = json!({"id":"move-test","type":"move_session_receive","step":ending,"transferId":transfer});
        let ended = native_hub_link_response(&end).await;
        let again = native_hub_link_response(&end).await;
        if ending == "commit" {
            assert_eq!(ended["success"], false);
            assert_eq!(
                ended["error"],
                json!({"code":"incomplete","message":"Received 4 of 10 bytes of /source/s.jsonl"})
            );
            assert_eq!(again["success"], false);
            assert_eq!(
                again["error"],
                json!({"code":"not_found","message":"No transfer with this transferId is open here"})
            );
        } else {
            assert_eq!(ended["success"], true);
            assert_eq!(ended["data"], json!({"aborted":true}));
            assert_eq!(again["success"], true);
            assert_eq!(again["data"], json!({"aborted":false}));
        }
        assert!(session_dir_entries(root.path()).is_empty(), "{ending} leaves no files");
    }
}
