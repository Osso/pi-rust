//! Ports `packages/coding-agent/test/control-command.test.ts`.

use crate::shared_oracle as oracle;

use pi_js_compat::js_json::JsString;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use pi_coding_agent::cli::{ControlCommandDependencies, handle_control_command};
use pi_coding_agent::core::session_control_db::{
    claim_latest_incoming_message, get_control_db_path, write_last_message, write_session_health,
};
use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionHealthRecord};

struct Harness {
    control_db_path: JsString,
    stdout: Mutex<Vec<String>>,
    stderr: Mutex<Vec<String>>,
    signals: Mutex<Vec<u32>>,
    signal_error: Option<String>,
    is_live_pi_process: bool,
}

impl Harness {
    fn new(dir: &Path) -> Self {
        Self {
            control_db_path: get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir).as_os_str()))
                .to_utf8()
                .expect("fixture control path is scalar")
                .into(),
            stdout: Mutex::new(Vec::new()),
            stderr: Mutex::new(Vec::new()),
            signals: Mutex::new(Vec::new()),
            signal_error: None,
            is_live_pi_process: true,
        }
    }
}

impl ControlCommandDependencies for Harness {
    fn stdout(&self, text: &str) {
        self.stdout.lock().unwrap().push(text.to_owned());
    }

    fn stderr(&self, text: &str) {
        self.stderr.lock().unwrap().push(text.to_owned());
    }

    fn control_db_path(&self) -> Result<JsString, pi_ai::request::CallbackError> {
        Ok(self.control_db_path.clone())
    }

    fn is_pi_process(&self, _pid: u32) -> bool {
        self.is_live_pi_process
    }

