use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "../support/oracle.rs"]
mod source_oracle;
#[path = "server_worker_grants.rs"]
mod worker_grants;

use indexmap::{IndexMap, IndexSet};
use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{UserContent, UserMessage, UserRole};
use pi_coding_agent::cli::server_command::{Client, DirectQuestion, RevisionCounters, ServerState, SharedWorker};
use pi_coding_agent::cli::server_command_handlers::{handle_command, release_client};
use pi_coding_agent::cli::server_daemon::handle_server_command;
use pi_coding_agent::cli::server_worker::{rpc_command, start_worker};
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, WritableSessionMetadata, get_control_db_path, register_runtime_mailbox_listener,
    retire_runtime_mailbox_listener, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{NewSessionOptions, SessionManager};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::runtime::Builder;

const POLLED_SESSION_PROMPT: &str = "Ask, then stop the source worker.";
const WORKER_LIFECYCLE_TEST: &str = "server_worker_lifecycle";
const GRANT_WORKER_CHECKS_TEST: &str = "grant_worker_checks";

#[path = "../support/custom_harness.rs"]
mod custom_harness;
mod grant_delivery;

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let has_argument = |name: &str| arguments.iter().any(|argument| argument == name);
    let exact = has_argument("--exact");
    if has_argument("--list") {
        let test_names = [
            WORKER_LIFECYCLE_TEST,
            grant_delivery::TEST_NAME,
            GRANT_WORKER_CHECKS_TEST,
        ];
        for name in test_names.into_iter().filter(|name| !exact || has_argument(name)) {
            custom_harness::answer_list_request(name);
        }
        return;
    }
    if has_argument("--mode") {
        run_worker();
        return;
    }
    let mut builder = if has_argument("--current-thread") {
        Builder::new_current_thread()
    } else {
        Builder::new_multi_thread()
    };
    let runtime = builder.enable_all().build().expect("test runtime builds");
    if has_argument("--daemon-server") {
        let listener_pid = std::process::id().to_string();
        let _listener_pid = ProcessEnvironment::set("PI_SERVER_WORKER_TEST_LISTENER_PID", &listener_pid);
        let status = runtime
            .block_on(handle_server_command(&["server".to_owned()], || {
                Ok(PathBuf::from(env!("CARGO_BIN_EXE_pi")))
            }))
            .expect("daemon command is handled");
        std::process::exit(status);
    }
    if has_argument(grant_delivery::TEST_NAME) {
        runtime.block_on(grant_delivery::run());
    } else if has_argument("worker_start_failure_and_daemon_shutdown_send_sigterm") {
        runtime.block_on(worker_start_failure_and_daemon_shutdown_send_sigterm());
    } else if has_argument(GRANT_WORKER_CHECKS_TEST) {
        runtime.block_on(worker_grants::run());
    } else if has_argument(WORKER_LIFECYCLE_TEST) {
        runtime.block_on(run_test());
    } else if !exact {
        runtime.block_on(run_test());
        runtime.block_on(worker_grants::run());
        runtime.block_on(grant_delivery::run());
    }
}

async fn run_test() {
    let _test_env = ProcessEnvironment::set("PI_SERVER_WORKER_TEST_VALUE", "from-overlay");
    let cwd = tempfile::tempdir().expect("worker cwd");
    let resume_path = JsString::from("/sessions/resume.jsonl");
    let name = JsString::from("worker-name");
    let worker = start_worker(
        &std::env::current_exe().unwrap(),
        JsString::from(cwd.path().display().to_string()),
        Some(resume_path.clone()),
        Some(name.clone()),
        None,
        None,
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
    dispatch_daemon_polling().await;
    worker_start_failure_and_daemon_shutdown_send_sigterm().await;

    let missing_cwd = cwd.path().join("missing");
    let failed = start_worker(
        &std::env::current_exe().unwrap(),
        JsString::from(missing_cwd.display().to_string()),
        None,
        None,
        None,
        None,
    )
    .await
    .expect("spawn failure remains a worker result");
    // Node answers the first command with the spawn error; later commands find stdin closed.
    let response = rpc_command(&failed, command("get_state"))
        .await
        .expect("spawn failure exit response");
    let spawn_error = pi_js_compat::js_json::encode_node_utf8(
        response
            .get("error")
            .and_then(JsValue::as_string)
            .expect("spawn error text"),
    );
    assert!(
        spawn_error.starts_with("spawn ") && spawn_error.ends_with(" ENOENT"),
        "{spawn_error}"
    );
    let error = rpc_command(&failed, command("get_state"))
        .await
        .expect_err("closed stdin rejects the command");
    assert_eq!(error, JsString::from("RPC worker stdin is closed"));
}

async fn worker_start_failure_and_daemon_shutdown_send_sigterm() {
    let runtime_dir = tempfile::tempdir().expect("daemon runtime directory");
    let project_dir = tempfile::tempdir().expect("worker project directory");
    let agent_dir = tempfile::tempdir().expect("worker agent directory");
    let state_dir = tempfile::tempdir().expect("worker state directory");
    let home_dir = tempfile::tempdir().expect("worker home directory");
    let markers = tempfile::tempdir().expect("worker signal markers");
    let socket_path = runtime_dir.path().join("pi/server.sock");
    let mut server = Command::new(std::env::current_exe().expect("test worker executable"))
        .args(["--daemon-server", "--current-thread"])
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env(pi_coding_agent::config::env_agent_dir(), agent_dir.path())
        .env(pi_coding_agent::config::env_state_dir(), state_dir.path())
        .env("HOME", home_dir.path())
        .env("PI_SERVER_WORKER_SIGNAL_MARKERS", markers.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("daemon test process starts");
    wait_for_daemon_socket(&mut server, &socket_path).await;
    let socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon accepts connection");
    let mut client = DaemonClient::new(socket);
    let failed = start_signal_worker(&mut client, project_dir.path(), "failed").await;
    assert_eq!(failed.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        failed
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("RPC worker did not report a session ID"))
    );
    let started = start_signal_worker(&mut client, project_dir.path(), "running").await;
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    drop(client);
    stop_daemon(&mut server).await;
    let failed_marker = markers.path().join("failed");
    let running_marker = markers.path().join("running");
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while !failed_marker.exists() || !running_marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let failed_signal = std::fs::read_to_string(failed_marker).ok();
    let running_signal = std::fs::read_to_string(running_marker).ok();
    assert_eq!(
        [failed_signal.as_deref(), running_signal.as_deref()],
        [Some("SIGTERM"), Some("SIGTERM")]
    );
}

async fn start_signal_worker(client: &mut DaemonClient, cwd: &Path, name: &str) -> JsValue {
    let (response, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String(name.into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd.display().to_string().into())),
            ("name", JsValue::String(name.into())),
        ]),
        name,
    )
    .await;
    response
}

async fn dispatch_daemon_polling() {
    let runtime_dir = tempfile::tempdir().expect("daemon runtime directory");
    let project_dir = tempfile::tempdir().expect("worker project directory");
    let agent_dir = tempfile::tempdir().expect("worker agent directory");
    let state_dir = tempfile::tempdir().expect("worker state directory");
    let home_dir = tempfile::tempdir().expect("worker home directory");
    let session_file = state_dir.path().join("sessions/daemon-worker.jsonl");
    let socket_path = runtime_dir.path().join("pi/server.sock");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let rename_capture = tempfile::NamedTempFile::new().expect("rename request capture path");
    let executable = std::env::current_exe().expect("test worker executable");
    let mut server = Command::new(executable)
        .arg("--daemon-server")
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home_dir.path())
        .env("PI_SERVER_WORKER_TEST_SESSION_FILE", &session_file)
        .env("PI_SERVER_WORKER_TEST_SESSION_ID", "daemon-worker")
        .env("PI_SERVER_WORKER_TEST_VALUE", "from-overlay")
        .env("PI_SERVER_WORKER_TEST_PERSIST_SESSION", "1")
        .env("PI_SERVER_WORKER_TEST_RENAME_FAIL", "1")
        .env("PI_SERVER_WORKER_RENAME_CAPTURE", rename_capture.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("daemon test process starts");
    wait_for_daemon_socket(&mut server, &socket_path).await;

    let socket = UnixStream::connect(&socket_path)
        .await
        .expect("daemon accepts a client");
    let mut client = DaemonClient::new(socket);
    assert_daemon_handshake(&mut client).await;

    let (started, session_id, runtime_id, started_event) =
        start_polled_daemon_worker(&mut client, project_dir.path()).await;

    let session_file = JsString::from(session_file.display().to_string());
    let worker_cwd = JsString::from(project_dir.path().display().to_string());
    verify_active_worker_updates(
        &mut client,
        ActiveWorkerUpdateContext {
            started_response: &started,
            started_event: &started_event,
            socket_path: &socket_path,
            session_id: &session_id,
            runtime_id: &runtime_id,
            session_file: &session_file,
            worker_cwd: &worker_cwd,
        },
    )
    .await;
    verify_worker_rename_after_polling(
        &mut client,
        WorkerRenameProcessPaths {
            project_dir: project_dir.path(),
            agent_dir: agent_dir.path(),
            state_dir: state_dir.path(),
            home_dir: home_dir.path(),
            capture_path: rename_capture.path(),
            socket_path: &socket_path,
        },
    )
    .await;
    drop(client);
    stop_daemon(&mut server).await;
}

