//! `core/self-restart.ts` behavioral tests.
#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "self_restart/process.rs"]
mod process;

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pi_agent_core::harness::messages::CustomMessageContent;
use pi_coding_agent::cli::args::Args;
use pi_coding_agent::core::self_restart::{
    ENV_SELF_RESTART_INTERRUPTED_RUN, ENV_SELF_RESTART_OLD_PID, ENV_SELF_RESTART_PROMPT, ENV_SELF_RESTART_REQUEST,
    ENV_SELF_RESTART_SESSION, RestartEnvironment, SelfRestartDependencies, SelfRestartHandoff, SelfRestartRequest,
    SelfRestartWaitDependencies, append_self_restart_notice, apply_self_restart_request, build_self_restart_env,
    capture_process_executable, consume_process_self_restart_request, consume_self_restart_request,
    get_self_restart_args, parse_systemd_environment, restart_current_process, spawn_self_restart,
    wait_for_self_restart_parent_exit,
};
use pi_coding_agent::core::session_manager::{SessionManager, load_entries_from_file};

use tempfile::TempDir;

const TEST_EXEC_MARKER: &str = "PI_TEST_SELF_RESTART_EXEC_DIR";
const MANAGER_ENV_CAPTURE: &str = "PI_TEST_SELF_RESTART_MANAGER_ENV_CAPTURE";

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn create_args() -> Args {
    Args {
        continue_session: Some(true),
        diagnostics: Vec::new(),
        file_args: vec!["file.txt".to_owned()],
        fork: Some("branch".to_owned()),
        messages: vec!["old prompt".to_owned()],
        no_session: Some(true),
        resume: Some(true),
        session_id: Some("old-id".to_owned()),
        ..Args::default()
    }
}

fn create_session(directory: &TempDir) -> (SessionManager, JsString) {
    let root = directory.path().to_string_lossy().into_owned();
    let sessions = directory.path().join("sessions").to_string_lossy().into_owned();
    let session = SessionManager::create(&JsString::from(&root), Some(&JsString::from(&sessions)), None)
        .expect("session manager");
    let session_file = session.get_session_file().expect("session file").clone();
    (session, session_file)
}

#[test]
fn self_restart_manager_environment_child() {
    let Ok(capture_path) = std::env::var(MANAGER_ENV_CAPTURE) else {
        return;
    };
    capture_process_executable();
    let capture_path = std::path::PathBuf::from(capture_path);
    let manager_environment = RestartEnvironment::from([
        ("TMPDIR".into(), "/manager/tmp".into()),
        ("PATH".into(), "/manager/bin".into()),
        ("HOME".into(), "/manager/home".into()),
        ("USER".into(), "manager-user".into()),
        ("LOGNAME".into(), "manager-login".into()),
        ("SHELL".into(), "/manager/shell".into()),
        ("CUSTOM".into(), "manager-value".into()),
    ]);
    let dependencies = SelfRestartDependencies {
        manager_environment: Some(Arc::new(move || manager_environment.clone())),
        execve: Some(Arc::new(move |_, _, environment| {
            let value = serde_json::json!({
                "TMPDIR": encode_node_utf8(&environment["TMPDIR"]),
                "PATH": encode_node_utf8(&environment["PATH"]),
                "HOME": encode_node_utf8(&environment["HOME"]),
                "USER": encode_node_utf8(&environment["USER"]),
                "LOGNAME": encode_node_utf8(&environment["LOGNAME"]),
                "SHELL": encode_node_utf8(&environment["SHELL"]),
                "CUSTOM": encode_node_utf8(&environment["CUSTOM"]),
                "request": encode_node_utf8(&environment[ENV_SELF_RESTART_REQUEST]),
                "session": encode_node_utf8(&environment[ENV_SELF_RESTART_SESSION]),
            });
            fs::write(&capture_path, value.to_string()).expect("write restart environment");
            Ok(())
        })),
        ..Default::default()
    };
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let error = executor
        .block_on(restart_current_process(
            SelfRestartRequest {
                session_file: "/tmp/session.jsonl".into(),
                prompt: None,
                old_pid: None,
                interrupted_run: None,
            },
            &dependencies,
        ))
        .expect_err("the injected execve must return");
    assert!(error.message.contains("execve returned"));
}