    fn signal_process(&self, pid: u32) -> Result<(), String> {
        self.signals.lock().unwrap().push(pid);
        match &self.signal_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-control-command-{name}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn health(session_id: &str, pid: u32) -> SessionHealthRecord {
    SessionHealthRecord {
        session_id: session_id.to_owned().into(),
        agent_generation: 5,
        pid: Some(pid),
        last_active_at: Some("2026-07-15T00:48:35.798Z".to_owned()),
        last_checked_at: Some("2026-07-15T00:48:35.798Z".to_owned()),
        check_status: SessionCheckStatus::Ok,
        checked_generation: Some(5),
        check_latency_ms: Some(0),
        updated_at: "2026-07-15T00:48:35.798Z".to_owned(),
    }
}

#[test]
fn control_help_and_argument_rejections_match_frozen_without_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn(
        "control-command-oracle.ts",
        "packages/coding-agent/src/cli/control-command.ts",
    );
    for argv in [
        vec![],
        vec!["other"],
        vec!["control"],
        vec!["control", "--help"],
        vec!["control", "-h"],
        vec!["control", "unknown"],
        vec!["control", "send"],
        vec!["control", "send", "  "],
        vec!["control", "send", "--help"],
        vec!["control", "send", "-h"],
        vec!["control", "send", "message", "--pid", "invalid", "--help"],
        vec!["control", "send", "--pid", "0", "message"],
        vec!["control", "send", "--pid", "1.5", "message"],
        vec!["control", "send", "--pid", "invalid", "message"],
        vec!["control", "restart"],
        vec!["control", "restart", "--session-id", "  "],
        vec!["control", "restart", "--session-id", "session", "extra"],
    ] {
        let harness = Harness::new(dir.path());
        let response = source.request(&json!({"id": 1, "args": argv}));
        assert_eq!(response["ok"], true, "{response}");
        let outcome = handle_control_command(&args(&argv), &harness).unwrap();
        let actual = json!({
            "handled": outcome.handled, "exitCode": outcome.exit_code,
            "stdout": *harness.stdout.lock().unwrap(),
            "stderr": *harness.stderr.lock().unwrap(),
            "signals": *harness.signals.lock().unwrap(),
        });
        assert_eq!(actual, response["output"], "argv={argv:?}");
        assert!(!std::path::Path::new(&harness.control_db_path.to_utf8().unwrap()).exists());
    }
}

#[test]
fn signaling_pid_above_linux_pid_max_preserves_node_error_text() {
    struct NativeSignals;
    impl ControlCommandDependencies for NativeSignals {}
    let pid_max = std::fs::read_to_string("/proc/sys/kernel/pid_max")
        .expect("read Linux pid_max")
        .trim()
        .parse::<u32>()
        .expect("parse Linux pid_max");
    let pid = pid_max.checked_add(1).expect("pid_max leaves no higher positive pid");
    assert!(pid <= i32::MAX as u32, "pid_max exceeds the positive pid_t range");
    let mut source = oracle::TsOracle::spawn(
        "control-command-oracle.ts",
        "packages/coding-agent/src/cli/control-command.ts",
    );
    let expected = source.request(&json!({"id":1,"nativeSignal":true,"pid":pid}));
    assert_eq!(expected["ok"], false, "{expected}");
    let actual = NativeSignals.signal_process(pid).unwrap_err();
    assert_eq!(actual, expected["error"]["message"]);
}

#[test]
fn queues_a_control_message_for_the_signaled_session() {
    let dir = temp_dir("send");
    let harness = Harness::new(&dir);
    write_session_health(&harness.control_db_path, &health("session-1234", 1234)).unwrap();

    let outcome = handle_control_command(&args(&["control", "send", "--pid", "1234", "finish now"]), &harness).unwrap();

    assert!(outcome.handled);
    assert_eq!(outcome.exit_code, None);
    assert_eq!(
        *harness.stdout.lock().unwrap(),
        vec!["queued 1 for session session-1234\n", "signaled 1234\n"]
    );
    assert!(harness.stderr.lock().unwrap().is_empty());
    assert_eq!(*harness.signals.lock().unwrap(), vec![1234]);
    assert!(
        claim_latest_incoming_message(&harness.control_db_path, &"other-session".into())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        claim_latest_incoming_message(&harness.control_db_path, &"session-1234".into())
            .unwrap()
            .map(|message| message.content),
        Some("finish now".into())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sends_messages_to_each_pid_session() {
    let dir = temp_dir("send-many");
    let harness = Harness::new(&dir);
    for pid in [101, 102, 103] {
        write_session_health(&harness.control_db_path, &health(&format!("session-{pid}"), pid)).unwrap();
    }

    for pid in [101, 102, 103] {
        let message = format!("instruction for {pid}");
        let pid_arg = pid.to_string();
        let outcome =
            handle_control_command(&args(&["control", "send", "--pid", &pid_arg, &message]), &harness).unwrap();
        assert_eq!(outcome.exit_code, None);
    }

    assert_eq!(
        *harness.stdout.lock().unwrap(),
        vec![
            "queued 1 for session session-101\n",
            "signaled 101\n",
            "queued 2 for session session-102\n",
            "signaled 102\n",
            "queued 3 for session session-103\n",
            "signaled 103\n",
        ]
    );
    for pid in [103, 101, 102] {
        assert_eq!(
            claim_latest_incoming_message(&harness.control_db_path, &format!("session-{pid}").into())
                .unwrap()
                .map(|message| message.content),
            Some(format!("instruction for {pid}").into())
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_pid_without_a_running_session_without_side_effects() {
    let dir = temp_dir("send-no-session");
    let harness = Harness::new(&dir);

    let outcome = handle_control_command(&args(&["control", "send", "--pid", "4321", "finish now"]), &harness).unwrap();

    assert_eq!(outcome.exit_code, Some(1));
    assert!(harness.stdout.lock().unwrap().is_empty());
    assert_eq!(
        *harness.stderr.lock().unwrap(),
        ["No running Pi session has pid 4321.\n"]
    );
    assert!(harness.signals.lock().unwrap().is_empty());
    assert!(
        claim_latest_incoming_message(&harness.control_db_path, &"any-session".into())
            .unwrap()
            .is_none()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_a_healthy_session_when_its_process_is_not_live() {
    let dir = temp_dir("send-exited");
    let mut harness = Harness::new(&dir);
    write_session_health(&harness.control_db_path, &health("exited-session", 5555)).unwrap();
    harness.is_live_pi_process = false;

    let outcome = handle_control_command(&args(&["control", "send", "--pid", "5555", "finish now"]), &harness).unwrap();

    assert_eq!(outcome.exit_code, Some(1));
    assert!(harness.stdout.lock().unwrap().is_empty());
    assert_eq!(
        *harness.stderr.lock().unwrap(),
        ["No running Pi session has pid 5555.\n"]
    );
    assert!(harness.signals.lock().unwrap().is_empty());
    assert!(
        claim_latest_incoming_message(&harness.control_db_path, &"exited-session".into())
            .unwrap()
            .is_none()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn queues_unaddressed_message_when_pid_is_absent() {
    let dir = temp_dir("send-unaddressed");
    let harness = Harness::new(&dir);

    let outcome = handle_control_command(&args(&["control", "send", "finish now"]), &harness).unwrap();

    assert_eq!(outcome.exit_code, None);
    assert_eq!(*harness.stdout.lock().unwrap(), ["queued 1\n"]);
    assert!(harness.signals.lock().unwrap().is_empty());
    assert_eq!(
        claim_latest_incoming_message(&harness.control_db_path, &"any-session".into())
            .unwrap()
            .map(|message| message.content),
        Some("finish now".into())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn restarts_a_running_session_by_exact_session_id() {
    let dir = temp_dir("restart");
    let harness = Harness::new(&dir);
    let session_id = "019f626e-bd57-7f89-ae55-9541228b8edb";
    write_session_health(&harness.control_db_path, &health(session_id, 870429)).unwrap();

    let outcome = handle_control_command(&args(&["control", "restart", "--session-id", session_id]), &harness).unwrap();

    assert!(outcome.handled);
    assert_eq!(outcome.exit_code, None);
    assert_eq!(
        *harness.stdout.lock().unwrap(),
        vec![format!("signaled session {session_id} (pid 870429)\n")]
    );
    assert!(harness.stderr.lock().unwrap().is_empty());
    assert_eq!(*harness.signals.lock().unwrap(), vec![870429]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_restart_for_healthy_session_when_its_process_is_not_live() {
    let dir = temp_dir("restart-exited");
    let mut harness = Harness::new(&dir);
    let session_id = "exited-session";
    write_session_health(&harness.control_db_path, &health(session_id, 5555)).unwrap();
    harness.is_live_pi_process = false;

    let outcome = handle_control_command(&args(&["control", "restart", "--session-id", session_id]), &harness).unwrap();

    assert_eq!(outcome.exit_code, Some(1));
    assert_eq!(
        *harness.stderr.lock().unwrap(),
        ["Session exited-session is not running.\n"]
    );
    assert!(harness.stdout.lock().unwrap().is_empty());
    assert!(harness.signals.lock().unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reports_restart_signal_failures_without_success_output() {
    let directory = tempfile::tempdir().unwrap();
    let mut harness = Harness::new(directory.path());
    harness.signal_error = Some("kill ESRCH".into());
    write_session_health(&harness.control_db_path, &health("session", 1234)).unwrap();
    let outcome =
        handle_control_command(&args(&["control", "restart", "--session-id", " session "]), &harness).unwrap();
    assert_eq!(outcome.exit_code, Some(1));
    assert_eq!(
        *harness.stderr.lock().unwrap(),
        ["Could not restart session session: kill ESRCH\n"]
    );
    assert!(harness.stdout.lock().unwrap().is_empty());
}

#[test]
fn reports_restart_of_unknown_or_dead_sessions() {
    let dir = temp_dir("restart-missing");
    let harness = Harness::new(&dir);
    let outcome = handle_control_command(
        &args(&["control", "restart", "--session-id", "missing-session"]),
        &harness,
    )
    .unwrap();
    assert_eq!(outcome.exit_code, Some(1));
    assert_eq!(
        *harness.stderr.lock().unwrap(),
        vec!["Session missing-session is not running.\n"]
    );

    let dead = health("dead-session", 4242);
    write_session_health(
        &harness.control_db_path,
        &SessionHealthRecord {
            check_status: SessionCheckStatus::Dead,
            ..dead
        },
    )
    .unwrap();
    let outcome =
        handle_control_command(&args(&["control", "restart", "--session-id", "dead-session"]), &harness).unwrap();
    assert_eq!(outcome.exit_code, Some(1));
    assert!(harness.signals.lock().unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn prints_the_last_assistant_reply() {
    let dir = temp_dir("last");
    let harness = Harness::new(&dir);
    write_last_message(&harness.control_db_path, "assistant", "done").unwrap();

    let outcome = handle_control_command(&args(&["control", "last"]), &harness).unwrap();

    assert!(outcome.handled);
    assert_eq!(*harness.stdout.lock().unwrap(), vec!["done\n"]);
    assert!(harness.stderr.lock().unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn prints_the_state_root_control_database_path() {
    let dir = temp_dir("path");
    let harness = Harness::new(&dir);
    let outcome = handle_control_command(&args(&["control", "path"]), &harness).unwrap();

    assert!(outcome.handled);
    assert_eq!(
        *harness.stdout.lock().unwrap(),
        vec![format!("{}\n", harness.control_db_path.to_utf8().unwrap())]
    );
    assert!(harness.stderr.lock().unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_invalid_send_arguments() {
    let dir = temp_dir("send-invalid");
    for argv in [
        vec!["control", "send"],
        vec!["control", "send", "--pid", "0", "message"],
        vec!["control", "send", "--pid", "-1", "message"],
        vec!["control", "send", "--pid", "1.5", "message"],
        vec!["control", "send", "--pid"],
        vec!["control", "send", "--pid", "abc", "message"],
        vec!["control", "send", "   "],
    ] {
        let harness = Harness::new(&dir);
        let outcome = handle_control_command(
            &argv.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>(),
            &harness,
        )
        .unwrap();
        assert!(outcome.handled, "argv: {argv:?}");
        assert_eq!(outcome.exit_code, Some(1), "argv: {argv:?}");
        assert!(harness.stdout.lock().unwrap().is_empty(), "argv: {argv:?}");
        assert_eq!(harness.stderr.lock().unwrap().len(), 1, "argv: {argv:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ignores_non_control_commands_and_prints_help() {
    let dir = temp_dir("help");
    let harness = Harness::new(&dir);
    let outcome = handle_control_command(&args(&["--help"]), &harness).unwrap();
    assert!(!outcome.handled);
    assert_eq!(outcome.exit_code, None);
    assert!(harness.stdout.lock().unwrap().is_empty());
    assert!(harness.stderr.lock().unwrap().is_empty());

    let outcome = handle_control_command(&args(&["control", "--help"]), &harness).unwrap();
    assert_eq!(outcome.exit_code, Some(0));
    assert!(harness.stdout.lock().unwrap()[0].starts_with("Usage:\n  pi control send"));

    let harness = Harness::new(&dir);
    let outcome = handle_control_command(&args(&["control", "bogus"]), &harness).unwrap();
    assert_eq!(outcome.exit_code, Some(1));
    assert_eq!(harness.stderr.lock().unwrap().len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}