async fn assert_daemon_handshake(client: &mut DaemonClient) {
    for (id, request) in [
        (
            "hello",
            JsValue::object([
                ("id", JsValue::String("hello".into())),
                ("type", JsValue::String("hello".into())),
                ("version", JsValue::Number(1.0)),
            ]),
        ),
        (
            "sessions",
            JsValue::object([
                ("id", JsValue::String("sessions".into())),
                ("type", JsValue::String("list_sessions".into())),
            ]),
        ),
        (
            "questions",
            JsValue::object([
                ("id", JsValue::String("questions".into())),
                ("type", JsValue::String("list_questions".into())),
            ]),
        ),
    ] {
        let (response, _) = send_daemon_command(client, request, id).await;
        assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    }
}

async fn start_polled_daemon_worker(
    client: &mut DaemonClient,
    project_dir: &Path,
) -> (JsValue, JsString, JsString, JsValue) {
    let (started, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("start".into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(project_dir.display().to_string().into())),
        ]),
        "start",
    )
    .await;
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    let started_session = started
        .get("data")
        .and_then(|data| data.get("session"))
        .expect("start response has the worker session");
    let session_id = started_session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .expect("worker session ID")
        .clone();
    let runtime_id = started_session
        .get("runtimeInstanceId")
        .and_then(JsValue::as_string)
        .expect("worker runtime ID")
        .clone();
    let started_event = wait_for_session_update(client, &session_id, is_owned_running_session).await;
    assert!(
        started_event
            .get("session")
            .expect("owned session update")
            .get("firstMessage")
            .is_none()
    );
    (started, session_id, runtime_id, started_event)
}

struct WorkerRenameProcessPaths<'a> {
    project_dir: &'a Path,
    agent_dir: &'a Path,
    state_dir: &'a Path,
    home_dir: &'a Path,
    capture_path: &'a Path,
    socket_path: &'a Path,
}

async fn verify_worker_rename_after_polling(client: &mut DaemonClient, paths: WorkerRenameProcessPaths<'_>) {
    let (session_id, runtime_id, session_path) = start_rename_worker(client, paths.project_dir).await;
    let state_env = pi_coding_agent::config::env_state_dir();
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (state_env.as_str(), OsString::from(paths.state_dir.as_os_str())),
        (agent_env.as_str(), OsString::from(paths.agent_dir.as_os_str())),
        ("HOME", OsString::from(paths.home_dir.as_os_str())),
    ];
    let mut source = source_oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    let cwd = JsString::from(paths.project_dir.display().to_string());
    let mut rename_context = WorkerRenameContext {
        source: &mut source,
        capture_path: paths.capture_path,
        session_id: &session_id,
        runtime_id: &runtime_id,
        session_path: &session_path,
        cwd: &cwd,
    };
    for (request_number, name, expected_success) in [(1, "  Accepted  ", true), (2, "Refused", false), (3, "", true)] {
        assert_worker_rename(client, &mut rename_context, request_number, name, expected_success).await;
    }
    verify_large_separator_snapshot(client, paths.socket_path, &session_id, &runtime_id).await;
}

async fn verify_large_separator_snapshot(
    client: &mut DaemonClient,
    socket_path: &Path,
    session_id: &JsString,
    runtime_id: &JsString,
) {
    let attach = |id: &str, mode: &str| {
        JsValue::object([
            ("id", JsValue::String(id.into())),
            ("type", JsValue::String("attach_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("mode", JsValue::String(mode.into())),
        ])
    };
    let (attached, _) = send_daemon_command(client, attach("separator-control", "control"), "separator-control").await;
    assert_eq!(attached.get("success"), Some(&JsValue::Bool(true)));
    let (response, mut events) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("separator-event".into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String("emit_separator_snapshot".into()))]),
            ),
        ]),
        "separator-event",
    )
    .await;
    assert_eq!(response.get("success"), Some(&JsValue::Bool(true)));
    let event = wait_for_daemon_event(client, &mut events, "session_event").await;
    assert_eq!(event.get("event"), Some(&separator_message_event()));
    let mut observer = DaemonClient::new(UnixStream::connect(socket_path).await.unwrap());
    let (snapshot, _) = send_daemon_command(
        &mut observer,
        attach("separator-observer", "observe"),
        "separator-observer",
    )
    .await;
    assert_eq!(snapshot.get("success"), Some(&JsValue::Bool(true)));
    let messages = snapshot
        .get("data")
        .and_then(|data| data.get("snapshot"))
        .and_then(|snapshot| snapshot.get("get_messages"))
        .and_then(|data| data.get("messages"));
    assert_eq!(messages, Some(&separator_messages()));
}

async fn start_rename_worker(client: &mut DaemonClient, cwd: &Path) -> (JsString, JsString, JsString) {
    let (started, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("rename-worker-start".into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd.display().to_string().into())),
        ]),
        "rename-worker-start",
    )
    .await;
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    let session = started
        .get("data")
        .and_then(|data| data.get("session"))
        .expect("renamed worker session summary");
    let session_id = session
        .get("sessionId")
        .and_then(JsValue::as_string)
        .expect("renamed worker session ID")
        .clone();
    let runtime_id = session
        .get("runtimeInstanceId")
        .and_then(JsValue::as_string)
        .expect("renamed worker runtime ID")
        .clone();
    let session_path = session
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .expect("renamed worker session path")
        .clone();
    (session_id, runtime_id, session_path)
}

struct ActiveWorkerUpdateContext<'a> {
    started_response: &'a JsValue,
    started_event: &'a JsValue,
    socket_path: &'a Path,
    session_id: &'a JsString,
    runtime_id: &'a JsString,
    session_file: &'a JsString,
    worker_cwd: &'a JsString,
}

struct WorkerRenameContext<'a> {
    source: &'a mut source_oracle::TsOracle,
    capture_path: &'a Path,
    session_id: &'a JsString,
    runtime_id: &'a JsString,
    session_path: &'a JsString,
    cwd: &'a JsString,
}

async fn verify_active_worker_updates(client: &mut DaemonClient, context: ActiveWorkerUpdateContext<'_>) {
    let ActiveWorkerUpdateContext {
        started_response,
        started_event,
        socket_path,
        session_id,
        runtime_id,
        session_file,
        worker_cwd,
    } = context;
    let (archive_active, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("archive-active".into())),
            ("type", JsValue::String("archive_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
        ]),
        "archive-active",
    )
    .await;
    assert_eq!(archive_active.get("success").and_then(JsValue::as_bool), Some(false));
    assert_eq!(
        archive_active
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("running"))
    );
    assert_eq!(
        archive_active
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Stop the session before archiving it"))
    );

    verify_worker_attach_and_rpc(client, socket_path, session_id, runtime_id, session_file, worker_cwd).await;
    verify_daemon_question_polling(
        client,
        started_response,
        started_event,
        &archive_active,
        socket_path,
        session_id,
        runtime_id,
    )
    .await;
}

