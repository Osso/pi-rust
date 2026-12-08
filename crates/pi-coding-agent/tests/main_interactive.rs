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

#[test]
fn package_list_prompts_for_project_trust_on_the_real_terminal() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(fixture.work.join(".pi/settings.json"), r#"{"packages":[]}"#).unwrap();
    let outcome = run_under_pty(
        &fixture,
        &["list"],
        &agent_environment(&fixture),
        &[input("Trust project folder?", "\r")],
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "{text:?}");
    assert!(text.contains("Trust project folder?"), "{text:?}");
    let trust =
        pi_coding_agent::core::trust_manager::ProjectTrustStore::new(&fixture.agent_dir.to_str().unwrap().into())
            .unwrap();
    assert_eq!(
        trust.get(&fixture.work.to_str().unwrap().into()).unwrap(),
        pi_coding_agent::core::trust_manager::ProjectTrustDecision::Trusted
    );
}

#[test]
fn main_runtime_prompts_for_project_trust_on_the_real_terminal() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(fixture.work.join(".pi/settings.json"), "{}").unwrap();
    let mut inputs = vec![input("Trust project folder?", "\r")];
    inputs.extend(double_ctrl_c("to show full startup help and loaded resources."));
    let outcome = run_under_pty(&fixture, &[], &agent_environment(&fixture), &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "{text:?}");
    assert!(text.contains("Trust project folder?"), "{text:?}");
    let trust =
        pi_coding_agent::core::trust_manager::ProjectTrustStore::new(&fixture.agent_dir.to_str().unwrap().into())
            .unwrap();
    assert_eq!(
        trust.get(&fixture.work.to_str().unwrap().into()).unwrap(),
        pi_coding_agent::core::trust_manager::ProjectTrustDecision::Trusted
    );
}

#[test]
fn interactive_startup_shows_unrestorable_model_reason() {
    use pi_ai::types::AssistantMessage;
    use pi_coding_agent::core::session_manager::SessionManager;

    let fixture = fixture();
    let cwd = JsString::from(fixture.work.to_str().unwrap());
    let directory = JsString::from(fixture.agent_dir.join("sessions").to_str().unwrap());
    let mut manager = SessionManager::create(&cwd, Some(&directory), None).unwrap();
    let message = AssistantMessage::empty("openai-completions", "gone", "missing-model", 1.0);
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(message)))
        .unwrap();
    let path = manager.get_session_file().unwrap().to_utf8().unwrap();
    drop(manager);
    let outcome = run_under_pty(
        &fixture,
        &["--session", &path],
        &agent_environment(&fixture),
        &double_ctrl_c("to show full startup help and loaded resources."),
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("Could not restore model gone/missing-model"),
        "stdout:\n{text:?}"
    );
    assert!(text.contains("Select a model."), "stdout:\n{text:?}");
}

#[test]
fn interactive_startup_reports_migrated_credentials() {
    let fixture = fixture();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"apiKeys":{"openai":"sk-old","anthropic":"sk-ant-old"}}"#,
    )
    .expect("legacy settings");
    let outcome = run_under_pty(
        &fixture,
        &[],
        &agent_environment(&fixture),
        &double_ctrl_c("to show full startup help and loaded resources."),
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("Migrated credentials to auth.json: openai, anthropic"),
        "stdout:\n{text:?}"
    );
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

#[test]
fn no_themes_restricts_settings_picker_to_builtins_and_explicit_paths() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    let package = fixture.work.join("local-package");
    std::fs::create_dir_all(package.join("themes")).unwrap();
    write_custom_theme(&package.join("themes/package-theme.json"), "package-theme");
    let settings = serde_json::json!({"theme": "dark", "packages": [package]});
    std::fs::write(fixture.agent_dir.join("settings.json"), settings.to_string()).unwrap();
    write_custom_theme(&fixture.work.join("direct.json"), "explicit-theme");

    let discovered = render_settings_theme_picker(&fixture, &[]);
    assert!(discovered.contains("saved-custom"), "{discovered:?}");
    assert!(discovered.contains("package-theme"), "{discovered:?}");

    let restricted = render_settings_theme_picker(
        &fixture,
        &[
            "--no-themes",
            "--extension",
            "./local-package",
            "--theme",
            "direct.json",
        ],
    );
    assert!(restricted.contains("→ dark"), "{restricted:?}");
    assert!(restricted.contains("light"), "{restricted:?}");
    assert!(restricted.contains("explicit-theme"), "{restricted:?}");
    assert!(!restricted.contains("saved-custom"), "{restricted:?}");
    assert!(!restricted.contains("package-theme"), "{restricted:?}");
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

