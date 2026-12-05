//! Startup `--name` writes session metadata only
//! (`test/startup-session-name.test.ts`).

use pi_js_compat::js_json::JsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use pi_coding_agent::core::session_control_db::{get_control_db_path, read_session_metadata};
use serde_json::{Value, json};

struct CliDirs {
    _temp: tempfile::TempDir,
    agent_dir: PathBuf,
    project_dir: PathBuf,
    session_file: PathBuf,
    state_dir: PathBuf,
}

struct CliResult {
    code: i32,
    stderr: String,
}

fn setup() -> CliDirs {
    let temp = tempfile::tempdir().expect("temp dir");
    let agent_dir = temp.path().join("agent");
    let project_dir = temp.path().join("project");
    let state_dir = temp.path().join("state");
    let session_file = temp.path().join("session.jsonl");
    for directory in [&agent_dir, &project_dir, &state_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    let lines = [
        json!({
            "type": "session",
            "version": 3,
            "id": "startup-session",
            "timestamp": "2026-08-01T00:00:00.000Z",
            "cwd": project_dir.display().to_string(),
        }),
        json!({
            "type": "message",
            "id": "existing",
            "parentId": null,
            "timestamp": "2026-08-01T00:00:01.000Z",
            "message": {
                "role": "user",
                "content": "existing prompt",
                "timestamp": 1,
            },
        }),
    ];
    std::fs::write(
        &session_file,
        format!(
            "{}\n",
            lines.iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n")
        ),
    )
    .expect("session file");
    CliDirs {
        _temp: temp,
        agent_dir,
        project_dir,
        session_file,
        state_dir,
    }
}

fn run_cli(args: &[&str], dirs: &CliDirs) -> CliResult {
    let output = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(args)
        .current_dir(&dirs.project_dir)
        .env("PI_CODING_AGENT_DIR", &dirs.agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", &dirs.state_dir)
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("process must run");
    CliResult {
        code: output.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn session_entry_types(session_file: &Path) -> Vec<String> {
    std::fs::read_to_string(session_file)
        .expect("session file")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line).expect("jsonl line")["type"]
                .as_str()
                .expect("entry type")
                .to_owned()
        })
        .collect()
}

#[test]
fn startup_name_writes_session_metadata_only() {
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let result = run_cli(
        &[
            "--session",
            &session,
            "--name",
            "  CLI Named Session  ",
            "--model",
            "missing-model",
            "-p",
            "hi",
        ],
        &dirs,
    );

    assert_eq!(result.code, 1);
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dirs.state_dir.as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    assert_eq!(
        read_session_metadata(&control_db_path, &session)
            .expect("metadata")
            .expect("session metadata")
            .name
            .as_ref(),
        Some(&JsString::from("CLI Named Session"))
    );
    assert!(
        !session_entry_types(&dirs.session_file)
            .iter()
            .any(|kind| kind == "session_info"),
        "the CLI never appends session_info entries"
    );
}

#[test]
fn empty_startup_name_is_rejected_without_touching_metadata() {
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let result = run_cli(
        &[
            "--session",
            &session,
            "--name",
            "   ",
            "--model",
            "missing-model",
            "-p",
            "hi",
        ],
        &dirs,
    );

    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--name requires a non-empty value"));
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dirs.state_dir.as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    assert_eq!(
        read_session_metadata(&control_db_path, &session)
            .expect("metadata")
            .and_then(|metadata| metadata.name),
        None
    );
    assert!(
        !session_entry_types(&dirs.session_file)
            .iter()
            .any(|kind| kind == "session_info"),
        "the rejected startup name leaves no session_info entry"
    );
}

#[test]
fn second_writer_is_refused_while_another_process_holds_the_session() {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let before = std::fs::read(&dirs.session_file).expect("session bytes");
    let mut writer = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--session", &session])
        .current_dir(&dirs.project_dir)
        .env("PI_CODING_AGENT_DIR", &dirs.agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", &dirs.state_dir)
        .env("PI_OFFLINE", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("first writer");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dirs.state_dir.as_os_str()));
    let address = RuntimeMailboxAddress {
        agent_id: None,
        session_id: "startup-session".into(),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while read_runtime_mailbox_listener(control_db_path.clone(), &address)
        .ok()
        .flatten()
        .is_none_or(|listener| listener.pid != writer.id())
    {
        assert!(std::time::Instant::now() < deadline, "first writer never registered");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let second = ["--session", &session, "--model", "missing-model", "-p", "hi"];

    let refused = run_cli(&second, &dirs);
    assert_eq!(refused.code, 1);
    let message = format!(
        "Error: Session startup-session is already open in pi process {}. Attach to it through pi server instead.",
        writer.id()
    );
    assert!(refused.stderr.contains(&message), "{}", refused.stderr);
    assert_eq!(std::fs::read(&dirs.session_file).expect("session bytes"), before);

    drop(writer.stdin.take());
    assert!(writer.wait().expect("first writer exit").success());
    let reopened = run_cli(&second, &dirs);
    assert!(!reopened.stderr.contains("already open"), "{}", reopened.stderr);
}

#[test]
fn concurrent_session_opens_leave_exactly_one_writer() {
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let spawn = || {
        Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["--mode", "rpc", "--session", &session])
            .current_dir(&dirs.project_dir)
            .env("PI_CODING_AGENT_DIR", &dirs.agent_dir)
            .env("PI_CODING_AGENT_STATE_DIR", &dirs.state_dir)
            .env("PI_OFFLINE", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("writer")
    };
    for round in 0..5 {
        let mut writers = [spawn(), spawn()];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let refused = loop {
            let exited: Vec<usize> = (0..2)
                .filter(|index| writers[*index].try_wait().unwrap().is_some())
                .collect();
            if !exited.is_empty() {
                break exited;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: both writers kept running"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(refused.len(), 1, "round {round}: both writers exited");
        let loser = writers[refused[0]].wait_with_output_ref();
        assert_eq!(loser.0, Some(1), "round {round}: {}", loser.1);
        assert!(
            loser.1.contains("already open in pi process") || loser.1.contains("open in another Pi process"),
            "round {round}: {}",
            loser.1
        );
        let winner = &mut writers[1 - refused[0]];
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(winner.try_wait().unwrap().is_none(), "round {round}: winner exited");
        drop(winner.stdin.take());
        assert!(winner.wait().unwrap().success());
    }
}

trait WaitOutputRef {
    fn wait_with_output_ref(&mut self) -> (Option<i32>, String);
}

impl WaitOutputRef for std::process::Child {
    fn wait_with_output_ref(&mut self) -> (Option<i32>, String) {
        use std::io::Read;
        let status = self.wait().unwrap();
        let mut stderr = String::new();
        self.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
        (status.code(), stderr)
    }
}