async fn verify_daemon_question_polling(
    client: &mut DaemonClient,
    started_response: &JsValue,
    started_event: &JsValue,
    archive_active: &JsValue,
    socket_path: &Path,
    session_id: &JsString,
    runtime_id: &JsString,
) {
    let (rpc, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("emit-question".into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String("emit_question".into()))]),
            ),
        ]),
        "emit-question",
    )
    .await;
    assert_eq!(rpc.get("success").and_then(JsValue::as_bool), Some(true));
    let pending_question = wait_for_question_update(client, session_id, "pending").await;
    assert_eq!(pending_question.get("revision").and_then(JsValue::as_f64), Some(1.0));
    let pending = pending_question.get("question").expect("pending question summary");
    assert_eq!(
        pending.get("state").and_then(JsValue::as_string),
        Some(&JsString::from("pending"))
    );
    let question_id = pending.get("questionId").expect("question ID").clone();
    let (listed, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("sessions-after-prompt".into())),
            ("type", JsValue::String("list_sessions".into())),
        ]),
        "sessions-after-prompt",
    )
    .await;
    assert_eq!(listed.get("success").and_then(JsValue::as_bool), Some(true));
    let sessions = listed
        .get("data")
        .and_then(|data| data.get("sessions"))
        .and_then(JsValue::as_array)
        .expect("session list after prompt");
    let updated_summary = sessions
        .iter()
        .find(|session| session.get("sessionId").and_then(JsValue::as_string) == Some(session_id))
        .expect("prompted session remains listed");
    assert_eq!(
        updated_summary.get("firstMessage").and_then(JsValue::as_string),
        Some(&JsString::from(POLLED_SESSION_PROMPT))
    );
    let message_updated = wait_for_session_update(client, session_id, |session| {
        is_owned_running_session(session) && field_is(session, "firstMessage", POLLED_SESSION_PROMPT)
    })
    .await;

    let release_projection = verify_client_release(client, socket_path, session_id, runtime_id).await;
    let (stopped, ended_session, removed_session) =
        stop_and_delete_polled_question_session(client, session_id, runtime_id, &question_id).await;
    let abrupt_exit = verify_abrupt_worker_exit_with_real_pi().await;

    let mut daemon_oracle = source_oracle::TsOracle::spawn(
        "server-daemon-poll-oracle.ts",
        "packages/coding-agent/src/cli/server-daemon.ts",
    );
    let expected = daemon_oracle.request(&JsValue::object(Vec::<(&str, JsValue)>::new()));
    assert_frozen_daemon_command_responses(
        &expected,
        archive_active,
        started_response,
        &stopped,
        &release_projection,
        &abrupt_exit,
        session_id,
    );
    assert_polled_daemon_streams(
        client,
        session_id,
        [started_event, &message_updated, &ended_session, &removed_session],
        &expected,
        updated_summary,
    );
}

fn assert_frozen_daemon_command_responses(
    expected: &JsValue,
    archive_active: &JsValue,
    started_response: &JsValue,
    stopped: &JsValue,
    release_projection: &JsValue,
    abrupt_exit: &JsValue,
    session_id: &JsString,
) {
    assert_eq!(
        stringify_lossless(archive_active),
        stringify_lossless(expected.get("archiveActive").expect("frozen active archive response")),
        "live-worker archive rejection matches the frozen daemon"
    );
    assert_eq!(
        stringify_lossless(&project_command_session_response(started_response, session_id)),
        stringify_lossless(expected.get("start").expect("frozen successful start response")),
        "successful start response session summary matches the frozen daemon"
    );
    assert_eq!(
        stringify_lossless(&project_command_session_response(stopped, session_id)),
        stringify_lossless(expected.get("stop").expect("frozen successful stop response")),
        "successful stop response session summary matches the frozen daemon"
    );
    assert_eq!(
        stringify_lossless(release_projection),
        stringify_lossless(expected.get("release").expect("frozen client release behavior")),
        "closing a control client releases it for a later client"
    );
    assert_eq!(
        stringify_lossless(abrupt_exit),
        stringify_lossless(expected.get("abruptExit").expect("frozen abrupt-exit state")),
        "abrupt worker exit removes ownership and preserves the ended session"
    );
}

async fn stop_and_delete_polled_question_session(
    client: &mut DaemonClient,
    session_id: &JsString,
    runtime_id: &JsString,
    question_id: &JsValue,
) -> (JsValue, JsValue, JsValue) {
    let (stopped, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("stop".into())),
            ("type", JsValue::String("stop_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        ]),
        "stop",
    )
    .await;
    assert_eq!(stopped.get("success").and_then(JsValue::as_bool), Some(true));
    let ended_session =
        wait_for_session_update(client, session_id, |session| field_is(session, "status", "ended")).await;
    let cancelled_question = wait_for_question_update(client, session_id, "cancelled").await;
    assert_eq!(cancelled_question.get("revision").and_then(JsValue::as_f64), Some(2.0));
    let cancelled = cancelled_question.get("question").expect("cancelled question summary");
    assert_eq!(cancelled.get("questionId"), Some(question_id));
    assert_eq!(
        cancelled.get("state").and_then(JsValue::as_string),
        Some(&JsString::from("cancelled"))
    );
    assert_eq!(cancelled.get("answerable").and_then(JsValue::as_bool), Some(false));

    let (deleted, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("delete-ended".into())),
            ("type", JsValue::String("delete_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
        ]),
        "delete-ended",
    )
    .await;
    assert_eq!(deleted.get("success").and_then(JsValue::as_bool), Some(true));
    let removed_session = wait_for_poll_event(client, |event| {
        field_is(event, "type", "session_removed")
            && event.get("sessionId").and_then(JsValue::as_string) == Some(session_id)
    })
    .await;
    (stopped, ended_session, removed_session)
}

fn assert_polled_daemon_streams(
    client: &DaemonClient,
    session_id: &JsString,
    checkpoint_events: [&JsValue; 4],
    expected: &JsValue,
    updated_summary: &JsValue,
) {
    let actual_session_stream = client
        .poll_events
        .iter()
        .filter(|event| is_session_poll_event(event))
        .map(|event| project_session_event(event, session_id))
        .collect::<Vec<_>>();
    let actual_checkpoint_revisions =
        checkpoint_events.map(|event| event.get("revision").expect("checkpoint revision").clone());
    let actual_sessions = settled_session_projection(&actual_session_stream, &actual_checkpoint_revisions);
    let expected_session_stream = expected
        .get("sessions")
        .and_then(JsValue::as_array)
        .expect("frozen session event stream");
    let expected_checkpoint_revisions = expected
        .get("sessionCheckpoints")
        .and_then(JsValue::as_array)
        .expect("frozen session checkpoint revisions");
    let expected_sessions = settled_session_projection(expected_session_stream, expected_checkpoint_revisions);
    let actual_questions = JsValue::Array(
        client
            .poll_events
            .iter()
            .filter(|event| field_is(event, "type", "question_updated"))
            .map(|event| project_question_event(event, session_id))
            .collect(),
    );
    let actual_summary = JsValue::object([(
        "firstMessage",
        updated_summary
            .get("firstMessage")
            .expect("prompt first message")
            .clone(),
    )]);
    assert_eq!(
        stringify_lossless(&actual_summary),
        stringify_lossless(expected.get("summary").expect("frozen prompted session summary")),
        "Rust and frozen daemon list the same prompt metadata"
    );
    assert_eq!(
        stringify_lossless(&actual_sessions),
        stringify_lossless(&expected_sessions),
        "settled session update and removal frames match the frozen daemon process"
    );
    assert_eq!(
        stringify_lossless(&actual_questions),
        stringify_lossless(expected.get("questions").expect("frozen question events")),
        "pending and cancelled question frames match the frozen daemon process"
    );
}

async fn verify_worker_attach_and_rpc(
    client: &mut DaemonClient,
    socket_path: &Path,
    session_id: &JsString,
    runtime_id: &JsString,
    session_file: &JsString,
    worker_cwd: &JsString,
) {
    let source_state = tempfile::tempdir().expect("source oracle state directory");
    let source_agent = tempfile::tempdir().expect("source oracle agent directory");
    let source_home = tempfile::tempdir().expect("source oracle home directory");
    let state_env = pi_coding_agent::config::env_state_dir();
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let source_env = [
        (state_env.as_str(), OsString::from(source_state.path().as_os_str())),
        (agent_env.as_str(), OsString::from(source_agent.path().as_os_str())),
        ("HOME", OsString::from(source_home.path().as_os_str())),
    ];
    let mut source = source_oracle::TsOracle::spawn_with_environment(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
        &source_env,
    );
    verify_frozen_worker_attach(client, &mut source, session_id, runtime_id, session_file, worker_cwd).await;

    let rpc_frame = JsValue::object([
        ("id", JsValue::String("rpc-state".into())),
        ("type", JsValue::String("session_rpc".into())),
        ("sessionId", JsValue::String(session_id.clone())),
        ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        (
            "command",
            JsValue::object([("type", JsValue::String("get_state".into()))]),
        ),
    ]);
    let rpc_worker_setup = JsValue::object([
        ("sessionId", JsValue::String(session_id.clone())),
        ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        ("sessionPath", JsValue::String(session_file.clone())),
        ("cwd", JsValue::String(worker_cwd.clone())),
        ("testEnv", JsValue::String("from-overlay".into())),
        ("attachmentMode", JsValue::String("control".into())),
        ("requestNumber", JsValue::Number(4.0)),
        (
            "rpcResponses",
            JsValue::Array(vec![JsValue::String("get_state".into())]),
        ),
    ]);
    let source_rpc = source.request(&JsValue::object([
        ("id", JsValue::Number(2.0)),
        ("frame", rpc_frame.clone()),
        ("worker", rpc_worker_setup),
    ]));
    let expected_rpc = source_rpc
        .get("result")
        .and_then(|result| result.get("responses"))
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen session RPC response");
    let (rpc_state, _) = send_daemon_command(client, rpc_frame, "rpc-state").await;
    assert_eq!(
        stringify_lossless(&rpc_state),
        stringify_lossless(expected_rpc),
        "forwarded RPC response matches the frozen worker boundary"
    );
    verify_observer_rpc(
        &mut source,
        socket_path,
        session_id,
        runtime_id,
        session_file,
        worker_cwd,
    )
    .await;
}

