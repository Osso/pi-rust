use pi_coding_agent::core::session_manager::get_default_session_dir;
use pi_js_compat::js_json::JsString;
use serde_json::json;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

fn run_export(root: &Path, args: &[&str]) -> Output {
    run_export_with_session_dir(root, args, None)
}

fn run_export_with_session_dir(root: &Path, args: &[&str], session_dir: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(args)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .env_remove("PI_PACKAGE_DIR")
        .env_remove("PI_CODING_AGENT_SESSION_DIR")
        .stdin(std::process::Stdio::null());
    if let Some(session_dir) = session_dir {
        command.env("PI_CODING_AGENT_SESSION_DIR", session_dir);
    }
    command.output().expect("run terminal export")
}

/// Frozen `writeDiagnosticsToStderr` uses the default `chalk` (stdout's color level): with stdout on
/// a terminal and stderr redirected to a file, argument errors are still red.
#[test]
fn argument_errors_are_colored_by_the_stdout_terminal() {
    let root = tempfile::tempdir().unwrap();
    let stderr_path = root.path().join("stderr.txt");
    let command = format!(
        "'{}' --export-terminal session.jsonl --export-columns 0 2>'{}'",
        env!("CARGO_BIN_EXE_pi"),
        stderr_path.display()
    );
    let status = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(root.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.path().join("home"))
        .env("PI_CODING_AGENT_DIR", root.path().join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.path().join("state"))
        .env("PI_OFFLINE", "1")
        // Without SHELL, `script` runs the login shell of the account, which can be nologin.
        .env("SHELL", "/bin/sh")
        .env("TERM", "xterm-256color")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run script");
    assert_eq!(status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&stderr_path).unwrap(),
        "\u{1b}[31mError: --export-columns must be between 1 and 10000\u{1b}[39m\n"
    );
}

#[test]
fn terminal_export_rejects_incompatible_flags_before_runtime_startup() {
    let root = tempfile::tempdir().unwrap();
    let output = run_export(
        root.path(),
        &["--export-terminal", "session.jsonl", "--export-columns", "80", "--help"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Error: --export-terminal accepts only --export-columns, --session-dir, and --offline\n"
    );
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        0,
        "read-only path must not create settings, sessions or control DB"
    );
}

fn assistant(stop_reason: &str, content: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"role":"assistant","content":content,"api":"faux","provider":"faux","model":"model","usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":2,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":stop_reason,"timestamp":8})
}

#[test]
fn terminal_export_global_prefix_breaks_timestamp_ties_by_directory_then_file() {
    const TIMESTAMP: &str = "2026-01-01T00:00:00.000Z";
    const TIMESTAMP_MS: u64 = 1_767_225_600_000;
    let root = tempfile::tempdir().unwrap();
    let agent_dir = JsString::from(root.path().join("agent").to_str().unwrap());
    let file_timestamp = TIMESTAMP.replace([':', '.'], "-");
    let modified = UNIX_EPOCH + Duration::from_millis(TIMESTAMP_MS);

    // The encoded `pi--` suffix comes before `pi---rust--`, but `pi--/` comes after
    // `pi---rust--/` in a full-path string sort. All candidates share the same activity time.
    for (project, id, text) in [
        ("pi---rust", "019b76da-a800-7000-8000-000000000001", "Other project"),
        ("pi", "019b76da-a800-7000-8000-000000000003", "Later file in pi"),
        ("pi", "019b76da-a800-7000-8000-000000000002", "First file in pi"),
    ] {
        let cwd = root.path().join(project);
        fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.to_str().unwrap();
        let dir = get_default_session_dir(&JsString::from(cwd), Some(&agent_dir)).unwrap();
        let path = Path::new(&dir.to_utf8().unwrap()).join(format!("{file_timestamp}_{id}.jsonl"));
        let header = json!({"type":"session","version":3,"id":id,"timestamp":TIMESTAMP,"cwd":cwd});
        let entry = json!({
            "type": "message",
            "id": "1234bcde",
            "parentId": null,
            "timestamp": TIMESTAMP,
            "message": {"role":"user","content":text,"timestamp":TIMESTAMP_MS},
        });
        fs::write(&path, format!("{header}\n{entry}\n")).unwrap();
        File::open(path).unwrap().set_modified(modified).unwrap();
    }

    // Run from outside both projects, with a prefix (not an exact ID) and no directory override.
    let output = run_export(
        root.path(),
        &["--export-terminal", "019b76da", "--export-columns", "80"],
    );
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("First file in pi"), "exported {stdout:?}");
    assert!(!stdout.contains("Other project"));
    assert!(!stdout.contains("Later file in pi"));
}

