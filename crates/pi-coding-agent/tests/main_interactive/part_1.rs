use super::*;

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

/// QA r146 EEF-3: a theme that `pi config` disabled is not offered by `/settings`; enabled agent themes still are.
#[test]
fn disabled_agent_theme_is_not_offered_in_settings_picker() {
    let fixture = fixture();
    let themes = fixture.agent_dir.join("themes");
    std::fs::create_dir_all(&themes).unwrap();
    write_custom_theme(&themes.join("saved-custom.json"), "saved-custom");
    write_custom_theme(&themes.join("still-enabled.json"), "still-enabled");
    let settings = r#"{"theme":"dark","themes":["-themes/saved-custom.json"]}"#;
    std::fs::write(fixture.agent_dir.join("settings.json"), settings).unwrap();

    let picker = render_settings_theme_picker(&fixture, &[]);
    assert!(picker.contains("still-enabled"), "{picker:?}");
    assert!(!picker.contains("saved-custom"), "{picker:?}");
}

/// QA r146 EEF-3: a saved theme that `pi config` disabled is not applied by name at startup.
#[test]
fn disabled_saved_agent_theme_reports_missing_and_applies_dark() {
    let fixture = fixture();
    write_saved_custom_theme(&fixture);
    let settings = r#"{"theme":"saved-custom","themes":["-themes/saved-custom.json"]}"#;
    std::fs::write(fixture.agent_dir.join("settings.json"), settings).unwrap();
    let mut env = agent_environment(&fixture);
    env.extend([("COLORTERM".into(), "truecolor".into()), ("NO_COLOR".into(), "".into())]);
    let outcome = run_under_pty(
        &fixture,
        &[],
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