async fn verify_frozen_worker_attach(
    client: &mut DaemonClient,
    source: &mut source_oracle::TsOracle,
    session_id: &JsString,
    runtime_id: &JsString,
    session_file: &JsString,
    worker_cwd: &JsString,
) {
    let worker_setup = JsValue::object([
        ("sessionId", JsValue::String(session_id.clone())),
        ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        ("sessionPath", JsValue::String(session_file.clone())),
        ("cwd", JsValue::String(worker_cwd.clone())),
        ("testEnv", JsValue::String("from-overlay".into())),
        ("requestNumber", JsValue::Number(1.0)),
        (
            "rpcResponses",
            JsValue::Array(
                ["get_state", "get_messages", "get_agents"]
                    .into_iter()
                    .map(|command| JsValue::String(command.into()))
                    .collect(),
            ),
        ),
    ]);
    let attach_frame = JsValue::object([
        ("id", JsValue::String("attach".into())),
        ("type", JsValue::String("attach_session".into())),
        ("sessionId", JsValue::String(session_id.clone())),
        ("mode", JsValue::String("control".into())),
    ]);
    let source_attach = source.request(&JsValue::object([
        ("id", JsValue::Number(1.0)),
        ("frame", attach_frame.clone()),
        ("worker", worker_setup),
    ]));
    let expected_attach = source_attach
        .get("result")
        .and_then(|result| result.get("responses"))
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen attach response");
    let (attached, _) = send_daemon_command(client, attach_frame, "attach").await;
    let actual_attach_data = attached.get("data").expect("native attach data");
    let expected_attach_data = expected_attach.get("data").expect("frozen attach data");
    for key in ["runtimeInstanceId", "firstSequence", "mode", "snapshot"] {
        assert_eq!(
            actual_attach_data.get(key),
            expected_attach_data.get(key),
            "attach {key}"
        );
    }
}

async fn verify_client_release(
    client: &mut DaemonClient,
    socket_path: &Path,
    session_id: &JsString,
    runtime_id: &JsString,
) -> JsValue {
    let (detached, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("detach-before-release".into())),
            ("type", JsValue::String("detach_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
        ]),
        "detach-before-release",
    )
    .await;
    assert_eq!(detached.get("success").and_then(JsValue::as_bool), Some(true));
    // Frozen `handleDetachSession` replies `{ detached: true }`.
    assert_eq!(
        detached.get("data"),
        Some(&JsValue::object([("detached", JsValue::Bool(true))]))
    );

    let release_socket = UnixStream::connect(socket_path)
        .await
        .expect("daemon accepts the temporary control client");
    let mut release_client = DaemonClient::new(release_socket);
    let (temporary_attach, _) = send_daemon_command(
        &mut release_client,
        JsValue::object([
            ("id", JsValue::String("temporary-control-attach".into())),
            ("type", JsValue::String("attach_session".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("mode", JsValue::String("control".into())),
        ]),
        "temporary-control-attach",
    )
    .await;
    assert_eq!(temporary_attach.get("success").and_then(JsValue::as_bool), Some(true));
    drop(release_client);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let reattached = loop {
        let (response, _) = send_daemon_command(
            client,
            JsValue::object([
                ("id", JsValue::String("reattach-after-release".into())),
                ("type", JsValue::String("attach_session".into())),
                ("sessionId", JsValue::String(session_id.clone())),
                ("mode", JsValue::String("control".into())),
            ]),
            "reattach-after-release",
        )
        .await;
        if response.get("success").and_then(JsValue::as_bool) == Some(true) {
            break response;
        }
        assert_eq!(
            response
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(JsValue::as_string),
            Some(&JsString::from("controller_busy")),
            "only the unclosed control client may block reacquisition"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "server releases the closed client"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let (rpc, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("rpc-after-release".into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String("get_state".into()))]),
            ),
        ]),
        "rpc-after-release",
    )
    .await;
    assert_eq!(rpc.get("success").and_then(JsValue::as_bool), Some(true));

    JsValue::object([
        (
            "detachSucceeded",
            detached.get("success").cloned().unwrap_or(JsValue::Null),
        ),
        (
            "temporaryAttachSucceeded",
            temporary_attach.get("success").cloned().unwrap_or(JsValue::Null),
        ),
        ("reattached", project_command_session_response(&reattached, session_id)),
        ("rpc", project_rpc_response(&rpc)),
    ])
}

async fn verify_abrupt_worker_exit_with_real_pi() -> JsValue {
    let runtime_dir = tempfile::tempdir().expect("abrupt-exit runtime directory");
    let agent_dir = tempfile::tempdir().expect("abrupt-exit agent directory");
    let state_dir = tempfile::tempdir().expect("abrupt-exit state directory");
    let home_dir = tempfile::tempdir().expect("abrupt-exit home directory");
    let workspace_dir = tempfile::tempdir().expect("abrupt-exit workspace directory");
    let session_dir = state_dir.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("create abrupt-exit session directory");
    let (session_id, cwd) = seed_abrupt_exit_session(&session_dir, state_dir.path(), workspace_dir.path());

    let socket_path = runtime_dir.path().join("pi/server.sock");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let session_env = pi_coding_agent::config::env_session_dir();
    let mut server = Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env(&session_env, &session_dir)
        .env("HOME", home_dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("real pi server starts for abrupt-exit proof");
    let server_pid = server.id().expect("real pi server process ID");
    wait_for_daemon_socket(&mut server, &socket_path).await;
    let socket = UnixStream::connect(&socket_path)
        .await
        .expect("real pi daemon accepts the abrupt-exit client");
    let mut client = DaemonClient::new(socket);
    let (listed_before_start, _) = send_daemon_command(
        &mut client,
        JsValue::object([
            ("id", JsValue::String("sessions-before-abrupt-exit".into())),
            ("type", JsValue::String("list_sessions".into())),
        ]),
        "sessions-before-abrupt-exit",
    )
    .await;
    assert_eq!(
        listed_before_start.get("success").and_then(JsValue::as_bool),
        Some(true)
    );
    let (started, mut start_events) = send_daemon_command(
        &mut client,
        JsValue::object([
            ("id", JsValue::String("start-abrupt-exit".into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd)),
            ("resumeSessionId", JsValue::String(session_id.clone())),
        ]),
        "start-abrupt-exit",
    )
    .await;
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    let started_session = started
        .get("data")
        .and_then(|data| data.get("session"))
        .expect("real pi start response has the worker session");
    assert_eq!(
        started_session.get("sessionId"),
        Some(&JsValue::String(session_id.clone()))
    );
    let started_event = wait_for_daemon_event(&mut client, &mut start_events, "session_updated").await;
    assert_eq!(
        started_event
            .get("session")
            .and_then(|session| session.get("status"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("running"))
    );

    let actual = kill_worker_and_read_ended_session(&mut client, &mut start_events, &session_id, server_pid).await;
    drop(client);
    stop_daemon(&mut server).await;
    actual
}

fn seed_abrupt_exit_session(session_dir: &Path, state_dir: &Path, workspace_dir: &Path) -> (JsString, JsString) {
    let session_id = JsString::from("abrupt-exit-session");
    let cwd = JsString::from(workspace_dir.display().to_string());
    let session_directory = JsString::from(session_dir.display().to_string());
    let mut session_manager = SessionManager::create(
        &cwd,
        Some(&session_directory),
        Some(NewSessionOptions {
            id: Some(session_id.clone()),
            ..Default::default()
        }),
    )
    .expect("create persisted abrupt-exit session");
    let control_db_path = get_control_db_path(state_dir.display().to_string());
    session_manager
        .set_metadata_control_db_path(Some(&control_db_path), Default::default())
        .expect("bind abrupt-exit session to the control database");
    session_manager
        .append_message(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("Abrupt exit parity fixture.")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .expect("persist abrupt-exit first message");
    drop(session_manager);
    (session_id, cwd)
}

async fn kill_worker_and_read_ended_session(
    client: &mut DaemonClient,
    start_events: &mut Vec<JsValue>,
    session_id: &JsString,
    server_pid: u32,
) -> JsValue {
    let worker_pid = find_direct_worker_pid(server_pid);
    let kill_status = std::process::Command::new("kill")
        .args(["-KILL", &worker_pid.to_string()])
        .status()
        .expect("kill real pi worker");
    assert!(kill_status.success(), "real pi worker accepts SIGKILL");
    let _exit_event = wait_for_worker_exit_event(client, start_events, session_id).await;
    let (listed, _) = send_daemon_command(
        client,
        JsValue::object([
            ("id", JsValue::String("list-after-abrupt-exit".into())),
            ("type", JsValue::String("list_sessions".into())),
        ]),
        "list-after-abrupt-exit",
    )
    .await;
    assert_eq!(listed.get("success").and_then(JsValue::as_bool), Some(true));
    let summary = listed
        .get("data")
        .and_then(|data| data.get("sessions"))
        .and_then(JsValue::as_array)
        .and_then(|sessions| {
            sessions
                .iter()
                .find(|summary| summary.get("sessionId").and_then(JsValue::as_string) == Some(session_id))
        })
        .expect("session list retains the abruptly exited transcript");
    JsValue::object([("summary", project_session_summary(summary, session_id))])
}

async fn wait_for_worker_exit_event(
    client: &mut DaemonClient,
    events: &mut Vec<JsValue>,
    session_id: &JsString,
) -> JsValue {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(index) = events
            .iter()
            .position(|event| is_stopped_session_update(event, session_id))
        {
            return events.remove(index);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "daemon publishes worker exit state"
        );
        events.push(read_daemon_frame(client).await);
    }
}

fn is_stopped_session_update(event: &JsValue, session_id: &JsString) -> bool {
    if event.get("type").and_then(JsValue::as_string) != Some(&JsString::from("session_updated")) {
        return false;
    }
    if event
        .get("session")
        .and_then(|session| session.get("sessionId"))
        .and_then(JsValue::as_string)
        != Some(session_id)
    {
        return false;
    }
    event
        .get("session")
        .and_then(|session| session.get("status"))
        .and_then(JsValue::as_string)
        != Some(&JsString::from("running"))
}

fn find_direct_worker_pid(parent_pid: u32) -> u32 {
    let output = std::process::Command::new("ps")
        .args(["-A", "-o", "ppid=,pid="])
        .output()
        .expect("list worker process parents");
    assert!(output.status.success(), "process list command succeeds");
    let process_list = String::from_utf8(output.stdout).expect("process list is UTF-8");
    let children = process_list
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let candidate_parent = fields.next()?.parse::<u32>().ok()?;
            let child = fields.next()?.parse::<u32>().ok()?;
            (candidate_parent == parent_pid).then_some(child)
        })
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 1, "daemon owns one worker process");
    children[0]
}