#[test]
fn terminal_export_missing_id_and_missing_external_alias_do_not_create_state() {
    let root = tempfile::tempdir().unwrap();
    for (session, code, message) in [
        (
            "no-such-session",
            4,
            "Error: No session found matching 'no-such-session'\n",
        ),
        (
            "claude/abc",
            1,
            "Error: External session aliases are not supported by read-only terminal export\n",
        ),
    ] {
        let output = run_export(root.path(), &["--export-terminal", session, "--export-columns", "80"]);
        assert_eq!(output.status.code(), Some(code), "{session}");
        assert!(output.stdout.is_empty());
        assert_eq!(String::from_utf8(output.stderr).unwrap(), message);
    }
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn terminal_export_allows_an_existing_path_that_matches_an_external_alias() {
    let root = tempfile::tempdir().unwrap();
    let alias_path = root.path().join("claude/abc");
    std::fs::create_dir_all(alias_path.parent().unwrap()).unwrap();
    let header = json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-01-01T00:00:00.000Z","cwd":root.path()});
    let message = json!({"type":"message","id":"first","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z","message":{"role":"user","content":"Alias path history","timestamp":1}});
    std::fs::write(&alias_path, format!("{header}\n{message}\n")).unwrap();

    let output = run_export(
        root.path(),
        &["--export-terminal", "claude/abc", "--export-columns", "80"],
    );

    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert!(String::from_utf8(output.stdout).unwrap().contains("Alias path history"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(alias_path.parent().unwrap()).unwrap().count(), 1);
}

/// A saved JPEG tool result under Kitty must not panic the export (images are disabled there).
#[test]
fn terminal_export_with_kitty_and_a_saved_jpeg_tool_result_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history.jsonl");
    let header = json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-01-01T00:00:00.000Z","cwd":root.path()});
    let messages = [
        assistant(
            "toolUse",
            vec![json!({"type":"toolCall","id":"t1","name":"read","arguments":{"path":"photo.jpg"}})],
        ),
        json!({"role":"toolResult","toolCallId":"t1","toolName":"read","content":[{"type":"text","text":"Read image file [image/jpeg]"},{"type":"image","data":"/9j/4AAQSkZJRgABAQAAAQABAAD/2w==","mimeType":"image/jpeg"}],"isError":false,"timestamp":9}),
    ];
    let mut lines = vec![header.to_string()];
    for (index, message) in messages.into_iter().enumerate() {
        lines.push(json!({"type":"message","id":format!("m{index}"),"parentId":index.checked_sub(1).map(|i|format!("m{i}")),"timestamp":"2026-01-01T00:00:00.000Z","message":message}).to_string());
    }
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let args = [
        "--export-terminal",
        path.to_str().unwrap(),
        "--export-columns",
        "60",
        "--offline",
    ];
    let plain = run_export(root.path(), &args);
    let mut kitty = Command::new(env!("CARGO_BIN_EXE_pi"));
    kitty
        .args(args)
        .current_dir(root.path())
        .env("HOME", root.path().join("home"))
        .env("PI_CODING_AGENT_DIR", root.path().join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .env("KITTY_WINDOW_ID", "1")
        .env_remove("TMUX")
        .env_remove("PI_PACKAGE_DIR")
        .env_remove("PI_CODING_AGENT_SESSION_DIR")
        .stdin(std::process::Stdio::null());
    let kitty = kitty.output().unwrap();
    assert_eq!(
        kitty.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&kitty.stderr)
    );
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(kitty.stdout, plain.stdout);
}

fn strip_sgr(bytes: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b {
            while index < bytes.len() && bytes[index] != b'm' {
                index += 1;
            }
        } else {
            plain.push(bytes[index]);
        }
        index += 1;
    }
    plain
}