#[test]
fn no_themes_reports_saved_custom_theme_missing_and_applies_dark() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    let mut env = agent_environment(&fixture);
    env.extend([("COLORTERM".into(), "truecolor".into()), ("NO_COLOR".into(), "".into())]);
    let outcome = run_under_pty(
        &fixture,
        &["--no-themes"],
        &env,
        &double_ctrl_c("to show full startup help and loaded resources."),
    );
    let text = encode_node_utf8(&visible(&outcome.stdout));
    assert_eq!(outcome.code, 0, "{text:?}");
    assert!(
        text.contains("Failed to load theme \"saved-custom\": Theme not found: saved-custom"),
        "{text:?}"
    );
    assert!(text.contains("Fell back to dark theme."), "{text:?}");
    assert!(outcome.stdout.contains("\x1b[38;2;138;190;183m"), "{text:?}");
    assert!(!outcome.stdout.contains("\x1b[38;2;18;52;86m"), "{text:?}");
}

/// The project-trust prompt runs on a worker thread before the TUI; `--no-themes` must apply there
/// too, so the excluded custom accent never renders.
#[test]
fn no_themes_applies_to_the_project_trust_prompt() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(fixture.work.join(".pi/settings.json"), "{}").unwrap();
    let mut env = agent_environment(&fixture);
    env.extend([("COLORTERM".into(), "truecolor".into()), ("NO_COLOR".into(), "".into())]);
    let mut inputs = vec![input("Trust project folder?", "\r")];
    inputs.extend(double_ctrl_c("to show full startup help and loaded resources."));
    let outcome = run_under_pty(&fixture, &["--no-themes"], &env, &inputs);
    let text = encode_node_utf8(&visible(&outcome.stdout));
    assert_eq!(outcome.code, 0, "{text:?}");
    assert!(text.contains("Trust project folder?"), "{text:?}");
    assert!(!outcome.stdout.contains("\x1b[38;2;18;52;86m"), "{text:?}");
}

/// A saved custom theme starts a file watcher; startup must not fail because no local task set
/// exists yet (QA round 17).
#[test]
fn interactive_startup_with_a_saved_custom_theme_reaches_the_tui() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    let outcome = run_under_pty(
        &fixture,
        &[],
        &agent_environment(&fixture),
        &double_ctrl_c("to show full startup help and loaded resources."),
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(!text.contains("spawn_local"), "stdout:\n{text:?}");
}

/// `pi config` initializes the saved theme before its selector opens.
#[test]
fn config_selector_with_a_saved_custom_theme_opens_and_closes() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    let outcome = run_under_pty(
        &fixture,
        &["config"],
        &agent_environment(&fixture),
        &[input("Resource Configuration", ESCAPE)],
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(!text.contains("spawn_local"), "stdout:\n{text:?}");
}

