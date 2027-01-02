//! Ports `packages/coding-agent/test/sessions-command.test.ts`.

use serde_json::json;
use std::sync::Mutex;

use pi_ai::request::BoxFuture;
use pi_coding_agent::cli::{SessionsCommandDependencies, handle_sessions_command};
use pi_coding_agent::core::session_control_db::SessionMetadata;
use pi_coding_agent::core::session_tool_output::ToolResultSessionMigrationReport;
use pi_js_compat::js_json::JsString;

#[derive(Default)]
struct Harness {
    stdout: Mutex<Vec<JsString>>,
    stderr: Mutex<Vec<JsString>>,
    now_millis: i64,
    cutoff: Mutex<Option<String>>,
    archived: Vec<JsString>,
    truncate: Mutex<Option<ToolResultSessionMigrationReport>>,
    refreshed: Mutex<bool>,
    sessions: Vec<SessionMetadata>,
    compressed: Mutex<Vec<JsString>>,
}

impl SessionsCommandDependencies for Harness {
    fn stdout(&self, text: &JsString) {
        self.stdout.lock().unwrap().push(text.clone());
    }

    fn stderr(&self, text: &JsString) {
        self.stderr.lock().unwrap().push(text.clone());
    }

    fn now_millis(&self) -> i64 {
        self.now_millis
    }

    fn refresh_metadata<'a>(
        &'a self,
        _control_db_path: &'a JsString,
    ) -> BoxFuture<'a, Result<(), pi_ai::request::CallbackError>> {
        *self.refreshed.lock().unwrap() = true;
        Box::pin(async { Ok(()) })
    }

    fn archive_older_than(&self, _control_db_path: &JsString, cutoff_iso: &str) -> Result<Vec<JsString>, JsString> {
        *self.cutoff.lock().unwrap() = Some(cutoff_iso.to_owned());
        Ok(self.archived.clone())
    }

    fn control_db_path(&self) -> Result<JsString, pi_ai::request::CallbackError> {
        Ok("/tmp/injected-control.sqlite".into())
    }

    fn list_archived_sessions(&self, _db: &JsString) -> Result<Vec<SessionMetadata>, pi_ai::request::CallbackError> {
        Ok(self.sessions.clone())
    }

    fn compress_archived_session(
        &self,
        _db: &JsString,
        path: &JsString,
    ) -> Result<JsString, pi_ai::request::CallbackError> {
        if path.ends_with("broken.jsonl") {
            return Err(JsString::from("compression failed").into());
        }
        let archived = path.clone() + ".zst";
        self.compressed.lock().unwrap().push(archived.clone());
        Ok(archived)
    }

    fn agent_dir(&self) -> Result<JsString, pi_ai::request::CallbackError> {
        Ok("/tmp/pi-agent".into())
    }

    fn truncate_tool_output(
        &self,
        agent_dir: &JsString,
    ) -> Result<ToolResultSessionMigrationReport, pi_ai::request::CallbackError> {
        assert_eq!(agent_dir.to_utf8().unwrap(), "/tmp/pi-agent");
        Ok(self.truncate.lock().unwrap().take().unwrap_or_default())
    }
}