fn project_session_summary(session: &JsValue, session_id: &JsString) -> JsValue {
    assert_eq!(session.get("sessionId"), Some(&JsValue::String(session_id.clone())));
    let runtime_instance_id = session
        .get("runtimeInstanceId")
        .map(|_| JsValue::String("$runtime".into()))
        .unwrap_or(JsValue::Null);
    JsValue::object([
        ("sessionId", JsValue::String("$session".into())),
        ("status", session.get("status").cloned().unwrap_or(JsValue::Null)),
        ("owner", session.get("owner").cloned().unwrap_or(JsValue::Null)),
        (
            "attachment",
            session.get("attachment").cloned().unwrap_or(JsValue::Null),
        ),
        (
            "firstMessage",
            session.get("firstMessage").cloned().unwrap_or(JsValue::Null),
        ),
        ("runtimeInstanceId", runtime_instance_id),
    ])
}

fn project_command_session_response(response: &JsValue, session_id: &JsString) -> JsValue {
    let session = response
        .get("data")
        .and_then(|data| data.get("session"))
        .expect("session command response includes a summary");
    JsValue::object([
        ("success", response.get("success").cloned().unwrap_or(JsValue::Null)),
        ("session", project_session_summary(session, session_id)),
    ])
}

fn project_rpc_response(response: &JsValue) -> JsValue {
    let rpc_response = response
        .get("data")
        .and_then(|data| data.get("response"))
        .expect("RPC response includes the worker response");
    JsValue::object([
        ("success", response.get("success").cloned().unwrap_or(JsValue::Null)),
        (
            "responseCommand",
            rpc_response.get("command").cloned().unwrap_or(JsValue::Null),
        ),
        (
            "responseSuccess",
            rpc_response.get("success").cloned().unwrap_or(JsValue::Null),
        ),
    ])
}

fn project_session_event(event: &JsValue, session_id: &JsString) -> JsValue {
    let event_type = event.get("type").expect("daemon event type").clone();
    let revision = event.get("revision").expect("daemon event revision").clone();
    if event_type.as_string() == Some(&JsString::from("session_removed")) {
        assert_eq!(event.get("sessionId").and_then(JsValue::as_string), Some(session_id));
        return JsValue::object([
            ("type", event_type),
            ("revision", revision),
            ("sessionId", JsValue::String("$session".into())),
        ]);
    }
    let session = event.get("session").expect("session update payload");
    assert_eq!(session.get("sessionId").and_then(JsValue::as_string), Some(session_id));
    JsValue::object([
        ("type", event_type),
        ("revision", revision),
        (
            "session",
            JsValue::object([
                ("sessionId", JsValue::String("$session".into())),
                ("status", session.get("status").expect("session status").clone()),
                ("owner", session.get("owner").expect("session owner").clone()),
                (
                    "attachment",
                    session.get("attachment").expect("session attachment").clone(),
                ),
                (
                    "firstMessage",
                    session.get("firstMessage").cloned().unwrap_or(JsValue::Null),
                ),
            ]),
        ),
    ])
}

fn settled_session_projection(stream: &[JsValue], checkpoints: &[JsValue]) -> JsValue {
    assert_eq!(checkpoints.len(), 4, "start, prompt, stop, delete checkpoints");
    let mut settled = Vec::new();
    for (index, raw) in stream.iter().enumerate() {
        let raw_revision = raw.get("revision").expect("raw session revision");
        assert_eq!(
            raw_revision,
            &JsValue::Number((index + 1) as f64),
            "every published revision is contiguous"
        );
        let is_checkpoint = checkpoints.get(settled.len()) == Some(raw_revision);
        // Only the timer-dependent count of intervening updates differs across runtimes.
        // Each raw revision is checked above; compare the settled frames in checkpoint order.
        let ordinal = settled.len() + usize::from(is_checkpoint);
        let mut frame = raw.clone();
        frame
            .as_object_mut()
            .expect("session event object")
            .insert("revision".into(), JsValue::Number(ordinal as f64));
        if is_checkpoint {
            settled.push(frame);
        } else {
            assert_intervening_session_event(&frame, &settled);
        }
    }
    assert_eq!(
        settled.len(),
        checkpoints.len(),
        "all checkpoints occur in revision order"
    );
    JsValue::Array(settled)
}

fn assert_intervening_session_event(frame: &JsValue, settled: &[JsValue]) {
    assert!(
        field_is(frame, "type", "session_updated"),
        "unexpected extra session event: {frame:?}"
    );
    if settled.last() == Some(frame) {
        return; // Other, unprojected metadata changed without a new settled state.
    }
    let first_message = match settled.len() {
        0 => JsValue::Null,
        2 => JsValue::String(POLLED_SESSION_PROMPT.into()),
        _ => panic!("unexpected session state between checkpoints: {frame:?}"),
    };
    let external_running = JsValue::object([
        ("sessionId", JsValue::String("$session".into())),
        ("status", JsValue::String("running".into())),
        ("owner", JsValue::String("external".into())),
        ("attachment", JsValue::String("terminal".into())),
        ("firstMessage", first_message),
    ]);
    assert_eq!(
        frame.get("session"),
        Some(&external_running),
        "only startup/stop ownership transitions may intervene"
    );
}

fn project_question_event(event: &JsValue, session_id: &JsString) -> JsValue {
    let question = event.get("question").expect("question update payload");
    assert_eq!(question.get("sessionId").and_then(JsValue::as_string), Some(session_id));
    JsValue::object([
        ("type", event.get("type").expect("question event type").clone()),
        (
            "revision",
            event.get("revision").expect("question event revision").clone(),
        ),
        (
            "question",
            JsValue::object([
                ("questionId", JsValue::String("$question".into())),
                ("sessionId", JsValue::String("$session".into())),
                ("state", question.get("state").expect("question state").clone()),
                (
                    "answerable",
                    question.get("answerable").expect("question answerability").clone(),
                ),
            ]),
        ),
    ])
}

