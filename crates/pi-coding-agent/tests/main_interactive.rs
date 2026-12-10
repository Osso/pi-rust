//! Interactive startup through a real pty (`main.ts` interactive dispatch,
//! `--resume` picker, first-time setup).
//!
//! `util-linux`'s `script` allocates the pty, so the binary observes
//! `stdin`/`stdout` as TTYs and resolves `interactive` mode. Input is written
//! to the pty on a schedule; `script -e` forwards the child's exit status.

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::encode_node_utf8;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::shared_executable_script as executable_script;

use executable_script::write_executable_script;

const CTRL_C: &str = "\x03";
const ESCAPE: &str = "\x1b";

struct Fixture {
    _temp: tempfile::TempDir,
    work: PathBuf,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    home: PathBuf,
    package_dir: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let work = temp.path().join("work");
    let agent_dir = temp.path().join("agent");
    let state_dir = temp.path().join("state");
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    for directory in [&work, &agent_dir, &state_dir, &home, &package_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    std::fs::write(
        package_dir.join("package.json"),
        r#"{"name":"@earendil-works/pi-coding-agent","version":"0.84.1"}"#,
    )
    .expect("package.json");
    copy_directory(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme"),
        &package_dir.join("theme"),
    );
    Fixture {
        _temp: temp,
        work,
        agent_dir,
        state_dir,
        home,
        package_dir,
    }
}

fn copy_directory(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("theme directory");
    for entry in std::fs::read_dir(source).expect("theme entries") {
        let entry = entry.expect("theme entry");
        std::fs::copy(entry.path(), target.join(entry.file_name())).expect("theme file copy");
    }
}

fn base_environment(fixture: &Fixture) -> Vec<(String, String)> {
    vec![
        ("HOME".to_owned(), fixture.home.display().to_string()),
        (
            "XDG_CONFIG_HOME".to_owned(),
            fixture.home.join(".config").display().to_string(),
        ),
        ("PI_PACKAGE_DIR".to_owned(), fixture.package_dir.display().to_string()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
        ("PI_OFFLINE".to_owned(), "1".to_owned()),
    ]
}

fn agent_environment(fixture: &Fixture) -> Vec<(String, String)> {
    let mut environment = base_environment(fixture);
    environment.push((
        "PI_CODING_AGENT_DIR".to_owned(),
        fixture.agent_dir.display().to_string(),
    ));
    environment.push((
        "PI_CODING_AGENT_STATE_DIR".to_owned(),
        fixture.state_dir.display().to_string(),
    ));
    environment
}

struct PtyOutcome {
    code: i32,
    stdout: String,
}

/// One scheduled pty write: wait until the rendered output contains
/// `wait_for`, pause briefly, then write `send`.
struct PtyInput {
    wait_for: &'static str,
    send: &'static str,
    pause: Duration,
}

fn input(wait_for: &'static str, send: &'static str) -> PtyInput {
    PtyInput {
        wait_for,
        send,
        pause: Duration::from_millis(150),
    }
}

/// Runs the `pi` binary under `script` and writes `inputs` once their markers
/// appear, so parallel test load cannot race the TUI startup.
fn run_under_pty(
    fixture: &Fixture,
    args: &[&str],
    environment: &[(String, String)],
    inputs: &[PtyInput],
) -> PtyOutcome {
    let binary = env!("CARGO_BIN_EXE_pi");
    let mut command_line = binary.to_owned();
    for arg in args {
        command_line.push(' ');
        command_line.push_str(arg);
    }
    let (mut child, output, reader) = spawn_pty_command(fixture, &command_line, environment);

    let mut stdin = child.stdin.take().expect("pty stdin");
    for step in inputs {
        wait_for_marker(&output, step.wait_for);
        std::thread::sleep(step.pause);
        if let Err(error) = stdin.write_all(step.send.as_bytes()) {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                break;
            }
            panic!("pty input: {error}");
        }
        stdin.flush().ok();
    }
    // Pipe EOF makes `script` send Ctrl+D to the raw terminal. Only send the scheduled keys.
    let code = wait_with_timeout(&mut child, Duration::from_secs(25));
    drop(stdin);
    reader.join().expect("pty reader");
    let stdout = output.lock().expect("pty buffer").clone();
    PtyOutcome { code, stdout }
}

fn wait_for_marker(output: &std::sync::Arc<std::sync::Mutex<String>>, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if output.lock().expect("pty buffer").contains(marker) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "marker {marker:?} not rendered; output:\n{}",
        output.lock().expect("pty buffer")
    );
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> i32 {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("child status") {
            return status.code().unwrap_or(-1);
        }
        if Instant::now() >= deadline {
            child.kill().ok();
            child.wait().ok();
            panic!("interactive process did not exit within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn visible(output: &str) -> JsString {
    pi_tui::utils::strip_terminal_sequences(output)
}

fn double_ctrl_c(marker: &'static str) -> Vec<PtyInput> {
    vec![input(marker, CTRL_C), input(marker, CTRL_C)]
}

fn write_saved_custom_theme(fixture: &Fixture) {
    let themes = fixture.agent_dir.join("themes");
    std::fs::create_dir_all(&themes).expect("themes dir");
    write_custom_theme(&themes.join("saved-custom.json"), "saved-custom");
    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"theme":"saved-custom"}"#).expect("settings");
}

fn write_custom_theme(path: &Path, name: &str) {
    let mut theme: serde_json::Value =
        serde_json::from_str(include_str!("../theme/dark.json")).expect("dark theme JSON");
    theme["name"] = name.into();
    theme["colors"]["accent"] = "#123456".into();
    std::fs::write(path, theme.to_string()).expect("custom theme");
}

fn render_settings_theme_picker(fixture: &Fixture, args: &[&str]) -> String {
    let mut child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        args,
        &agent_environment(fixture),
        &fixture.work,
    );
    let timeout = Duration::from_secs(20);
    child.wait_for("to show full startup help and loaded resources.", timeout);
    child.write_input("/settings\r");
    child.wait_for("Auto-compact", timeout);
    let before_picker = child.output().len();
    child.write_input("Theme\r");
    child.wait_for("Esc to go back", timeout);
    encode_node_utf8(&visible(&child.output()[before_picker..]))
}

fn write_scoped_model_config(path: &Path, second_model_name: &str) {
    let config = serde_json::json!({
        "providers": {
            "scope-fixture": {
                "api": "openai-completions",
                "apiKey": "fixture-only",
                "baseUrl": "https://fixture.invalid/v1",
                "models": [
                    {"id": "scope-a", "name": "Scope A"},
                    {"id": "scope-b", "name": second_model_name},
                    {"id": "scope-c", "name": "Scope C"}
                ]
            }
        }
    });
    std::fs::write(path, config.to_string()).expect("models.json");
}

fn search_prompt_history(child: &mut crate::shared_pty::PtyChild, query: &str) -> (String, String) {
    let start = child.output().len();
    child.write_input(&format!("{query}\x12")); // Type the query, then press Ctrl+R.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let output = child.output();
        let text = encode_node_utf8(&visible(&output[start..]));
        let result = text.split(['\r', '\n']).find_map(|line| {
            // Stripping cursor movement can join the result row to the preceding border row.
            let result = line.trim_start_matches('─').strip_prefix("> ")?.trim_end();
            let (prompt, count) = result.rsplit_once(' ')?;
            let (position, total) = count.split_once('/')?;
            position.parse::<usize>().ok()?;
            total.parse::<usize>().ok()?;
            Some((prompt.trim_end().to_owned(), count.to_owned()))
        });
        if let Some(result) = result {
            child.write_input("\x03\x15"); // Cancel the search and clear the query.
            return result;
        }
        assert!(Instant::now() < deadline, "no search result for {query:?} in {text:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Send Escape after the picker renders, even if a regression sends it to the file.
fn wait_for_picker_on_either_stream(child: &crate::shared_pty::PtyChild, answer: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let stderr = child.output();
        let stdout = std::fs::read(answer).expect("read redirected stdout");
        let stdout = String::from_utf8_lossy(&stdout);
        if stderr.contains("resume-pick-test") || stdout.contains("resume-pick-test") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "picker missing; stdout: {stdout:?}; stderr: {stderr:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn write_resume_picker_fixture(fixture: &Fixture) -> PathBuf {
    let work = fixture.work.display().to_string();
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(
        &JsString::from(&work),
        Some(&JsString::from(&fixture.agent_dir.display().to_string())),
    )
    .expect("session dir");
    write_resume_picker_fixture_in(fixture, Path::new(&encode_node_utf8(&session_dir)))
}

fn write_resume_picker_fixture_in(fixture: &Fixture, session_dir: &Path) -> PathBuf {
    std::fs::create_dir_all(session_dir).expect("session dir");
    let work = &fixture.work;
    let entries = [
        serde_json::json!({"type":"session","version":3,"id":"resume-pick","timestamp":"2026-08-04T00:00:00.000Z","cwd":work}),
        serde_json::json!({"type":"message","id":"m-1","parentId":null,"timestamp":"2026-08-04T00:00:01.000Z","message":{"role":"user","content":"resume-pick-test","timestamp":1}}),
    ];
    let jsonl: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    let session_file = session_dir.join("resume-pick.jsonl");
    std::fs::write(&session_file, jsonl).expect("session file");
    session_file
}

fn spawn_resume_picker_with_visible_row(fixture: &Fixture) -> crate::shared_pty::PtyChild {
    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
    let child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--resume"],
        &agent_environment(fixture),
        &fixture.work,
    );
    child.wait_for("resume-pick-test", Duration::from_secs(20));
    child
}

fn cancel_resume_picker_with_batch(child: &mut crate::shared_pty::PtyChild, keys: &str) -> String {
    let timeout = Duration::from_secs(20);
    child.write_input(keys);
    child.wait_for("No session selected", timeout);
    let code = child.wait(timeout);
    let text = encode_node_utf8(&visible(&child.output()));
    assert_eq!(code, 0, "stdout:\n{text}");
    text
}

fn assert_resume_picker_archived(fixture: &Fixture, session_file: &Path) {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};

    let archived_file = session_file.with_extension("jsonl.zst");
    assert!(!session_file.exists(), "active transcript must move to the archive");
    assert!(archived_file.is_file(), "archived transcript must exist");
    let db_path = get_control_db_path(fixture.state_dir.to_str().unwrap());
    let rows = list_session_metadata(&db_path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_path, archived_file.to_str().unwrap());
    assert!(rows[0].archived_at.is_some());
}

fn assert_resume_picker_rejects_missing_transcript(legacy_archive: bool) {
    use pi_coding_agent::core::session_control_db::{archive_session, get_control_db_path, list_session_metadata};
    use pi_coding_agent::core::session_manager::SessionManager;

    let fixture = fixture();
    let session_dir = fixture._temp.path().join("sessions");
    let session_file = write_resume_picker_fixture_in(&fixture, &session_dir);
    let path = JsString::from(session_file.to_str().unwrap());
    let db = get_control_db_path(fixture.state_dir.to_str().unwrap());
    let mut manager = SessionManager::open(&path, None, None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&db), Default::default())
        .unwrap();
    if legacy_archive {
        // Legacy archives kept the plain path in the index and only set archived_at.
        archive_session(&db, &path).unwrap();
    }
    let rows = list_session_metadata(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "resume-pick");
    assert_eq!(rows[0].first_message, "resume-pick-test");
    assert_eq!(rows[0].archived_at.is_some(), legacy_archive);
    std::fs::remove_file(&session_file).unwrap();
    assert!(!session_file.with_extension("jsonl.zst").exists());

    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
    let mut child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--resume", "--session-dir", session_dir.to_str().unwrap()],
        &agent_environment(&fixture),
        &fixture.work,
    );
    let timeout = Duration::from_secs(20);
    if legacy_archive {
        child.wait_for("No sessions in current folder", timeout);
        child.write_input("\t");
        child.wait_for("Resume Session (All)", timeout);
        child.write_input("\t");
        child.wait_for("Resume Session (Archived)", timeout);
    }
    child.wait_for("resume-pick-test", timeout);
    child.write_input("\r");
    let message = format!("Session transcript is missing: {}", session_file.display());
    child.wait_for(&message, timeout);
    assert_eq!(list_session_metadata(&db).unwrap(), rows);

    let text = cancel_resume_picker_with_batch(&mut child, ESCAPE);
    // An erase-line sequence can begin a new render without a newline in the PTY stream.
    assert!(
        child
            .output()
            .split("\x1b[2K")
            .flat_map(str::lines)
            .any(|row| visible(row) == message.as_str()),
        "stdout:\n{text}"
    );
    assert_eq!(list_session_metadata(&db).unwrap(), rows);
    assert_eq!(std::fs::read_dir(session_file.parent().unwrap()).unwrap().count(), 0);
}

