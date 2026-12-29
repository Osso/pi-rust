use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, WritableSessionMetadata, get_control_db_path, read_session_metadata,
    read_session_name_state, register_runtime_mailbox_listener, register_server_session, remove_session_metadata,
    write_session_metadata,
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
        let metadata = WritableSessionMetadata {
            is_subagent,
            message_count,
            ..main_session_metadata(&transcript, id, &root)
        };
        write_session_metadata(&db, &metadata).unwrap();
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
        self.project_archive_command(operation, id, path).output().unwrap()
    }

    fn project_archive_command(&self, operation: &str, id: &str, path: &Path) -> Command {
        let mut command = self.command();
        command.arg("--project-archive").arg(operation).arg(id).arg(path);
        command
    }

    fn rename(&self, name: &str) -> Output {
        self.project_archive_command("rename", &self.id, &self.transcript)
            .arg(name)
            .output()
            .unwrap()
    }

    fn add_sub_agent(&self, id: &str) -> PathBuf {
        let path = self.root.join("transcripts").join(format!("{id}.jsonl"));
        fs::write(&path, format!("{{\"type\":\"session\",\"id\":\"{id}\"}}\n")).unwrap();
        let mut metadata = main_session_metadata(&path, id, &self.root);
        metadata.parent_session_path = Some(path_string(&self.transcript).into());
        metadata.is_subagent = Some(true);
        write_session_metadata(&self.db, &metadata).unwrap();
        path
    }

    fn register_live_listener(&self) {
        register_runtime_mailbox_listener(
            &self.db,
            &RuntimeMailboxAddress {
                session_id: self.id.clone().into(),
                agent_id: None,
            },
            std::process::id(),
            Some(&JsString::from(path_string(&self.transcript))),
            Default::default(),
        )
        .unwrap();
    }

    fn register_as_tool_session(&self) {
        register_server_session(
            &self.db,
            &JsString::from(path_string(&self.transcript)),
            None,
            true,
            None,
        )
        .unwrap();
    }

    fn archived(&self) -> PathBuf {
        PathBuf::from(format!("{}.zst", self.transcript.display()))
    }

    fn metadata(&self, path: &Path) -> Option<pi_coding_agent::core::session_control_db::SessionMetadata> {
        read_session_metadata(&self.db, JsString::from(path_string(path))).unwrap()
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

fn main_session_metadata(transcript: &Path, id: &str, cwd: &Path) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: path_string(transcript).into(),
        id: id.into(),
        cwd: path_string(cwd).into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: Some(false),
        is_subagent: Some(false),
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-01-01T00:00:00.000Z".into(),
        modified_at: "2026-01-01T00:00:00.000Z".into(),
        message_count: 1,
        first_message: "private fixture".into(),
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
        &["--project-archive", "destroy", "usage", "/tmp/usage.jsonl"],
        &["--project-archive", "archive", "usage"],
        &["--project-archive", "archive", "usage", "/tmp/usage.jsonl", "extra"],
    ];
    for args in cases {
        let output = fixture.command().args(*args).output().unwrap();
        assert!(rejection(&output).contains("usage: pi --project-archive archive|restore|delete"));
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
fn delete_removes_the_session_its_sub_agents_and_their_metadata() {
    let fixture = Fixture::new("delete");
    let child = fixture.add_sub_agent("delete-child");
    let output = fixture.run_as("delete", "some-other-id", &fixture.transcript);
    assert!(rejection(&output).contains("exact session ID and path"));
    assert!(fixture.transcript.exists());

    assert_success(&fixture.run("delete"));
    for path in [&fixture.transcript, &child] {
        assert!(!path.exists(), "{}", path.display());
        assert!(fixture.metadata(path).is_none(), "{}", path.display());
    }
    // The server repeats the operation when it could not remove its own record.
    assert_success(&fixture.run("delete"));
    fixture.assert_no_startup();
}

#[test]
fn delete_removes_moved_sub_agents_without_metadata_and_all_session_files() {
    let fixture = Fixture::new("moved");
    let history = fixture.root.join(".pi-move-test");
    fs::create_dir(&history).unwrap();
    let write = |id: &str, parent: Option<&Path>| {
        let path = history.join(format!("{id}.jsonl"));
        let parent = parent.map_or_else(String::new, |parent| {
            format!(",\"parentSession\":\"{}\"", parent.display())
        });
        fs::write(&path, format!("{{\"type\":\"session\",\"id\":\"{id}\"{parent}}}\n")).unwrap();
        let output = history.join("detached-jobs").join(id).join("job-1/output.log");
        fs::create_dir_all(output.parent().unwrap()).unwrap();
        fs::write(&output, "output").unwrap();
        let bash_output = fixture.agent.join("detached-jobs").join(id).join("bash_1/output.log");
        fs::create_dir_all(bash_output.parent().unwrap()).unwrap();
        fs::write(&bash_output, "output").unwrap();
        let attachment = history.join("attachments").join(id).join("1-mail.eml");
        fs::create_dir_all(attachment.parent().unwrap()).unwrap();
        fs::write(&attachment, "mail").unwrap();
        path
    };
    let main = write("main", None);
    let child = write("child", Some(&main));
    let grandchild = write("grandchild", Some(&child));
    let new_child = write("new-child", Some(&grandchild));
    let fork = write("fork", Some(&main));
    let other = write("other", None);
    let other_child = write("other-child", Some(&other));
    let register = |path: &Path, id: &str, is_subagent: bool, parent: &Path| {
        let mut metadata = main_session_metadata(path, id, &fixture.root);
        metadata.is_subagent = Some(is_subagent);
        metadata.parent_session_path = Some(path_string(parent).into());
        write_session_metadata(&fixture.db, &metadata).unwrap();
    };
    register(&new_child, "new-child", true, &grandchild);
    register(&fork, "fork", false, &main);

    assert_success(&fixture.run_as("delete", "main", &main));

    let artifacts = |path: &Path| {
        [
            history.join("detached-jobs"),
            fixture.agent.join("detached-jobs"),
            history.join("attachments"),
        ]
        .map(|root| root.join(path.file_stem().unwrap()))
    };
    for path in [&main, &child, &grandchild, &new_child] {
        assert!(!path.exists(), "{}", path.display());
        assert!(
            artifacts(path).iter().all(|directory| !directory.exists()),
            "{}",
            path.display()
        );
    }
    for path in [&fork, &other, &other_child] {
        assert!(path.exists(), "{}", path.display());
        assert!(
            artifacts(path).iter().all(|directory| directory.exists()),
            "{}",
            path.display()
        );
    }
}

#[test]
fn delete_accepts_a_transcript_without_metadata_only_for_the_same_session_id() {
    let fixture = Fixture::new("unlisted");
    remove_session_metadata(&fixture.db, JsString::from(path_string(&fixture.transcript))).unwrap();
    let output = fixture.run_as("delete", "some-other-id", &fixture.transcript);
    assert!(rejection(&output).contains("exact session ID and path"));
    assert!(fixture.transcript.exists());
    assert_success(&fixture.run("delete"));
    assert!(!fixture.transcript.exists());
}

#[test]
fn delete_keeps_a_session_that_is_still_active() {
    let fixture = Fixture::new("delete-live");
    fixture.register_live_listener();
    assert!(rejection(&fixture.run("delete")).contains("still active"));
    assert!(fixture.transcript.exists());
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
    fixture.register_live_listener();

    assert!(rejection(&fixture.run("archive")).contains("still active"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    assert_eq!(fixture.metadata(&fixture.transcript).unwrap().is_archived, Some(false));
    fixture.assert_no_startup();
}

#[test]
fn rejects_tool_sessions() {
    let fixture = Fixture::new("tool");
    fixture.register_as_tool_session();

    rejection(&fixture.run("archive"));
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}

#[test]
fn rename_sets_and_clears_the_private_metadata_name_without_touching_the_transcript() {
    let fixture = Fixture::new("rename");
    let original = fixture.metadata(&fixture.transcript).unwrap();

    assert_success(&fixture.rename("Planning notes"));
    let renamed = fixture.metadata(&fixture.transcript).unwrap();
    assert_eq!(renamed.name, Some("Planning notes".into()));

    assert_success(&fixture.rename(""));
    let cleared = fixture.metadata(&fixture.transcript).unwrap();
    let mut expected = original;
    expected.updated_at = cleared.updated_at.clone();
    assert_eq!(cleared, expected);
    let name_state = read_session_name_state(&fixture.db, path_string(&fixture.transcript)).unwrap();
    assert_eq!(name_state.name, None);
    assert!(name_state.has_stored_value, "clear must remain explicit");
    assert_eq!(fs::read_to_string(&fixture.transcript).unwrap(), fixture.content);
    assert!(!fixture.archived().exists());
    fixture.assert_no_startup();
}

#[test]
fn rename_requires_the_exact_persisted_id_and_original_path() {
    let fixture = Fixture::new("rename-exact");
    let other = fixture.root.join("other.jsonl");
    fs::write(&other, &fixture.content).unwrap();

    for (id, path) in [("wrong-id", &fixture.transcript), (fixture.id.as_str(), &other)] {
        let output = fixture
            .project_archive_command("rename", id, path)
            .arg("New name")
            .output()
            .unwrap();
        assert!(rejection(&output).contains("exact session ID and path"));
    }
    assert_eq!(fixture.metadata(&fixture.transcript).unwrap().name, None);
    assert!(fixture.metadata(&other).is_none());
    fixture.assert_no_startup();
}

#[test]
fn rename_refuses_archived_sessions_and_missing_transcripts() {
    let archived = Fixture::new("rename-archived");
    assert_success(&archived.run("archive"));
    let archived_metadata = archived.metadata(&archived.archived()).unwrap();
    assert!(rejection(&archived.rename("New name")).contains("archived session"));
    assert_eq!(archived.metadata(&archived.archived()).unwrap(), archived_metadata);
    assert!(!archived.transcript.exists());
    archived.assert_no_startup();

    let missing = Fixture::new("rename-missing");
    let active_metadata = missing.metadata(&missing.transcript).unwrap();
    fs::remove_file(&missing.transcript).unwrap();
    assert!(rejection(&missing.rename("New name")).contains("original session file"));
    assert_eq!(missing.metadata(&missing.transcript).unwrap(), active_metadata);
    assert!(!missing.transcript.exists());
    missing.assert_no_startup();
}

#[test]
fn rename_refuses_live_resident_and_non_main_sessions() {
    let live = Fixture::new("rename-live");
    live.register_live_listener();
    let tool = Fixture::new("rename-tool");
    tool.register_as_tool_session();
    let child = Fixture::with_metadata("rename-child", 1, Some(true));
    let resident = Fixture::new("supervisor");

    for (fixture, reason) in [
        (live, "still active"),
        (tool, "eligible main session"),
        (child, "eligible main session"),
        (resident, "resident"),
    ] {
        assert!(rejection(&fixture.rename("New name")).contains(reason));
        assert_eq!(fixture.metadata(&fixture.transcript).unwrap().name, None);
        fixture.assert_no_startup();
    }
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