async fn verify_observer_rpc(
    source: &mut source_oracle::TsOracle,
    socket_path: &Path,
    session_id: &JsString,
    runtime_id: &JsString,
    session_file: &JsString,
    worker_cwd: &JsString,
) {
    let worker = |request_number, attachment_mode: Option<&str>, rpc_responses: &[&str]| {
        let mut fields = vec![
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            ("sessionPath", JsValue::String(session_file.clone())),
            ("cwd", JsValue::String(worker_cwd.clone())),
            ("testEnv", JsValue::String("from-overlay".into())),
            ("requestNumber", JsValue::Number(request_number)),
            (
                "rpcResponses",
                JsValue::Array(
                    rpc_responses
                        .iter()
                        .map(|command| JsValue::String((*command).into()))
                        .collect(),
                ),
            ),
        ];
        if let Some(mode) = attachment_mode {
            fields.push(("attachmentMode", JsValue::String(mode.into())));
        }
        JsValue::object(fields)
    };
    let attach_frame = JsValue::object([
        ("id", JsValue::String("observer-attach".into())),
        ("type", JsValue::String("attach_session".into())),
        ("sessionId", JsValue::String(session_id.clone())),
        ("mode", JsValue::String("observe".into())),
    ]);
    let source_attach = source.request(&JsValue::object([
        ("id", JsValue::Number(3.0)),
        ("frame", attach_frame.clone()),
        (
            "worker",
            worker(5.0, None, &["get_state", "get_messages", "get_agents"]),
        ),
    ]));
    let expected_attach = source_attach
        .get("result")
        .and_then(|result| result.get("responses"))
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen observer attach response");
    let socket = UnixStream::connect(socket_path)
        .await
        .expect("daemon accepts observer client");
    let mut observer = DaemonClient::new(socket);
    let (attached, _) = send_daemon_command(&mut observer, attach_frame, "observer-attach").await;
    let actual_data = attached.get("data").expect("observer attach data");
    let expected_data = expected_attach.get("data").expect("frozen observer attach data");
    for key in ["runtimeInstanceId", "firstSequence", "mode", "snapshot"] {
        assert_eq!(actual_data.get(key), expected_data.get(key), "observer attach {key}");
    }

    let allowed_commands = [
        "get_state",
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ];
    for (index, command_type) in allowed_commands.iter().enumerate() {
        let request_id = format!("observer-{command_type}");
        let frame = JsValue::object([
            ("id", JsValue::String(request_id.clone().into())),
            ("type", JsValue::String("session_rpc".into())),
            ("sessionId", JsValue::String(session_id.clone())),
            ("runtimeInstanceId", JsValue::String(runtime_id.clone())),
            (
                "command",
                JsValue::object([("type", JsValue::String((*command_type).into()))]),
            ),
        ]);
        let source_rpc = source.request(&JsValue::object([
            ("id", JsValue::Number((4 + index) as f64)),
            ("frame", frame.clone()),
            ("worker", worker(8.0 + index as f64, Some("observe"), &[command_type])),
        ]));
        let expected_rpc = source_rpc
            .get("result")
            .and_then(|result| result.get("responses"))
            .and_then(JsValue::as_array)
            .and_then(|responses| responses.first())
            .expect("frozen observer RPC response");
        let (response, _) = send_daemon_command(&mut observer, frame, &request_id).await;
        assert_eq!(
            stringify_lossless(&response),
            stringify_lossless(expected_rpc),
            "observer RPC for {command_type} matches the frozen handler"
        );
    }
}

async fn assert_worker_rename(
    client: &mut DaemonClient,
    context: &mut WorkerRenameContext<'_>,
    previous_request_number: u64,
    name: &str,
    expected_success: bool,
) {
    let request_id = if expected_success { "rename-ok" } else { "rename" };
    let command_type = if name.trim().is_empty() {
        "clear_session_name"
    } else {
        "set_session_name"
    };
    let frame = JsValue::object([
        ("id", JsValue::String(request_id.into())),
        ("type", JsValue::String("rename_session".into())),
        ("sessionId", JsValue::String(context.session_id.clone())),
        ("name", JsValue::String(name.into())),
    ]);
    let expected = expected_worker_rename(context, &frame, previous_request_number, command_type, expected_success);

    let (response, _) = send_daemon_command(client, frame, request_id).await;
    assert_worker_rename_response(&response, &expected.response, name, expected_success);
    assert_eq!(
        std::fs::read_to_string(context.capture_path).expect("read captured worker rename request"),
        expected.request_line
    );
}

struct FrozenWorkerRename {
    response: JsValue,
    request_line: String,
}

fn expected_worker_rename(
    context: &mut WorkerRenameContext<'_>,
    frame: &JsValue,
    request_number: u64,
    command_type: &str,
    expected_success: bool,
) -> FrozenWorkerRename {
    let mut worker_fields = vec![
        ("sessionId", JsValue::String(context.session_id.clone())),
        ("runtimeInstanceId", JsValue::String(context.runtime_id.clone())),
        ("sessionPath", JsValue::String(context.session_path.clone())),
        ("cwd", JsValue::String(context.cwd.clone())),
        ("requestNumber", JsValue::Number(request_number as f64)),
    ];
    if expected_success {
        worker_fields.push((
            "rpcResponses",
            JsValue::Array(vec![JsValue::String(command_type.into())]),
        ));
    } else {
        worker_fields.push((
            "rpcFailures",
            JsValue::object([(command_type, JsValue::String("rename refused by test".into()))]),
        ));
    }
    let expected = context.source.request(&JsValue::object([
        ("id", JsValue::Number(1.0)),
        ("frame", frame.clone()),
        ("worker", JsValue::object(worker_fields)),
    ]));
    let result = expected.get("result").expect("frozen command result");
    let response = result
        .get("responses")
        .and_then(JsValue::as_array)
        .and_then(|responses| responses.first())
        .expect("frozen rename response")
        .clone();
    let request_line = result
        .get("writes")
        .and_then(JsValue::as_array)
        .and_then(|writes| writes.first())
        .and_then(JsValue::as_string)
        .expect("frozen worker rename request")
        .to_utf8_lossy();
    FrozenWorkerRename { response, request_line }
}

fn assert_worker_rename_response(response: &JsValue, expected: &JsValue, name: &str, expected_success: bool) {
    assert_eq!(stringify_lossless(response), stringify_lossless(expected));
    assert_eq!(
        response.get("success").and_then(JsValue::as_bool),
        Some(expected_success)
    );
    if expected_success {
        let expected_name = (!name.trim().is_empty()).then(|| JsString::from(name.trim()));
        assert_eq!(
            response
                .get("data")
                .and_then(|data| data.get("name"))
                .and_then(JsValue::as_string),
            expected_name.as_ref()
        );
    } else {
        assert_eq!(
            response
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(JsValue::as_string),
            Some(&JsString::from("rename_failed"))
        );
        assert_eq!(
            response
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(JsValue::as_string),
            Some(&JsString::from("rename refused by test"))
        );
    }
}

struct DaemonClient {
    reader: BufReader<UnixStream>,
    poll_events: Vec<JsValue>,
}

impl DaemonClient {
    fn new(socket: UnixStream) -> Self {
        Self {
            reader: BufReader::new(socket),
            poll_events: Vec::new(),
        }
    }
}

fn field_is(value: &JsValue, field: &str, expected: &str) -> bool {
    value
        .get(field)
        .and_then(JsValue::as_string)
        .is_some_and(|text| text == expected)
}

fn is_session_poll_event(event: &JsValue) -> bool {
    field_is(event, "type", "session_updated") || field_is(event, "type", "session_removed")
}

fn is_owned_running_session(session: &JsValue) -> bool {
    field_is(session, "status", "running")
        && field_is(session, "owner", "server")
        && field_is(session, "attachment", "rpc")
}

async fn wait_for_session_update(
    client: &mut DaemonClient,
    session_id: &JsString,
    matches: impl Fn(&JsValue) -> bool,
) -> JsValue {
    wait_for_poll_event(client, |event| {
        let Some(session) = event.get("session") else {
            return false;
        };
        session.get("sessionId").and_then(JsValue::as_string) == Some(session_id) && matches(session)
    })
    .await
}

async fn wait_for_question_update(client: &mut DaemonClient, session_id: &JsString, state: &str) -> JsValue {
    wait_for_poll_event(client, |event| {
        let Some(question) = event.get("question") else {
            return false;
        };
        question.get("sessionId").and_then(JsValue::as_string) == Some(session_id) && field_is(question, "state", state)
    })
    .await
}

async fn wait_for_poll_event(client: &mut DaemonClient, matches: impl Fn(&JsValue) -> bool) -> JsValue {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(event) = client.poll_events.iter().find(|event| matches(event)) {
                return event.clone();
            }
            read_daemon_frame(client).await;
        }
    })
    .await
    .expect("daemon publishes the settled checkpoint")
}