fn lines(output: &Mutex<Vec<JsString>>) -> Vec<String> {
    output
        .lock()
        .unwrap()
        .iter()
        .map(|text| text.to_utf8().unwrap())
        .collect()
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn report(
    truncated_messages: usize,
    changed_files: usize,
    skipped_malformed: usize,
) -> ToolResultSessionMigrationReport {
    ToolResultSessionMigrationReport {
        scanned_files: 3,
        changed_files,
        truncated_messages,
        skipped_malformed_files: skipped_malformed,
        ..Default::default()
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn default_archive_compresses_the_file_and_relocates_metadata() {
    use pi_coding_agent::core::session_control_db::{
        WritableSessionMetadata, read_session_metadata, write_session_metadata,
    };
    use pi_coding_agent::core::session_transcript::read_session_transcript_bytes;
    struct Defaults;
    impl SessionsCommandDependencies for Defaults {}
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("old.jsonl");
    let db: JsString = directory.path().join("control.sqlite").to_str().unwrap().into();
    let bytes = b"{\"type\":\"session\",\"version\":3,\"id\":\"old\"}\n";
    std::fs::write(&source, bytes).unwrap();
    let metadata: WritableSessionMetadata = serde_json::from_value(json!({
        "sessionPath": source, "id": "old", "cwd": "/work",
        "createdAt": "2020-01-01T00:00:00.000Z", "modifiedAt": "2020-01-01T00:00:00.000Z",
        "messageCount": 0, "firstMessage": "",
    }))
    .unwrap();
    write_session_metadata(&db, &metadata).unwrap();
    let archived = Defaults.archive_older_than(&db, "2026-01-01T00:00:00.000Z").unwrap();
    let expected: JsString = format!("{}.zst", source.display()).into();
    assert_eq!(archived.as_slice(), std::slice::from_ref(&expected));
    assert!(!source.exists());
    assert_eq!(read_session_transcript_bytes(&expected).unwrap(), bytes);
    assert!(read_session_metadata(&db, metadata.session_path).unwrap().is_none());
    assert!(
        read_session_metadata(&db, expected)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
}

/// QA r71: `pi sessions archive` removed the transcript of a session a live process had open.
/// Like idle archiving, it now skips sessions whose health row names a running process.
#[test]
fn archive_skips_sessions_open_in_a_live_process() {
    use pi_coding_agent::core::session_control_db::{
        WritableSessionMetadata, write_session_health, write_session_metadata,
    };
    use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionHealthRecord, empty_session_health};
    struct Defaults;
    impl SessionsCommandDependencies for Defaults {}
    let directory = tempfile::tempdir().unwrap();
    let db: JsString = directory.path().join("control.sqlite").to_str().unwrap().into();
    for id in ["idle", "live"] {
        let source = directory.path().join(format!("{id}.jsonl"));
        std::fs::write(
            &source,
            format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\"}}\n"),
        )
        .unwrap();
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath": source, "id": id, "cwd": "/work",
            "createdAt": "2020-01-01T00:00:00.000Z", "modifiedAt": "2020-01-01T00:00:00.000Z",
            "messageCount": 0, "firstMessage": "",
        }))
        .unwrap();
        write_session_metadata(&db, &metadata).unwrap();
    }
    write_session_health(
        &db,
        &SessionHealthRecord {
            pid: Some(std::process::id()),
            check_status: SessionCheckStatus::Ok,
            ..empty_session_health("live", "2026-01-01T00:00:00.000Z")
        },
    )
    .unwrap();

    let archived = Defaults.archive_older_than(&db, "2026-01-01T00:00:00.000Z").unwrap();

    let idle: JsString = format!("{}.zst", directory.path().join("idle.jsonl").display()).into();
    assert_eq!(archived, vec![idle]);
    assert!(
        directory.path().join("live.jsonl").exists(),
        "the live session was archived"
    );
}

#[test]
fn archives_sessions_using_a_five_day_default_cutoff() {
    runtime().block_on(async {
        let harness = Harness {
            now_millis: 1_783_641_600_000,
            archived: vec!["/tmp/old.jsonl".into(), "/tmp/older.jsonl".into()],
            ..Default::default()
        };
        let outcome = handle_sessions_command(&args(&["sessions", "archive"]), &harness)
            .await
            .unwrap();

        assert!(outcome.handled);
        assert_eq!(outcome.exit_code, None);
        assert_eq!(
            harness.cutoff.lock().unwrap().as_deref(),
            Some("2026-07-05T00:00:00.000Z")
        );
        assert_eq!(lines(&harness.stdout), vec!["Archived 2 sessions older than 5 days.\n"]);
        assert!(harness.stderr.lock().unwrap().is_empty());
        assert!(*harness.refreshed.lock().unwrap());
    });
}

#[test]
fn accepts_an_explicit_day_cutoff() {
    runtime().block_on(async {
        let harness = Harness {
            now_millis: 1_783_641_600_000,
            ..Default::default()
        };
        let outcome = handle_sessions_command(&args(&["sessions", "archive", "--older-than", "2"]), &harness)
            .await
            .unwrap();

        assert!(outcome.handled);
        assert_eq!(
            harness.cutoff.lock().unwrap().as_deref(),
            Some("2026-07-08T00:00:00.000Z")
        );
        assert_eq!(lines(&harness.stdout), vec!["Archived 0 sessions older than 2 days.\n"]);
    });
}

