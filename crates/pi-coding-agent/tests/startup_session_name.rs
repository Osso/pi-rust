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
            lines
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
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

/// A real RPC-mode writer holding `session`, as a `pi server` worker would.
fn spawn_rpc_writer(dirs: &CliDirs, session: &str) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--session", session])
        .current_dir(&dirs.project_dir)
        .env("PI_CODING_AGENT_DIR", &dirs.agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", &dirs.state_dir)
        .env("PI_OFFLINE", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("writer")
}

fn exit_code_and_stderr(child: &mut std::process::Child) -> (Option<i32>, String) {
    use std::io::Read;
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    (status.code(), stderr)
}

#[test]
fn second_writer_is_refused_while_another_process_holds_the_session() {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let before = std::fs::read(&dirs.session_file).expect("session bytes");
    let mut writer = spawn_rpc_writer(&dirs, &session);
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
    for round in 0..5 {
        let mut writers = [spawn_rpc_writer(&dirs, &session), spawn_rpc_writer(&dirs, &session)];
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
        let loser = exit_code_and_stderr(&mut writers[refused[0]]);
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

/// QA r84: a process that loses the session to another writer must not apply its `--name`; the
/// name used to be written before ownership was acquired.
#[test]
fn only_the_winning_writer_applies_its_startup_name() {
    let dirs = setup();
    let session = dirs.session_file.display().to_string();
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dirs.state_dir.as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let spawn_named = |name: &str| {
        Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["--mode", "rpc", "--session", &session, "--name", name])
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
    for round in 0..8 {
        let names = [format!("first-{round}"), format!("second-{round}")];
        let mut writers = [spawn_named(&names[0]), spawn_named(&names[1])];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let loser = loop {
            if let Some(index) = (0..2).find(|index| writers[*index].try_wait().unwrap().is_some()) {
                break index;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: both writers kept running"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let (code, stderr) = exit_code_and_stderr(&mut writers[loser]);
        assert_eq!(code, Some(1), "round {round}: {stderr}");
        let winner_name = JsString::from(names[1 - loser].as_str());
        let read_name = || {
            read_session_metadata(&control_db_path, &session)
                .expect("metadata")
                .and_then(|metadata| metadata.name)
        };
        while read_name().as_ref() != Some(&winner_name) {
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: name {:?}, winner {winner_name:?}",
                read_name()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let winner = &mut writers[1 - loser];
        drop(winner.stdin.take());
        assert!(winner.wait().unwrap().success(), "round {round}");
        assert_eq!(read_name().as_ref(), Some(&winner_name), "round {round}");
    }
}

#[test]
fn live_in_process_child_transcript_is_refused() {
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, read_runtime_mailbox_listener,
        register_runtime_mailbox_listener,
    };
    let dirs = setup();
    let child = dirs.session_file.display().to_string();
    let parent_file = dirs.session_file.with_file_name("parent.jsonl");
    let mut parent = spawn_rpc_writer(&dirs, &parent_file.display().to_string());
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dirs.state_dir.as_os_str()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while pi_coding_agent::core::session_control_db::list_runtime_mailbox_listeners(control_db_path.clone())
        .unwrap()
        .iter()
        .all(|listener| listener.pid != parent.id())
    {
        assert!(std::time::Instant::now() < deadline, "parent never registered");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // An in-process child agent registers its own transcript under its agent ID, in the parent's process.
    let child_address = RuntimeMailboxAddress {
        agent_id: Some("child-agent".into()),
        session_id: "startup-session".into(),
    };
    register_runtime_mailbox_listener(
        control_db_path.clone(),
        &child_address,
        parent.id(),
        None,
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some("child-runtime".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        read_runtime_mailbox_listener(control_db_path, &child_address)
            .unwrap()
            .is_some()
    );
    let before = std::fs::read(&dirs.session_file).unwrap();
    let second = ["--session", &child, "--model", "missing-model", "-p", "hi"];

    let refused = run_cli(&second, &dirs);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    let message = format!(
        "Error: Session startup-session is already open in pi process {}. Attach to it through pi server instead.",
        parent.id()
    );
    assert!(refused.stderr.contains(&message), "{}", refused.stderr);
    assert_eq!(std::fs::read(&dirs.session_file).unwrap(), before);

    drop(parent.stdin.take());
    assert!(parent.wait().unwrap().success());
    let reopened = run_cli(&second, &dirs);
    assert!(!reopened.stderr.contains("already open"), "{}", reopened.stderr);
}

#[test]
fn empty_cleanup_cli_sweeps_before_selection_and_name_validation_except_without_supervisor() {
    use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
    for (no_supervisor, missing_selection) in [(false, false), (false, true), (true, false)] {
        let dirs = setup();
        let db = get_control_db_path(dirs.state_dir.to_str().unwrap());
        let file = JsString::from(dirs.project_dir.join("abandoned.jsonl").to_str().unwrap());
        let row: WritableSessionMetadata = serde_json::from_value(json!({
                "id":"abandoned", "sessionPath":file, "cwd":dirs.project_dir,
                "messageCount":0,"firstMessage":"","createdAt":"2026-10-23T00:00:00.000Z","modifiedAt":"2026-10-23T00:00:00.000Z"
            })).unwrap();
        write_session_metadata(&db, &row).unwrap();
        let session = if missing_selection {
            "not-a-real-session"
        } else {
            dirs.session_file.to_str().unwrap()
        };
        let args = if no_supervisor {
            vec![
                "--no-session",
                "--no-supervisor",
                "--model",
                "missing-model",
                "-p",
                "hi",
            ]
        } else {
            vec![
                "--session",
                session,
                "--name",
                "   ",
                "--model",
                "missing-model",
                "-p",
                "hi",
            ]
        };
        let result = run_cli(&args, &dirs);
        assert_eq!(result.code, 1, "{}", result.stderr);
        let expected_error = if no_supervisor {
            "missing-model"
        } else if missing_selection {
            "No session found matching 'not-a-real-session'"
        } else {
            "--name requires a non-empty value"
        };
        assert!(result.stderr.contains(expected_error), "{}", result.stderr);
        assert_eq!(read_session_metadata(&db, &file).unwrap().is_some(), no_supervisor);
    }
}