fn share_environment(fixture: &Fixture, gh_body: &str) -> Vec<(String, String)> {
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin directory");
    let gh = bin.join("gh");
    write_executable_script(&gh, gh_body);
    let mut environment = agent_environment(fixture);
    environment.push((
        "PATH".to_owned(),
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()),
    ));
    environment
}

fn spawn_pty_command(
    fixture: &Fixture,
    command_line: &str,
    environment: &[(String, String)],
) -> (
    Child,
    std::sync::Arc<std::sync::Mutex<String>>,
    std::thread::JoinHandle<()>,
) {
    let mut command = Command::new("script");
    command
        .arg("-qefc")
        .arg(command_line)
        .env_remove("PI_CODING_AGENT_DIR")
        .arg("/dev/null")
        .current_dir(&fixture.work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in environment {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("script must allocate a pty");
    let stdout = child.stdout.take().expect("pty stdout");
    let stderr = child.stderr.take().expect("script stderr");
    let output = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let buffer = std::sync::Arc::clone(&output);
    let reader = std::thread::spawn(move || {
        std::thread::scope(|scope| {
            // Include script's own errors in marker-failure diagnostics, not just
            // PTY stdout. Drain both concurrently to avoid pipe deadlocks.
            scope.spawn(|| capture_output(stderr, &buffer));
            capture_output(stdout, &buffer);
        });
    });
    (child, output, reader)
}

fn capture_output(mut stream: impl Read, output: &std::sync::Mutex<String>) {
    let mut bytes = [0_u8; 4096];
    loop {
        let read = stream.read(&mut bytes).expect("script output");
        if read == 0 {
            return;
        }
        output
            .lock()
            .expect("pty buffer")
            .push_str(&String::from_utf8_lossy(&bytes[..read]));
    }
}

fn wait_for_pidfile(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Ok(content) = std::fs::read_to_string(path)
            && let Ok(pid) = content.trim().parse::<u32>()
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("pid file {:?} was not written", path);
}

fn wait_for_marker_count(output: &std::sync::Arc<std::sync::Mutex<String>>, marker: &str, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let occurrences = output.lock().expect("pty buffer").matches(marker).count();
        if occurrences >= count {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "marker {marker:?} did not render {count} times; output:\n{}",
        output.lock().expect("pty buffer")
    );
}

fn process_group_of(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("process stat");
    let (_, fields) = stat.rsplit_once(')').expect("stat command terminator");
    fields
        .split_whitespace()
        .nth(2)
        .expect("stat pgrp field")
        .parse()
        .expect("numeric pgrp")
}

fn kill_group(group: u32) {
    let Some(pgid) = rustix::process::Pid::from_raw(group as i32) else {
        return;
    };
    rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL).ok();
}

#[path = "main_interactive/part_1.rs"]
mod part_1;

#[path = "main_interactive/part_2.rs"]
mod part_2;