#[test]
fn rejects_invalid_archive_arguments() {
    runtime().block_on(async {
        for argv in [
            vec!["sessions", "archive", "--older-than", "0"],
            vec!["sessions", "archive", "--older-than", "-1"],
            vec!["sessions", "archive", "--older-than", "nope"],
            vec!["sessions", "archive", "--older-than"],
            vec!["sessions", "archive", "--older-than", "1", "extra"],
            vec!["sessions", "archive", "1"],
        ] {
            let harness = Harness {
                now_millis: 1_783_641_600_000,
                ..Default::default()
            };
            let outcome = handle_sessions_command(
                &argv.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>(),
                &harness,
            )
            .await
            .unwrap();
            assert!(outcome.handled, "argv: {argv:?}");
            assert_eq!(outcome.exit_code, Some(1), "argv: {argv:?}");
            assert!(harness.stdout.lock().unwrap().is_empty(), "argv: {argv:?}");
            assert_eq!(harness.stderr.lock().unwrap().len(), 1, "argv: {argv:?}");
        }
    });
}

/// QA r75: `pi sessions <sub> --help` printed usage to stderr with exit 1.
#[test]
fn subcommand_help_prints_usage_without_running_the_subcommand() {
    runtime().block_on(async {
        for sub in ["archive", "compress-archived", "truncate-tool-output"] {
            for flag in ["--help", "-h"] {
                let harness = Harness {
                    now_millis: 1_783_641_600_000,
                    ..Default::default()
                };
                let outcome = handle_sessions_command(&args(&["sessions", sub, flag]), &harness)
                    .await
                    .unwrap();
                assert_eq!(outcome.exit_code, Some(0), "{sub} {flag}");
                assert!(
                    lines(&harness.stdout)
                        .concat()
                        .starts_with("Usage:\n  pi sessions archive"),
                    "{sub} {flag}"
                );
                assert!(harness.stderr.lock().unwrap().is_empty(), "{sub} {flag}");
                assert!(harness.cutoff.lock().unwrap().is_none(), "{sub} {flag}");
                assert!(!*harness.refreshed.lock().unwrap(), "{sub} {flag}");
                assert!(harness.compressed.lock().unwrap().is_empty(), "{sub} {flag}");
            }
        }
    });
}

#[test]
fn reports_tool_result_truncation_through_the_migration_command() {
    runtime().block_on(async {
        let harness = Harness::default();
        *harness.truncate.lock().unwrap() = Some(report(4, 2, 1));
        let outcome = handle_sessions_command(&args(&["sessions", "truncate-tool-output"]), &harness)
            .await
            .unwrap();

        assert!(outcome.handled);
        assert_eq!(outcome.exit_code, None);
        assert_eq!(
            lines(&harness.stdout),
            vec!["Truncated 4 tool results in 2 sessions. Skipped 1 file.\n"]
        );
        assert!(harness.stderr.lock().unwrap().is_empty());
    });
}

#[test]
fn reports_migration_errors_and_sets_a_failing_exit_code() {
    runtime().block_on(async {
        let harness = Harness::default();
        let mut migration = report(0, 0, 1);
        migration.errors = vec!["/tmp/broken.jsonl: malformed JSONL".into()];
        *harness.truncate.lock().unwrap() = Some(migration);
        let outcome = handle_sessions_command(&args(&["sessions", "truncate-tool-output"]), &harness)
            .await
            .unwrap();

        assert!(outcome.handled);
        assert_eq!(outcome.exit_code, Some(1));
        assert_eq!(
            lines(&harness.stdout),
            vec!["Truncated 0 tool results in 0 sessions. Skipped 1 file.\n"]
        );
        assert_eq!(
            lines(&harness.stderr),
            vec!["Migration errors:\n/tmp/broken.jsonl: malformed JSONL\n"]
        );
    });
}

#[test]
fn migration_errors_reach_stderr_with_raw_utf16_units() {
    runtime().block_on(async {
        let harness = Harness::default();
        let mut migration = report(0, 0, 1);
        let path = JsString::from_utf16(vec![0x2f, 0xd800, 0x2e, 0x6a]);
        migration.errors = vec![path.clone() + ": malformed JSONL"];
        *harness.truncate.lock().unwrap() = Some(migration);
        handle_sessions_command(&args(&["sessions", "truncate-tool-output"]), &harness)
            .await
            .unwrap();

        let expected = JsString::from("Migration errors:\n") + &path + ": malformed JSONL\n";
        assert_eq!(harness.stderr.lock().unwrap().as_slice(), [expected]);
    });
}