async fn send_daemon_command(
    client: &mut DaemonClient,
    request: JsValue,
    response_id: &str,
) -> (JsValue, Vec<JsValue>) {
    client
        .reader
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&request)).as_bytes())
        .await
        .expect("daemon request writes");
    let mut events = Vec::new();
    loop {
        let frame = read_daemon_frame(client).await;
        if frame.get("id").and_then(JsValue::as_string) == Some(&JsString::from(response_id)) {
            return (frame, events);
        }
        events.push(frame);
    }
}

async fn wait_for_daemon_event(client: &mut DaemonClient, events: &mut Vec<JsValue>, event_type: &str) -> JsValue {
    loop {
        if let Some(event) = take_daemon_event(events, event_type) {
            return event;
        }
        events.push(read_daemon_frame(client).await);
    }
}

async fn read_daemon_frame(client: &mut DaemonClient) -> JsValue {
    let mut line = String::new();
    let bytes = tokio::time::timeout(Duration::from_secs(8), client.reader.read_line(&mut line))
        .await
        .expect("daemon frame arrives")
        .expect("daemon frame is readable");
    assert_ne!(bytes, 0, "daemon connection remains open");
    let frame = parse_lossless(&line).expect("daemon frame is valid JSON");
    if is_session_poll_event(&frame) || field_is(&frame, "type", "question_updated") {
        client.poll_events.push(frame.clone());
    }
    frame
}

fn take_daemon_event(events: &mut Vec<JsValue>, event_type: &str) -> Option<JsValue> {
    let index = events
        .iter()
        .position(|frame| frame.get("type").and_then(JsValue::as_string) == Some(&JsString::from(event_type)))?;
    Some(events.remove(index))
}

async fn wait_for_daemon_socket(server: &mut Child, path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = server.try_wait().expect("check daemon process") {
                panic!("daemon exited before binding its socket: {status}");
            }
            if path.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("daemon binds the Unix socket");
}

async fn stop_daemon(server: &mut Child) {
    let pid = rustix::process::Pid::from_raw(server.id().expect("daemon process ID") as i32)
        .expect("daemon process ID fits a native PID");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM stops daemon");
    let status = tokio::time::timeout(Duration::from_secs(5), server.wait())
        .await
        .expect("daemon exits after SIGTERM")
        .expect("daemon exit status is available");
    assert!(status.success(), "daemon exited with {status}");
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
    assert!(child.kill().await, "worker termination request is accepted");
    let _ = child.wait_exit().await;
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
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::clone(&workers),
        server_instance_id: "lifecycle-server".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    let (worker, runtime_id) = start_and_attach_dispatch_worker(&state, &client, &sent, &session_id, cwd).await;

    assert_dispatch_direct_question_delivery(&state, &client, &worker, &sent, answer_capture.path()).await;

    assert_dispatch_rpc_response(&state, &client, &sent, &session_id, &runtime_id).await;

    verify_observer_rpc_policy(&state, &session_id, &runtime_id).await;

    release_and_stop_dispatch_worker(&state, &client, &worker, &sent, session_id, runtime_id).await;
}

async fn start_and_attach_dispatch_worker(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    sent: &Mutex<Vec<JsValue>>,
    session_id: &JsString,
    cwd: &Path,
) -> (SharedWorker, JsString) {
    handle_command(
        frame([
            ("id", JsValue::String("start-1".into())),
            ("type", JsValue::String("start_session".into())),
            ("cwd", JsValue::String(cwd.display().to_string().into())),
            ("name", JsValue::String("dispatch-worker".into())),
        ]),
        Arc::clone(client),
        state,
    )
    .await;
    let started = sent
        .lock()
        .expect("client output lock")
        .last()
        .cloned()
        .expect("start response");
    assert_eq!(started.get("success").and_then(JsValue::as_bool), Some(true));
    let worker = state
        .workers
        .lock()
        .expect("workers lock")
        .get(session_id)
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
        Arc::clone(client),
        state,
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
    (worker, runtime_id)
}

async fn assert_dispatch_direct_question_delivery(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    worker: &SharedWorker,
    sent: &Mutex<Vec<JsValue>>,
    answer_capture: &Path,
) {
    worker.lock().expect("worker state lock").direct_questions.insert(
        "question-1".into(),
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
    handle_command(
        frame([
            ("id", JsValue::String("answer-1".into())),
            ("type", JsValue::String("answer_question".into())),
            ("questionId", JsValue::String("question-1".into())),
            ("answers", JsValue::object([("Name", JsValue::String("Alice".into()))])),
        ]),
        Arc::clone(client),
        state,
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
            if std::fs::metadata(answer_capture).is_ok_and(|metadata| metadata.len() > 0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("worker receives the direct answer over stdin");
    let delivered = parse_lossless(std::fs::read_to_string(answer_capture).expect("read answer capture"))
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
}

async fn assert_dispatch_rpc_response(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    sent: &Mutex<Vec<JsValue>>,
    session_id: &JsString,
    runtime_id: &JsString,
) {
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
        Arc::clone(client),
        state,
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
}

async fn release_and_stop_dispatch_worker(
    state: &ServerState,
    client: &Arc<Mutex<Client>>,
    worker: &SharedWorker,
    sent: &Mutex<Vec<JsValue>>,
    session_id: JsString,
    runtime_id: JsString,
) {
    release_client(client, &state.workers);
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
        rpc_command(worker, command("get_state"))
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
        Arc::clone(client),
        state,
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
        Arc::clone(client),
        state,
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
    assert!(
        !state
            .workers
            .lock()
            .expect("workers lock")
            .contains_key("dispatch-session")
    );
}

fn recording_client() -> (Arc<Mutex<Client>>, Arc<Mutex<Vec<JsValue>>>) {
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| output_sink.lock().expect("client output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::new()),
        hub_client: None,
        via_hub_link: false,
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
    for command_type in [
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ] {
        let read = send_session_rpc(
            state,
            &client,
            &output,
            session_id,
            runtime_id,
            command_type,
            command_type,
        )
        .await;
        assert_eq!(
            read.get("success").and_then(JsValue::as_bool),
            Some(true),
            "{command_type}: {read:?}"
        );
    }
    // Identity changes are refused before the read-only check, so observers see the same code.
    for command_type in ["new_session", "switch_session", "fork", "clone"] {
        let refused = send_session_rpc(
            state,
            &client,
            &output,
            session_id,
            runtime_id,
            command_type,
            command_type,
        )
        .await;
        assert_eq!(
            refused.get("error"),
            Some(&JsValue::object([
                ("code", JsValue::String("identity_change_rejected".into())),
                (
                    "message",
                    JsValue::String("Identity-changing RPC commands are disabled in v1".into())
                ),
            ])),
            "{command_type}: {refused:?}"
        );
    }
    release_client(&client, &state.workers);
}

fn frame(entries: impl IntoIterator<Item = (&'static str, JsValue)>) -> JsObject {
    JsValue::object(entries).into_object().expect("object")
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

const SEPARATOR_REPLY: &str = "Every step passed.\u{2028}\u{2029}No failures.";

fn separator_message_event() -> JsValue {
    JsValue::object([
        ("type", JsValue::String("message_end".into())),
        (
            "message",
            JsValue::object([
                ("role", JsValue::String("assistant".into())),
                ("content", JsValue::String(SEPARATOR_REPLY.into())),
            ]),
        ),
    ])
}

fn separator_messages() -> JsValue {
    let prompt = "Summarize this log:\n".to_owned() + &"build step ok\u{2028}".repeat(600_000) + "end of log";
    JsValue::Array(vec![
        JsValue::object([
            ("role", JsValue::String("user".into())),
            ("content", JsValue::String(prompt.into())),
        ]),
        JsValue::object([
            ("role", JsValue::String("assistant".into())),
            ("content", JsValue::String(SEPARATOR_REPLY.into())),
        ]),
    ])
}

fn run_worker() {
    let arguments = std::env::args().collect::<Vec<_>>();
    let resume_path = argument_value(&arguments, "--session");
    let name = argument_value(&arguments, "--name");
    if let Some(markers) = std::env::var_os("PI_SERVER_WORKER_SIGNAL_MARKERS") {
        run_signal_worker(Path::new(&markers), name.as_deref().expect("signal worker name"));
        return;
    }
    let cwd = std::env::current_dir().expect("worker current directory");
    let test_env = std::env::var("PI_SERVER_WORKER_TEST_VALUE").unwrap_or_default();
    let session_file = std::env::var("PI_SERVER_WORKER_TEST_SESSION_FILE")
        .unwrap_or_else(|_| "/sessions/dispatch-session.jsonl".to_owned());
    let session_id =
        std::env::var("PI_SERVER_WORKER_TEST_SESSION_ID").unwrap_or_else(|_| "dispatch-session".to_owned());
    let persist_session = std::env::var("PI_SERVER_WORKER_TEST_PERSIST_SESSION").is_ok_and(|value| value == "1");
    let mut session_created = false;
    let mut include_separator_snapshot = false;
    let mut session_manager = None;
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("read worker request");
        let request = parse_lossless(line).expect("worker request is JSON");
        worker_grants::wait_before_mock_reply(&request);
        if persist_session
            && !session_created
            && request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("get_state"))
        {
            session_manager = Some(seed_test_worker_session(&session_file, &session_id, &cwd));
            session_created = true;
        }
        if persist_session && request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("emit_question"))
        {
            emit_worker_question(&mut session_manager);
        }
        let request_type = record_worker_request_effects(&request, &mut include_separator_snapshot);
        let include_messages = include_separator_snapshot && request_type.is_some_and(|kind| kind == "get_messages");
        let is_rename = request_type.is_some_and(|kind| kind == "set_session_name" || kind == "clear_session_name");
        if is_rename && let Ok(path) = std::env::var("PI_SERVER_WORKER_RENAME_CAPTURE") {
            std::fs::write(path, format!("{}\n", stringify_lossless(&request))).expect("capture worker rename request");
        }
        let refuse_rename = persist_session
            && std::env::var("PI_SERVER_WORKER_TEST_RENAME_FAIL").is_ok_and(|value| value == "1")
            && request_type.is_some_and(|kind| kind == "set_session_name")
            && request
                .get("name")
                .and_then(JsValue::as_string)
                .is_some_and(|name| name == "Refused");
        let mut response = JsObject::new();
        response.insert("type".into(), JsValue::String("response".into()));
        response.insert("id".into(), request.get("id").cloned().unwrap_or(JsValue::Null));
        response.insert(
            "command".into(),
            request
                .get("type")
                .cloned()
                .unwrap_or_else(|| JsValue::String("undefined".into())),
        );
        response.insert("success".into(), JsValue::Bool(!refuse_rename));
        if refuse_rename {
            response.insert("error".into(), JsValue::String("rename refused by test".into()));
        }
        response.insert(
            "data".into(),
            worker_response_data(
                &cwd,
                resume_path.as_deref(),
                name.as_deref(),
                &session_id,
                &session_file,
                &test_env,
                request,
            ),
        );
        if include_messages {
            response.insert("data".into(), JsValue::object([("messages", separator_messages())]));
        }
        let response = JsValue::Object(response);
        writeln!(std::io::stdout(), "{}", stringify_lossless(&response)).expect("write worker response");
        std::io::stdout().flush().expect("flush worker response");
    }
    if persist_session && session_created {
        drop(session_manager.take());
        let state_root = std::env::var(pi_coding_agent::config::env_state_dir()).expect("state directory environment");
        let listener_pid = std::env::var("PI_SERVER_WORKER_TEST_LISTENER_PID")
            .expect("daemon listener process ID")
            .parse::<u32>()
            .expect("daemon listener process ID is a number");
        retire_runtime_mailbox_listener(
            get_control_db_path(state_root),
            &RuntimeMailboxAddress {
                agent_id: None,
                session_id: session_id.into(),
            },
            listener_pid,
        )
        .expect("retire worker session listener");
    }
}

fn record_worker_request_effects<'a>(
    request: &'a JsValue,
    include_separator_snapshot: &mut bool,
) -> Option<&'a JsString> {
    if request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("extension_ui_response"))
        && let Ok(path) = std::env::var("PI_SERVER_WORKER_ANSWER_CAPTURE")
    {
        std::fs::write(path, stringify_lossless(request)).expect("capture direct answer frame");
    }
    if request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("stderr")) {
        let mut stderr = std::io::stderr();
        stderr
            .write_all("💥".repeat(10_000).as_bytes())
            .expect("write worker stderr");
        stderr.flush().expect("flush worker stderr");
    }
    let request_type = request.get("type").and_then(JsValue::as_string);
    if request_type.is_some_and(|kind| kind == "emit_separator_snapshot") {
        *include_separator_snapshot = true;
        let mut stdout = std::io::stdout();
        writeln!(stdout, "{}", stringify_lossless(&separator_message_event())).unwrap();
        stdout.flush().unwrap();
    }
    request_type
}