#[test]
fn interactive_mode_starts_the_tui_and_exits_on_double_ctrl_c() {
    let fixture = fixture();
    let outcome = run_under_pty(
        &fixture,
        &[],
        &agent_environment(&fixture),
        &double_ctrl_c("to show full startup help and loaded resources."),
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );
    assert!(text.contains("Pi can explain its own features"), "stdout:\n{text:?}");
    assert!(!text.contains("Interactive mode is not ported"));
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

#[test]
fn scoped_models_selector_cycles_to_refreshed_model_metadata() {
    let fixture = fixture();
    let models_path = fixture.agent_dir.join("models.json");
    write_scoped_model_config(&models_path, "Scope B old");
    let mut child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--no-extensions", "--provider", "scope-fixture", "--model", "scope-a"],
        &agent_environment(&fixture),
        &fixture.work,
    );
    let timeout = Duration::from_secs(20);
    child.wait_for("to show full startup help and loaded resources.", timeout);
    child.write_input("/scoped-models\r");
    child.wait_for("Model Name: Scope A", timeout);
    child.write_input("\x1b[B");
    child.wait_for("Model Name: Scope B old", timeout);

    write_scoped_model_config(&models_path, "Scope B new");
    child.write_input("\r");
    child.wait_for("1/3", timeout);
    child.write_input("\x1b[B");
    child.wait_for("Model Name: Scope C", timeout);
    child.write_input("\r");
    child.wait_for("2/3", timeout);

    child.write_input("\x03\x10"); // Close the selector and cycle forward (Ctrl+P).
    child.wait_for("Switched to ", timeout);
    child.write_input("\x03\x03");
    let code = child.wait(timeout);
    let text = visible(&child.output());
    assert_eq!(code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Switched to Scope B new"), "stdout:\n{text:?}");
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

#[test]
fn default_interactive_editor_searches_and_persists_global_prompt_history() {
    use pi_coding_agent::core::session_control_db::{
        get_control_db_path, read_prompt_history, record_prompt_history_entry,
    };

    let fixture = fixture();
    let ordinary = "history-marker ordinary prompt";
    let former_alias = "/history-marker former alias";
    let new_prompt = "history-marker second prompt";
    let db_path = get_control_db_path(fixture.state_dir.to_str().unwrap());
    record_prompt_history_entry(&db_path, ordinary).unwrap();
    record_prompt_history_entry(&db_path, former_alias).unwrap();

    let prompts = fixture.agent_dir.join("prompts");
    std::fs::create_dir(&prompts).unwrap();
    std::fs::write(
        prompts.join("history-marker.md"),
        "<skill name=\"history-marker\" location=\"/fixture/SKILL.md\">\nFixture skill.\n</skill>",
    )
    .unwrap();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"theme":"dark","quietStartup":true}"#,
    )
    .unwrap();

    let mut child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--no-supervisor", "--no-session", "--no-extensions"],
        &agent_environment(&fixture),
        &fixture.work,
    );
    let timeout = Duration::from_secs(20);
    child.wait_for("?/0 (auto)", timeout);
    let startup = search_prompt_history(&mut child, "history-marker");
    child.write_input("/reload\r");
    child.wait_for("Reloaded keybindings", timeout);
    let reloaded = search_prompt_history(&mut child, "history-marker");

    child.write_input(&format!("{new_prompt}\r"));
    child.wait_for("No API key found for the selected model.", timeout);
    child.write_input("\x04");
    assert_eq!(child.wait(timeout), 0);
    let expected = (ordinary.to_owned(), "1/1".to_owned());
    assert_eq!(
        [startup, reloaded],
        [expected.clone(), expected],
        "fresh editor and after /reload"
    );
    assert_eq!(
        read_prompt_history(&db_path, 100).unwrap(),
        [new_prompt, "/reload", former_alias, ordinary]
    );
    assert!(
        !fixture.agent_dir.join("sessions").exists(),
        "--no-session must not write a transcript"
    );
}