#[test]
fn prints_help_and_ignores_non_sessions_commands() {
    runtime().block_on(async {
        let harness = Harness::default();
        let outcome = handle_sessions_command(&args(&["sessions", "--help"]), &harness)
            .await
            .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(lines(&harness.stdout)[0].starts_with("Usage:\n  pi sessions archive"));
        assert!(harness.stderr.lock().unwrap().is_empty());

        let harness = Harness::default();
        let outcome = handle_sessions_command(&args(&["sessions"]), &harness).await.unwrap();
        assert_eq!(outcome.exit_code, Some(1));
        assert!(harness.stdout.lock().unwrap().is_empty());
        assert_eq!(harness.stderr.lock().unwrap().len(), 1);

        let harness = Harness::default();
        let outcome = handle_sessions_command(&args(&["status"]), &harness).await.unwrap();
        assert!(!outcome.handled);
        assert_eq!(outcome.exit_code, None);
    });
}

fn redact_secrets_command(root: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["sessions", "redact-secrets"])
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.join("state"))
        .env("TMPDIR", root.join("tmp"))
        .stdin(std::process::Stdio::null());
    command
}

#[cfg(unix)]
#[test]
fn redact_secrets_counts_first_and_overwrites_only_with_apply() {
    use std::os::unix::fs::PermissionsExt;
    const VALUE: &str = "redact-\"quoted\"-value-31";
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    for directory in ["agent/sessions/nested", "state", "tmp"] {
        std::fs::create_dir_all(path(directory)).unwrap();
    }
    let set_mode = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let session = path("agent/sessions/nested/one.jsonl");
    let line = |text: &str| json!({"type":"message","content":text}).to_string();
    let original = format!("{}\n{}\n", line("before"), line(&format!("a {VALUE} b {VALUE}")));
    std::fs::write(&session, &original).unwrap();
    let archive = path("agent/sessions/old.jsonl.zst");
    std::fs::write(&archive, zstd::stream::encode_all(original.as_bytes(), 0).unwrap()).unwrap();
    let archived = std::fs::read(&archive).unwrap();
    set_mode(&archive, 0o640);
    let archive_time = std::fs::metadata(&archive).unwrap().modified().unwrap();
    let login = path("agent/auth.json");
    let login_text = json!({"key": VALUE}).to_string();
    std::fs::write(&login, &login_text).unwrap();
    let temp_log = path("tmp/pi-tool-0011.log");
    std::fs::write(&temp_log, VALUE).unwrap();
    set_mode(&temp_log, 0o644);
    std::fs::write(path("tmp/unrelated.log"), VALUE).unwrap();
    let values = path("values");
    std::fs::write(
        &values,
        format!("JIRA_API_TOKEN={VALUE}\nOTHER_API_TOKEN=some-other-value\n"),
    )
    .unwrap();
    let run = |arguments: &[&str]| {
        redact_secrets_command(root.path())
            .args(["--name", "JIRA_API_TOKEN", "--values-file"])
            .arg(&values)
            .args(arguments)
            .output()
            .unwrap()
    };

    set_mode(&values, 0o644);
    let refused = run(&[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("other users can read this file"));
    set_mode(&values, 0o600);

    for (arguments, action) in [(&[][..], "Would replace"), (&["--apply"][..], "Replaced")] {
        assert_eq!(std::fs::read_to_string(&session).unwrap(), original);
        assert_eq!(std::fs::read(&archive).unwrap(), archived);
        let output = run(arguments);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for expected in [
            format!("{}: JIRA_API_TOKEN=2\n", session.display()),
            format!("{}: JIRA_API_TOKEN=2\n", archive.display()),
            format!("{}: JIRA_API_TOKEN=1 (report only)\n", login.display()),
            format!("{action}: JIRA_API_TOKEN=5\n"),
        ] {
            assert!(stdout.contains(&expected), "{stdout}");
        }
        assert!(!stdout.contains("quoted"), "{stdout}");
    }

    let cleaned = std::fs::read_to_string(&session).unwrap();
    assert_eq!(cleaned.len(), original.len());
    let entries: Vec<serde_json::Value> = cleaned
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(entries[0]["content"], "before");
    let filler = "[secret:JIRA_API_TOKEN]***";
    assert_eq!(entries[1]["content"], format!("a {filler} b {filler}"));
    let restored = zstd::stream::decode_all(std::fs::File::open(&archive).unwrap()).unwrap();
    assert_eq!(String::from_utf8(restored).unwrap(), cleaned);
    let archive_state = std::fs::metadata(&archive).unwrap();
    assert_eq!(archive_state.permissions().mode() & 0o777, 0o640);
    assert_eq!(archive_state.modified().unwrap(), archive_time);
    assert_eq!(std::fs::read_to_string(&login).unwrap(), login_text);
    assert_eq!(
        std::fs::metadata(&temp_log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(std::fs::read_to_string(path("tmp/unrelated.log")).unwrap(), VALUE);
    let again = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(again.contains("Would replace: none\n"), "{again}");
}

#[test]
fn redact_secrets_removes_a_search_copy_only_on_apply() {
    let root = tempfile::tempdir().unwrap();
    for directory in ["agent/sessions", "state", "tmp"] {
        std::fs::create_dir_all(root.path().join(directory)).unwrap();
    }
    let session = root.path().join("agent/sessions/one.jsonl");
    let copy = root.path().join("agent/sessions/one.jsonl.history-search");
    let secret = "test-value-for-history-search-redaction";
    std::fs::write(&session, format!("{{\"text\":\"{secret}\"}}\n")).unwrap();
    std::fs::write(&copy, zstd::stream::encode_all(secret.as_bytes(), 3).unwrap()).unwrap();
    let run = |apply: bool| {
        let mut command = redact_secrets_command(root.path());
        command
            .args(["--name", "HISTORY_SEARCH_FIXTURE_TOKEN"])
            .env("HISTORY_SEARCH_FIXTURE_TOKEN", secret);
        if apply {
            command.arg("--apply").arg(&session);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains(".history-search"), "{stdout}");
        assert!(stdout.contains("HISTORY_SEARCH_FIXTURE_TOKEN=1"), "{stdout}");
    };
    run(false);
    assert!(copy.exists());
    run(true);
    assert!(!copy.exists());
    assert!(!std::fs::read_to_string(&session).unwrap().contains(secret));
}

#[test]
fn redact_secrets_fails_when_a_chosen_variable_has_no_usable_value() {
    let root = tempfile::tempdir().unwrap();
    let output = redact_secrets_command(root.path())
        .args(["--name", "NOTION_API_TOKEN"])
        .env("NOTION_API_TOKEN", "short")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("No usable value for: NOTION_API_TOKEN"), "{stderr}");
}

#[test]
fn redact_secrets_deletes_only_old_bash_launch_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("tmp")).unwrap();
    let jobs = root.path().join("agent/sessions/detached-jobs");
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let [old_bash, old_pyrun, starting_bash] = ["old-bash", "old-pyrun", "starting-bash"].map(|job| {
        let launch = jobs.join(job).join("launch.json");
        std::fs::create_dir_all(launch.parent().unwrap()).unwrap();
        std::fs::write(&launch, "{}").unwrap();
        launch
    });
    std::fs::write(old_pyrun.with_file_name("script.py"), "pass").unwrap();
    for launch in [&old_bash, &old_pyrun] {
        let file = std::fs::File::options().write(true).open(launch).unwrap();
        file.set_modified(an_hour_ago).unwrap();
    }

    for (arguments, expected) in [(&[][..], "Would delete: 1 old"), (&["--apply"][..], "Deleted: 1 old")] {
        assert!(old_bash.exists());
        let output = redact_secrets_command(root.path())
            .args(["--name", "JIRA_API_TOKEN"])
            .args(arguments)
            .env("JIRA_API_TOKEN", "a-value-that-no-file-has")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains(expected), "{stdout}");
    }

    assert!(!old_bash.exists());
    assert!(old_pyrun.exists());
    assert!(starting_bash.exists(), "a starting job still reads its launch file");
}

#[test]
fn redact_secrets_leaves_a_damaged_archive_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("agent/sessions");
    for directory in [&sessions, &root.path().join("tmp")] {
        std::fs::create_dir_all(directory).unwrap();
    }
    let archive = sessions.join("damaged.jsonl.zst");
    let mut bytes = zstd::stream::encode_all(&b"{\"text\":\"a-secret-in-an-archive\"}\n"[..], 0).unwrap();
    bytes.truncate(bytes.len() - 4);
    std::fs::write(&archive, &bytes).unwrap();
    let output = redact_secrets_command(root.path())
        .args(["--name", "JIRA_API_TOKEN", "--apply"])
        .env("JIRA_API_TOKEN", "a-secret-in-an-archive")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("damaged.jsonl.zst"));
    assert_eq!(std::fs::read(&archive).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 1, "no copy stays behind");
}