fn emit_worker_question(session_manager: &mut Option<SessionManager>) {
    session_manager
        .as_mut()
        .expect("worker session manager")
        .append_message(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from(POLLED_SESSION_PROMPT)),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .expect("append worker user message");
    let event = JsValue::object([
        ("type", JsValue::String("extension_ui_request".into())),
        ("method", JsValue::String("questions".into())),
        ("id", JsValue::String("dialog-1".into())),
        ("toolCallId", JsValue::String("tool-1".into())),
        ("blocking", JsValue::Bool(true)),
        (
            "questions",
            JsValue::Array(vec![JsValue::object([("question", JsValue::String("Name".into()))])]),
        ),
    ]);
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{}", stringify_lossless(&event)).expect("write pending question event");
    stdout.flush().expect("flush pending question event");
}

fn worker_response_data(
    cwd: &Path,
    resume_path: Option<&str>,
    name: Option<&str>,
    session_id: &str,
    session_file: &str,
    test_env: &str,
    request: JsValue,
) -> JsValue {
    JsValue::object([
        ("cwd", JsValue::String(cwd.display().to_string().into())),
        (
            "resumePath",
            resume_path
                .map(|value| JsValue::String(value.into()))
                .unwrap_or(JsValue::Null),
        ),
        (
            "name",
            name.map(|value| JsValue::String(value.into())).unwrap_or(JsValue::Null),
        ),
        ("sessionId", JsValue::String(session_id.into())),
        ("sessionFile", JsValue::String(session_file.into())),
        ("testEnv", JsValue::String(test_env.into())),
        ("request", request),
    ])
}

fn run_signal_worker(markers: &Path, name: &str) {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("signal worker runtime");
    runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate()).expect("register SIGTERM receiver");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).expect("read worker startup RPC");
        let request = parse_lossless(&line).expect("parse worker startup RPC");
        assert_eq!(
            request.get("type").and_then(JsValue::as_string),
            Some(&"get_state".into())
        );
        let session_id = if name == "failed" { "" } else { "signal-worker" };
        let response = JsValue::object([
            ("type", JsValue::String("response".into())),
            ("id", request.get("id").expect("worker startup RPC ID").clone()),
            ("command", JsValue::String("get_state".into())),
            ("success", JsValue::Bool(true)),
            (
                "data",
                JsValue::object([("sessionId", JsValue::String(session_id.into()))]),
            ),
        ]);
        let mut stdout = std::io::stdout();
        writeln!(stdout, "{}", stringify_lossless(&response)).expect("write worker startup RPC response");
        stdout.flush().expect("flush worker startup RPC response");
        let received = tokio::time::timeout(Duration::from_secs(10), terminate.recv()).await;
        let observed = if matches!(received, Ok(Some(()))) {
            "SIGTERM"
        } else {
            "no SIGTERM"
        };
        std::fs::write(markers.join(name), observed).expect("write observed worker termination");
    });
}

fn seed_test_worker_session(session_file: &str, session_id: &str, cwd: &Path) -> SessionManager {
    let session_path = Path::new(session_file);
    let session_dir = JsString::from(session_path.parent().expect("session directory").display().to_string());
    let cwd = JsString::from(cwd.display().to_string());
    let mut manager = SessionManager::create(
        &cwd,
        Some(&session_dir),
        Some(NewSessionOptions {
            id: Some(session_id.into()),
            ..Default::default()
        }),
    )
    .expect("create worker session through session manager");
    let state_root = std::env::var(pi_coding_agent::config::env_state_dir()).expect("state directory environment");
    let control_db_path = get_control_db_path(state_root);
    manager
        .set_metadata_control_db_path(Some(&control_db_path), Default::default())
        .expect("bind worker session to control database");
    let session_path = JsString::from(session_file);
    let listener_pid = std::env::var("PI_SERVER_WORKER_TEST_LISTENER_PID")
        .expect("daemon listener process ID")
        .parse::<u32>()
        .expect("daemon listener process ID is a number");
    register_runtime_mailbox_listener(
        control_db_path.clone(),
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id.into(),
        },
        listener_pid,
        Some(&session_path),
        Default::default(),
    )
    .expect("register live worker session listener");
    manager
}

fn argument_value(arguments: &[String], flag: &str) -> Option<String> {
    arguments
        .iter()
        .position(|argument| argument == flag)
        .and_then(|index| arguments.get(index + 1))
        .cloned()
}