#[test]
fn resume_flag_opens_the_session_picker_and_cancels_with_escape() {
    let fixture = fixture();
    let outcome = run_under_pty(
        &fixture,
        &["--resume"],
        &agent_environment(&fixture),
        // Startup theme detection reads terminal replies for up to 100 ms and
        // would swallow an immediate ESC; the cancel handler ignores repeats.
        &[
            PtyInput {
                wait_for: "Resume Session",
                send: ESCAPE,
                pause: Duration::from_millis(500),
            },
            input("Resume Session", ESCAPE),
        ],
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Resume Session"), "stdout:\n{text:?}");
    assert!(text.contains("No sessions in current folder"), "stdout:\n{text:?}");
    assert!(text.contains("No session selected"), "stdout:\n{text:?}");
}

#[test]
fn resume_picker_uses_stderr_when_stdout_is_redirected() {
    let fixture = fixture();
    write_resume_picker_fixture(&fixture);
    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();

    let answer = fixture.work.join("answer.txt");
    let stdout = std::fs::File::create(&answer).expect("redirected stdout file");
    let mut child = crate::shared_pty::spawn_with_stdout(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--resume"],
        &agent_environment(&fixture),
        &fixture.work,
        Some(stdout),
    );
    wait_for_picker_on_either_stream(&child, &answer);
    child.write_input(ESCAPE);
    let timeout = Duration::from_secs(20);
    child.wait_for("No session selected", timeout);
    let code = child.wait(timeout);

    let stdout = std::fs::read(&answer).expect("read redirected stdout");
    let stderr = child.output();
    assert_eq!(code, 0, "stderr: {stderr:?}");
    assert!(stdout.is_empty(), "stdout: {:?}", String::from_utf8_lossy(&stdout));
    let text = visible(&stderr);
    assert!(text.contains("Resume Session"), "stderr: {text:?}");
    assert!(text.contains("resume-pick-test"), "stderr: {text:?}");
    assert!(stderr.contains("\x1b[?2004l"), "missing terminal cleanup: {stderr:?}");
}

#[test]
fn resume_refuses_a_picker_drawn_on_a_redirected_stream() {
    let fixture = fixture();
    write_resume_picker_fixture(&fixture);
    let stdout_path = fixture.work.join("resume.stdout");
    let stderr_path = fixture.work.join("resume.stderr");
    // JSON mode owns stdout, so the picker would draw on stderr, which is a file here.
    let mut child = crate::shared_pty::spawn_with_redirects(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--mode", "json", "--resume", "hello"],
        &agent_environment(&fixture),
        &fixture.work,
        Some(std::fs::File::create(&stdout_path).expect("stdout file")),
        Some(std::fs::File::create(&stderr_path).expect("stderr file")),
    );
    let code = child.wait(Duration::from_secs(20));

    let stderr = std::fs::read_to_string(&stderr_path).expect("read stderr");
    assert_eq!(code, 1, "stderr: {stderr:?}");
    assert!(
        stderr.contains("--resume needs an interactive terminal; pass --session <id> instead"),
        "stderr: {stderr:?}"
    );
    assert!(!stderr.contains("resume-pick-test"), "stderr: {stderr:?}");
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

#[test]
fn closing_resume_does_not_abandon_a_confirmed_deletion() {
    use pi_coding_agent::core::session_control_db::{
        get_control_db_path, read_session_metadata, write_session_metadata,
    };
    use pi_coding_agent::core::session_manager::get_default_session_dir;
    use serde_json::json;

    let fixture = fixture();
    let cwd = JsString::from(fixture.work.to_str().unwrap());
    let agent_dir = JsString::from(fixture.agent_dir.to_str().unwrap());
    let session_dir = get_default_session_dir(&cwd, Some(&agent_dir)).unwrap();
    let file = Path::new(&encode_node_utf8(&session_dir)).join("held-deletion.jsonl");
    let header =
        json!({"type":"session","version":3,"id":"held-deletion","timestamp":"2026-10-23T00:00:00.000Z","cwd":cwd});
    let message = json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-23T00:00:01.000Z","message":{"role":"user","content":"Held deletion fixture","timestamp":1}});
    std::fs::write(&file, format!("{header}\n{message}\n")).unwrap();
    let db = get_control_db_path(fixture.state_dir.to_str().unwrap());
    let path = JsString::from(file.to_str().unwrap());
    write_session_metadata(
        &db,
        &serde_json::from_value(json!({
            "sessionPath": path, "id": "held-deletion", "cwd": cwd,
            "createdAt": "2026-10-23T00:00:00.000Z", "modifiedAt": "2026-10-23T00:00:01.000Z",
            "messageCount": 1, "firstMessage": "Held deletion fixture"
        }))
        .unwrap(),
    )
    .unwrap();

    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let started = fixture._temp.path().join("trash-started");
    let release = fixture._temp.path().join("trash-release");
    write_executable_script(
        &bin.join("trash"),
        r"#!/usr/bin/python3
import os, sys, time
from pathlib import Path
Path(os.environ['TRASH_STARTED']).write_text(str(os.getpid()))
release = Path(os.environ['TRASH_RELEASE'])
deadline = time.monotonic() + 30
while not release.exists():
    if time.monotonic() >= deadline:
        sys.exit(1)
    time.sleep(0.01)
for path in sys.argv[2:]:
    os.unlink(path)
",
    );
    let mut environment = agent_environment(&fixture);
    environment.extend([
        (
            "PATH".into(),
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        ),
        ("TRASH_STARTED".into(), started.display().to_string()),
        ("TRASH_RELEASE".into(), release.display().to_string()),
    ]);
    let mut child = crate::shared_pty::spawn(Path::new(env!("CARGO_BIN_EXE_pi")), &[], &environment, &fixture.work);
    let timeout = Duration::from_secs(20);
    child.wait_for("to show full startup help and loaded resources.", timeout);
    std::thread::sleep(Duration::from_millis(150));
    child.write_input("/resume\r");
    child.wait_for("Held deletion fixture", timeout);
    child.write_input("\x04");
    child.wait_for("Delete session?", timeout);
    child.write_input("\r");
    wait_for_pidfile(&started);

    child.write_input(ESCAPE);
    std::thread::sleep(Duration::from_millis(150));
    child.write_input("/session\r");
    child.wait_for("Session Info", timeout);
    assert!(file.exists(), "trash must still be pending when the selector closes");
    assert!(read_session_metadata(&db, &path).unwrap().is_some());

    std::fs::write(&release, "release").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while file.exists() || read_session_metadata(&db, &path).unwrap().is_some() {
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!file.exists(), "trash must finish removing the transcript");
    assert!(
        read_session_metadata(&db, &path).unwrap().is_none(),
        "metadata must be removed even after /resume closes"
    );
    child.write_input("/quit\r");
    assert_eq!(child.wait(timeout), 0, "{}", child.output());
}

#[test]
fn first_time_setup_persists_theme_and_analytics() {
    let fixture = fixture();
    let mut environment = base_environment(&fixture);
    environment.push(("PI_EXPERIMENTAL".to_owned(), "1".to_owned()));
    environment.push((
        "PI_CODING_AGENT_STATE_DIR".to_owned(),
        fixture.state_dir.display().to_string(),
    ));
    let inputs = vec![
        input("Pick a theme.", "j"),
        input("Pick a theme.", "\r"),
        input("Opt-in to anonymous usage data sharing?", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &[], &environment, &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Welcome to pi"), "stdout:\n{text:?}");
    assert!(text.contains("Pick a theme."), "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );

    let settings_path = fixture.home.join(".config/pi/agent/settings.json");
    let settings = std::fs::read_to_string(&settings_path).expect("settings.json written");
    assert!(settings.contains(r#""theme": "light""#), "{settings}");
    assert!(settings.contains(r#""enableAnalytics": true"#), "{settings}");
}

#[test]
fn import_failure_exits_through_the_fatal_runtime_handler() {
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("bad-session")).expect("unreadable session path");
    let inputs = vec![
        input(
            "to show full startup help and loaded resources.",
            "/import bad-session\r",
        ),
        input("Replace current session with bad-session?", "\r"),
    ];
    let outcome = run_under_pty(&fixture, &[], &agent_environment(&fixture), &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 1, "stdout:\n{}", encode_node_utf8(&text));
}

#[test]
fn quit_prints_the_resume_command() {
    let fixture = fixture();
    let work = fixture.work.display().to_string();
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(
        &JsString::from(&work),
        Some(&JsString::from(&fixture.agent_dir.display().to_string())),
    )
    .expect("session dir");
    std::fs::create_dir_all(encode_node_utf8(&session_dir)).expect("session dir");
    let session_file = Path::new(&encode_node_utf8(&session_dir)).join("quit-hint.jsonl");
    let entries = [
        serde_json::json!({"type":"session","version":3,"id":"quit-hint","timestamp":"2026-08-04T00:00:00.000Z","cwd":work}),
        serde_json::json!({"type":"message","id":"m-1","parentId":null,"timestamp":"2026-08-04T00:00:01.000Z","message":{"role":"user","content":"quit-hint-test","timestamp":1}}),
    ];
    let jsonl: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    std::fs::write(&session_file, jsonl).expect("session file");

    let inputs = vec![
        input("quit-hint-test", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(
        &fixture,
        &["--session", &session_file.display().to_string()],
        &agent_environment(&fixture),
        &inputs,
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("To resume this session: pi --session quit-hint"),
        "stdout:\n{text:?}"
    );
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

#[test]
fn resume_picker_cancel_discards_later_archive_in_same_pty_write() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let transcript = std::fs::read(&session_file).unwrap();
    let mut child = spawn_resume_picker_with_visible_row(&fixture);
    let db_path = fixture.state_dir.join("control.sqlite");
    let control_db = std::fs::read(&db_path).expect("control DB after the picker has loaded the row");

    let text = cancel_resume_picker_with_batch(&mut child, "\x03\x01"); // Ctrl+C, then Ctrl+A.

    assert!(
        std::fs::read(&db_path).unwrap() == control_db,
        "cancelling must leave the control DB unchanged; stdout:\n{text}"
    );
    assert_eq!(std::fs::read(&session_file).expect("active transcript"), transcript);
    assert!(!session_file.with_extension("jsonl.zst").exists());
    assert!(!text.contains("Session archived"), "stdout:\n{text}");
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

#[test]
fn resume_picker_keeps_archive_before_cancel_in_same_pty_write() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let mut child = spawn_resume_picker_with_visible_row(&fixture);

    cancel_resume_picker_with_batch(&mut child, "\x01\x03"); // Ctrl+A, then Ctrl+C.

    assert_resume_picker_archived(&fixture, &session_file);
}

#[test]
fn resume_picker_reports_ordinary_archive_before_later_cancel() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let mut child = spawn_resume_picker_with_visible_row(&fixture);

    child.write_input("\x01"); // Ctrl+A.
    child.wait_for("Session archived", Duration::from_secs(20));
    cancel_resume_picker_with_batch(&mut child, CTRL_C);

    assert_resume_picker_archived(&fixture, &session_file);
}

#[test]
fn resume_picker_rejects_missing_active_transcript() {
    assert_resume_picker_rejects_missing_transcript(false);
}

#[test]
fn resume_picker_rejects_missing_legacy_archive() {
    assert_resume_picker_rejects_missing_transcript(true);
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

#[test]
fn resume_flag_selects_a_session_and_starts_interactive_mode() {
    let fixture = fixture();
    write_resume_picker_fixture(&fixture);
    let inputs = vec![
        input("resume-pick-test", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &["--resume"], &agent_environment(&fixture), &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Resume Session"), "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );
    assert!(!text.contains("No session selected"), "stdout:\n{text:?}");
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

#[test]
fn share_command_reports_a_missing_gh_login() {
    let fixture = fixture();
    let environment = share_environment(&fixture, "#!/bin/sh\nexit 1\n");
    let inputs = vec![
        input("to show full startup help and loaded resources.", "/share\r"),
        input("GitHub CLI is not logged in.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &[], &environment, &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("GitHub CLI is not logged in. Run 'gh auth login' first."),
        "stdout:\n{text:?}"
    );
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

#[test]
fn ctrl_z_stops_the_foreground_job() {
    let fixture = fixture();
    let binary = env!("CARGO_BIN_EXE_pi");
    // A job-control shell gives pi its own foreground process group, like a login terminal.
    let command_line = format!("bash --norc --noprofile -ic '{binary}; echo PI-JOB-STATUS=$?; kill -KILL %1'");
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let mut stdin = child.stdin.take().expect("pty stdin");
    stdin.write_all(b"\x1a").expect("send Ctrl+Z");
    stdin.flush().expect("flush Ctrl+Z");
    // 148 = 128 + SIGTSTP: the shell regained control because the job stopped.
    wait_for_marker(&output, "PI-JOB-STATUS=148");

    // The shell kills the stopped job (`kill -KILL %1`) and exits.
    drop(stdin);
    wait_with_timeout(&mut child, Duration::from_secs(20));
    reader.join().expect("pty reader");
}

#[test]
fn sigterm_shuts_down_interactive_mode_gracefully() {
    let fixture = fixture();
    let pidfile = fixture._temp.path().join("pi.pid");
    let binary = env!("CARGO_BIN_EXE_pi");
    let command_line = format!("echo $$ > {}; exec {binary}", pidfile.display());
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let pid = wait_for_pidfile(&pidfile);
    let Some(target) = rustix::process::Pid::from_raw(pid as i32) else {
        panic!("invalid pid {pid}");
    };
    rustix::process::kill_process(target, rustix::process::Signal::TERM).expect("SIGTERM");

    let code = wait_with_timeout(&mut child, Duration::from_secs(20));
    reader.join().expect("pty reader");
    let text = visible(&output.lock().expect("pty buffer"));
    assert_eq!(code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );
}

#[test]
fn sighup_restarts_interactive_mode_in_place() {
    let fixture = fixture();
    let pidfile = fixture._temp.path().join("pi.pid");
    let binary = env!("CARGO_BIN_EXE_pi");
    let command_line = format!(
        "{binary} < /dev/tty & echo $! > {}; wait $!; sleep 30",
        pidfile.display()
    );
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let pid = wait_for_pidfile(&pidfile);
    let group = process_group_of(pid);
    let Some(target) = rustix::process::Pid::from_raw(pid as i32) else {
        panic!("invalid pid {pid}");
    };
    rustix::process::kill_process(target, rustix::process::Signal::HUP).expect("SIGHUP");

    wait_for_marker_count(&output, "to show full startup help and loaded resources.", 2);
    let text = visible(&output.lock().expect("pty buffer"));
    assert!(text.contains("Pi can explain its own features"), "stdout:\n{text:?}");

    kill_group(group);
    child.kill().ok();
    child.wait().ok();
    reader.join().expect("pty reader");
}
