use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, WritableSessionMetadata, get_control_db_path, read_session_metadata,
    register_runtime_mailbox_listener, register_server_session, write_session_metadata,
};
use pi_js_compat::js_json::JsString;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    state: PathBuf,
    agent: PathBuf,
    startup_sessions: PathBuf,
    transcript: PathBuf,
    db: JsString,
    id: String,
    content: String,
}

impl Fixture {
    fn new(id: &str) -> Self {
        Self::with_metadata(id, 1, Some(false))
    }

    fn with_metadata(id: &str, message_count: i64, is_subagent: Option<bool>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let state = root.join("private-state");
        let agent = root.join("agent-must-not-start");
        let startup_sessions = root.join("sessions-must-not-start");
        let transcript = root.join("transcripts").join(format!("{id}.jsonl"));
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let content = format!(
            "{{\"type\":\"session\",\"id\":\"{id}\"}}\n{{\"type\":\"message\",\"content\":\"private-{id}\"}}\n"
        );
        fs::write(&transcript, &content).unwrap();
        let db = get_control_db_path(JsString::from(state.to_str().unwrap()));
        write_session_metadata(
            &db,
            &WritableSessionMetadata {
                session_path: path_string(&transcript).into(),
                id: id.into(),
                cwd: path_string(&root).into(),
                name: None,
                parent_session_path: None,
                archived_at: None,
                is_archived: Some(false),
                is_subagent,
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: "2026-01-01T00:00:00.000Z".into(),
                modified_at: "2026-01-01T00:00:00.000Z".into(),
                message_count,
                first_message: "private fixture".into(),
            },
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            state,
            agent,
            startup_sessions,
            transcript,
            db,
            id: id.to_owned(),
            content,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .current_dir(&self.root)
            .env("PI_CODING_AGENT_STATE_DIR", &self.state)
            .env("PI_CODING_AGENT_DIR", &self.agent)
            .env("PI_CODING_AGENT_SESSION_DIR", &self.startup_sessions)
            .env("XDG_STATE_HOME", self.root.join("wrong-state-root"))
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .env_remove("PI_SERVER_WORKER")
            .stdin(Stdio::null());
        command
    }

    fn run(&self, operation: &str) -> Output {
        self.run_as(operation, &self.id, &self.transcript)
    }

    fn run_as(&self, operation: &str, id: &str, path: &Path) -> Output {
        self.command()
            .arg("--project-archive")
            .arg(operation)
            .arg(id)
            .arg(path)
            .output()
            .unwrap()
    }

    fn archived(&self) -> PathBuf {
        PathBuf::from(format!("{}.zst", self.transcript.display()))
    }

    fn metadata(&self, path: &Path) -> Option<pi_coding_agent::core::session_control_db::SessionMetadata> {
        read_session_metadata(&self.db, &JsString::from(path_string(path))).unwrap()
    }

    fn assert_no_startup(&self) {
        assert!(!self.agent.exists(), "normal agent startup ran");
        assert!(!self.startup_sessions.exists(), "normal session startup ran");
        assert!(
            !self.root.join("wrong-state-root").exists(),
            "used a non-private state root"
        );
    }
}

fn path_string(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn assert_success(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty(), "command printed content to stdout");
    assert!(
        output.stderr.is_empty(),
        "unexpected success stderr: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn rejection(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "command printed content to stdout");
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert!(!stderr.trim().is_empty(), "missing useful stderr");
    stderr
}

#[test]
fn malformed_invocation_is_a_one_shot_cli_error() {
    let fixture = Fixture::new("usage");
    let cases: &[&[&str]] = &[
        &["--project-archive"],
        &["--project-archive", "delete", "usage", "/tmp/usage.jsonl"],
        &["--project-archive", "archive", "usage"],
        &["--project-archive", "archive", "usage", "/tmp/usage.jsonl", "extra"],
    ];
    for args in cases {
        let output = fixture.command().args(*args).output().unwrap();
        assert!(rejection(&output).contains("usage: pi --project-archive archive|restore"));
    }
    let archived = fixture.archived();
    for path in [Path::new("relative.jsonl"), archived.as_path()] {
        let output = fixture.run_as("archive", &fixture.id, path);
        assert!(rejection(&output).contains("absolute original .jsonl path"));
    }
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}

#[test]
fn archive_restore_round_trip_and_lost_reply_retries_are_idempotent() {
    let fixture = Fixture::new("round-trip");

    assert_success(&fixture.run("archive"));
    assert!(!fixture.transcript.exists());
    assert!(fixture.archived().is_file());
    let archived = fixture.metadata(&fixture.archived()).expect("archived metadata");
    assert_eq!(archived.id, JsString::from(fixture.id.as_str()));
    assert_eq!(archived.is_archived, Some(true));
    let compressed = fs::read(fixture.archived()).unwrap();

    assert_success(&fixture.run("archive"));
    assert_eq!(fs::read(fixture.archived()).unwrap(), compressed);
    assert!(!fixture.transcript.exists());

    assert_success(&fixture.run("restore"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    let restored = fixture.metadata(&fixture.transcript).expect("restored metadata");
    assert_eq!(restored.id, JsString::from(fixture.id.as_str()));
    assert_eq!(restored.is_archived, Some(false));

    assert_success(&fixture.run("restore"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}

#[test]
fn exact_persisted_id_and_original_path_are_required() {
    let fixture = Fixture::new("exact");
    let wrong_id = fixture.run_as("archive", "some-other-id", &fixture.transcript);
    assert!(rejection(&wrong_id).contains("exact session ID and path"));

    let other = fixture.root.join("other.jsonl");
    fs::write(&other, "other transcript\n").unwrap();
    let wrong_path = fixture.run_as("archive", &fixture.id, &other);
    assert!(rejection(&wrong_path).contains("exact session ID and path"));
    assert_eq!(fs::read_to_string(&other).unwrap(), "other transcript\n");
    assert!(!PathBuf::from(format!("{}.zst", other.display())).exists());

    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    assert_eq!(fixture.metadata(&fixture.transcript).unwrap().is_archived, Some(false));
    fixture.assert_no_startup();
}

#[test]
fn rejects_non_resumable_subagent_and_resident_sessions() {
    let empty = Fixture::with_metadata("empty", 0, Some(false));
    assert!(rejection(&empty.run("archive")).contains("not resumable"));
    assert!(empty.transcript.is_file());
    assert!(!empty.archived().exists());

    let child = Fixture::with_metadata("child", 1, Some(true));
    rejection(&child.run("archive"));
    assert!(child.transcript.is_file());
    assert!(!child.archived().exists());

    let resident = Fixture::new("supervisor");
    assert!(rejection(&resident.run("archive")).contains("resident"));
    assert!(resident.transcript.is_file());
    assert!(!resident.archived().exists());
}

#[test]
fn rejects_a_session_with_a_live_listener() {
    let fixture = Fixture::new("active");
    register_runtime_mailbox_listener(
        &fixture.db,
        &RuntimeMailboxAddress {
            session_id: fixture.id.clone().into(),
            agent_id: None,
        },
        std::process::id(),
        Some(&JsString::from(path_string(&fixture.transcript))),
        Default::default(),
    )
    .unwrap();

    assert!(rejection(&fixture.run("archive")).contains("still active"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    assert_eq!(fixture.metadata(&fixture.transcript).unwrap().is_archived, Some(false));
    fixture.assert_no_startup();
}

#[test]
fn rejects_tool_sessions() {
    let fixture = Fixture::new("tool");
    register_server_session(
        &fixture.db,
        &JsString::from(path_string(&fixture.transcript)),
        None,
        true,
        None,
    )
    .unwrap();

    rejection(&fixture.run("archive"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}

#[test]
fn restore_finishes_metadata_relocation_after_file_publication() {
    let fixture = Fixture::new("partial-restore");
    assert_success(&fixture.run("archive"));
    fs::write(&fixture.transcript, &fixture.content).unwrap();
    fs::remove_file(fixture.archived()).unwrap();
    assert_eq!(fixture.metadata(&fixture.archived()).unwrap().is_archived, Some(true));

    assert_success(&fixture.run("restore"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    assert_eq!(fixture.metadata(&fixture.transcript).unwrap().is_archived, Some(false));
    assert!(fixture.metadata(&fixture.archived()).is_none());
    fixture.assert_no_startup();
}

#[test]
fn failed_restore_preserves_the_archive_for_a_retry() {
    let fixture = Fixture::new("restore-retry");
    assert_success(&fixture.run("archive"));
    let compressed = fs::read(fixture.archived()).unwrap();
    fs::create_dir(&fixture.transcript).unwrap();

    let failed = fixture.run("restore");
    assert!(rejection(&failed).contains("Restored session file already exists"));
    assert_eq!(fs::read(fixture.archived()).unwrap(), compressed);
    assert_eq!(fixture.metadata(&fixture.archived()).unwrap().is_archived, Some(true));

    fs::remove_dir(&fixture.transcript).unwrap();
    assert_success(&fixture.run("restore"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}