fn flush_session(session: &mut SessionManager) {
    session
        .append_message(pi_agent_core::agent::AgentMessage::Custom(
            (serde_json::json!({"role": "assistant", "content": [], "timestamp": 0})
                .as_object()
                .expect("assistant object")
                .clone())
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
        ))
        .expect("flush assistant message");
}

fn custom_message(
    entries: &[pi_coding_agent::core::session_manager::FileEntry],
) -> std::borrow::Cow<'_, pi_coding_agent::core::session_manager::CustomMessageEntry> {
    entries
        .iter()
        .find_map(|entry| entry.entry().and_then(pi_coding_agent::SessionEntry::as_custom_message))
        .unwrap_or_else(|| panic!("custom message entry in {entries:?}"))
}

#[test]
fn self_restart_exec_entry() {
    let Ok(directory) = std::env::var(TEST_EXEC_MARKER) else {
        return;
    };
    capture_process_executable();
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() == Ok("1") {
        fs::write(
            std::env::var("PI_TEST_ARGV_FILE").unwrap(),
            std::env::args().next().unwrap() + "\n",
        )
        .unwrap();
        fs::write(std::env::var("PI_TEST_ENV_FILE").unwrap(), process_environment_text()).unwrap();
        return;
    }
    let dependencies = SelfRestartDependencies {
        argv0: Some("pi".into()),
        manager_environment: Some(Arc::new(RestartEnvironment::new)),
        ..Default::default()
    };
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = executor
        .block_on(restart_current_process(
            SelfRestartRequest {
                session_file: JsString::from("/tmp/session.jsonl"),
                prompt: Some(JsString::from("Restarted.")),
                old_pid: None,
                interrupted_run: None,
            },
            &dependencies,
        ))
        .expect_err("exec must not return");
    fs::write(format!("{directory}/exec-error"), error.to_string()).expect("exec error marker");
}

fn process_environment_text() -> String {
    std::env::vars()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect()
}

#[test]
fn self_restart_spawn_entry() {
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() != Ok("1") {
        return;
    }
    let path = std::env::var(ENV_SELF_RESTART_SESSION).unwrap();
    fs::write(path, process_environment_text()).unwrap();
}

#[test]
fn self_restart_delayed_entry() {
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() != Ok("1") {
        return;
    }
    std::thread::sleep(Duration::from_millis(200));
    // Rename so the polling parent never observes the created-but-unwritten marker.
    let marker = std::env::var(ENV_SELF_RESTART_SESSION).unwrap();
    let partial = format!("{marker}.partial");
    fs::write(&partial, "done").unwrap();
    fs::rename(partial, marker).unwrap();
}

#[test]
#[ignore = "child process probe"]
fn process_restart_request_probe_child() {
    use pi_js_compat::process_env;
    if !env_probe::in_probe() {
        return;
    }
    let session = "/tmp/restart-session.jsonl";
    process_env::set("PI_SELF_RESTART_REQUEST", "1");
    process_env::set("PI_SELF_RESTART_SESSION", session);
    process_env::set("PI_SELF_RESTART_PROMPT", "continue");
    process_env::set("PI_SELF_RESTART_OLD_PID", "4242");
    process_env::set("PI_SELF_RESTART_INTERRUPTED_RUN", "1");

    let handoff = consume_process_self_restart_request(4242, 1).expect("own restart handoff");

    assert_eq!(handoff.session_file, session);
    for key in [
        "PI_SELF_RESTART_REQUEST",
        "PI_SELF_RESTART_SESSION",
        "PI_SELF_RESTART_PROMPT",
        "PI_SELF_RESTART_OLD_PID",
        "PI_SELF_RESTART_INTERRUPTED_RUN",
    ] {
        assert_eq!(process_env::get(key), None, "{key}");
        assert!(!process_env::vars().iter().any(|(name, _)| name == key), "{key}");
    }
}

#[test]
#[ignore = "child process probe"]
fn systemd_environment_failure_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    capture_process_executable();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let exit_code = runtime
        .block_on(spawn_self_restart(
            &SelfRestartRequest {
                session_file: "/tmp/unused-restart-session.jsonl".into(),
                prompt: None,
                old_pid: None,
                interrupted_run: None,
            },
            &SelfRestartDependencies {
                argv: Some(vec!["ignored".into(), "--exact".into(), "no_such_test_filter".into()]),
                ..Default::default()
            },
        ))
        .expect("spawn");
    assert_eq!(exit_code, 0.0);
}

#[path = "self_restart/part_1.rs"]
mod part_1;