/// A saved user message that starts with a skill block exports as the `[skill]` invocation line plus
/// the remaining user text with its expand key, and the read-only export leaves the session file and root untouched.
#[test]
fn terminal_export_renders_a_saved_skill_block_without_writing_session_data() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history.jsonl");
    let header = json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-01-01T00:00:00.000Z","cwd":root.path()});
    let text = "<skill name=\"deploy-checklist\" location=\"/skills/deploy/SKILL.md\">\nRun the release steps.\n</skill>\n\nPlease ship build 42";
    let message = json!({"type":"message","id":"first","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z","message":{"role":"user","content":text,"timestamp":1}});
    let saved = format!("{header}\n{message}\n");
    std::fs::write(&path, &saved).unwrap();

    let output = run_export(
        root.path(),
        &["--export-terminal", path.to_str().unwrap(), "--export-columns", "80"],
    );

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let skill_line = stdout
        .lines()
        .find(|line| line.contains("[skill]"))
        .unwrap_or_else(|| panic!("no skill line in {stdout:?}"));
    let plain_skill_line = String::from_utf8(strip_sgr(skill_line.as_bytes())).unwrap();
    assert!(
        plain_skill_line.contains("[skill] deploy-checklist (ctrl+o to expand)"),
        "{plain_skill_line:?}"
    );
    assert!(stdout.contains("Please ship build 42"), "{stdout:?}");
    assert!(!stdout.contains("<skill"), "raw skill markup leaked: {stdout:?}");
    assert!(
        !stdout.contains("Run the release steps."),
        "collapsed skill shows its body: {stdout:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

fn one_message_session(root: &Path, text: &str) -> std::path::PathBuf {
    let path = root.join("history.jsonl");
    let header = json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-01-01T00:00:00.000Z","cwd":root});
    let message = json!({"type":"message","id":"first","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z","message":assistant("stop", vec![json!({"type":"text","text":text})])});
    std::fs::write(&path, format!("{header}\n{message}\n")).unwrap();
    path
}

/// QA round 26: saved DCS, SOS, PM and APC strings and C1 OSC strings are removed with their
/// payload; only the text around them is exported (export-terminal.md).
#[test]
fn terminal_export_removes_saved_control_strings_with_their_payload() {
    let root = tempfile::tempdir().unwrap();
    let text = "A\u{1b}PDCSPAYLOAD\u{1b}\\B\u{1b}XSOSPAYLOAD\u{1b}\\C\u{1b}^PMPAYLOAD\u{9c}D\u{1b}_APCPAYLOAD\u{1b}\\E\u{9d}0;OSCPAYLOAD\u{7}F\u{90}C1DCSPAYLOAD\u{9c}G";
    let path = one_message_session(root.path(), text);

    let output = run_export(
        root.path(),
        &["--export-terminal", path.to_str().unwrap(), "--export-columns", "80"],
    );

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plain = String::from_utf8(strip_sgr(&output.stdout)).unwrap();
    assert!(plain.contains("ABCDEFG"), "{plain:?}");
    assert!(!plain.contains("PAYLOAD"), "{plain:?}");
}

/// Widths above 10000 are argument errors (supervisor-approved limit; rendering pads every line to
/// the width, so 2^53-1 used to abort on allocation). 10000 itself renders.
#[test]
fn terminal_export_accepts_widths_up_to_ten_thousand_columns() {
    let root = tempfile::tempdir().unwrap();
    let path = one_message_session(root.path(), "wide history");
    // QA r143 EDZ F2: an invalid width reports only its range error, not a missing flag.
    for (columns, code) in [
        ("10000", 0),
        ("10001", 1),
        ("9007199254740991", 1),
        ("0", 1),
        ("1.5", 1),
    ] {
        let output = run_export(
            root.path(),
            &["--export-terminal", path.to_str().unwrap(), "--export-columns", columns],
        );
        assert_eq!(output.status.code(), Some(code), "{columns}");
        if code == 0 {
            assert!(String::from_utf8(output.stdout).unwrap().contains("wide history"));
        } else {
            assert!(output.stdout.is_empty());
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                "Error: --export-columns must be between 1 and 10000\n"
            );
        }
    }
    let missing = run_export(root.path(), &["--export-terminal", path.to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(missing.stderr).unwrap(),
        "Error: --export-terminal requires --export-columns <positive integer>\n"
    );
}

/// QA round 65 (Supervisor-approved 2026-12-08): an archived session exports by its ID through a
/// read-only control DB lookup; the archive is not restored and the control DB is not changed.
#[test]
fn terminal_export_finds_an_archived_session_by_id_without_restoring_it() {
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let plain = one_message_session(&sessions, "archived history text");
    let db_path = root.path().join("state").join("control.sqlite");
    let db = JsString::from(db_path.to_str().unwrap());
    let plain_path = JsString::from(plain.to_str().unwrap());
    write_session_metadata(
        &db,
        &WritableSessionMetadata {
            session_path: plain_path.clone(),
            id: "11111111-1111-4111-8111-111111111111".into(),
            cwd: JsString::from(sessions.to_str().unwrap()),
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
            modified_at: "2026-01-01T00:00:01.000Z".into(),
            message_count: 1,
            first_message: "archived history text".into(),
        },
    )
    .unwrap();
    let archived = archive_persisted_session(&db, &plain_path).unwrap();
    let archived = Path::new(archived.to_utf8().unwrap().as_str()).to_owned();
    let archive_bytes = fs::read(&archived).unwrap();
    let db_bytes = fs::read(&db_path).unwrap();

    for session in ["11111111-1111-4111-8111-111111111111", "11111111"] {
        let output = run_export_with_session_dir(
            root.path(),
            &["--export-terminal", session, "--export-columns", "80"],
            Some(&sessions),
        );
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let plain_text = String::from_utf8(strip_sgr(&output.stdout)).unwrap();
        assert!(plain_text.contains("archived history text"), "{plain_text:?}");
    }

    assert!(!plain.exists(), "export restored the archive");
    assert_eq!(fs::read(&archived).unwrap(), archive_bytes);
    assert_eq!(fs::read(&db_path).unwrap(), db_bytes);
}
