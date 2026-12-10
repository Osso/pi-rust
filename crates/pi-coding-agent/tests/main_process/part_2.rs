use super::*;

#[test]
fn configured_supervisor_session_loads_supervisor_rules_in_main_process() {
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    write_scope_marker_rules(&fixture);
    let cwd = JsString::from(fixture.work.to_str().expect("fixture cwd"));
    let session_id = SessionManager::in_memory(Some(&cwd), None)
        .expect("session ID source")
        .get_session_id()
        .to_utf8()
        .expect("session ID must be UTF-8");
    write_supervisor_session_setting(&fixture, &session_id);

    let output = run_rust(
        &fixture,
        &[
            "--print",
            "--session-id",
            &session_id,
            "--model",
            "demo/demo-model",
            "--api-key",
            "test",
            "hello",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("main process must send a provider request");
    let request: Value = serde_json::from_slice(&request).expect("provider request JSON");
    let request = request.to_string();
    for marker in ["SHARED_SCOPE_MARKER", "MAIN_SCOPE_MARKER", "SUPERVISOR_SCOPE_MARKER"] {
        assert!(
            request.contains(marker),
            "missing {marker} in provider request: {request}"
        );
    }
    assert!(
        !request.contains("SUB_AGENT_SCOPE_MARKER"),
        "sub-agent rules leaked into main session"
    );
}

/// The inventory is sorted by path; factory order is covered by `tests/main.rs`.
#[test]
fn extensions_command_lists_the_ported_first_party_extensions() {
    assert_extension_inventory(None);
}

#[test]
fn extensions_command_omits_each_unavailable_optional_factory() {
    for missing in ["browser-cli", "pyrun"] {
        assert_extension_inventory(Some(missing));
    }
}

/// QA r88: first-party extensions replace built-ins under the same names (sandboxed `bash`,
/// `read`, `ask_questions`, ...); `--no-builtin-tools` must leave those replacements off too,
/// while extension-only tools stay active and a default session is unchanged.
#[test]
fn no_builtin_tools_also_disables_extension_replacements_of_built_ins() {
    let fixture = fixture();
    let default = run_rust(&fixture, &["tools"]);
    assert_eq!(default.code, 0, "stderr: {}", default.stderr);
    let default_active = active_tool_names(&default.stdout);
    for name in ["bash", "read", "ask_questions", "spawn_agent"] {
        assert!(
            default_active.contains(&name),
            "{name} inactive by default:\n{}",
            default.stdout
        );
    }

    let output = run_rust(&fixture, &["--no-builtin-tools", "tools"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let active = active_tool_names(&output.stdout);
    for name in ["bash", "read", "edit", "write", "grep", "find", "ls", "ask_questions"] {
        assert!(!active.contains(&name), "{name} stayed active:\n{}", output.stdout);
    }
    assert!(
        active.contains(&"spawn_agent"),
        "extension-only tools stay active:\n{}",
        output.stdout
    );
    assert!(active.contains(&"end_turn"), "{}", output.stdout);
}

#[test]
fn cli_tool_selection_validates_names_before_model_requests() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    let base = [
        "--offline",
        "--no-session",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
    ];
    for mode in ["text", "json", "rpc"] {
        let mut args = base.to_vec();
        args.extend(["--mode", mode, "--exclude-tools", "bsah,reda", "--tools", "lost"]);
        if mode != "rpc" {
            args.extend(["-p", "hello"]);
        }
        let output = run_rust(&fixture, &args);
        assert!(requests.try_recv().is_err(), "unexpected model request in {mode}");
        assert_eq!(output.code, 1, "{mode}: {}", output.stderr);
        for expected in [
            "Error: --exclude-tools: unknown tool \"bsah\"",
            "Error: --exclude-tools: unknown tool \"reda\"",
            "Error: --tools: unknown tool \"lost\"",
        ] {
            assert!(
                output.stderr.lines().any(|line| line == expected),
                "{mode}: {}",
                output.stderr
            );
        }
        assert!(output.stdout.is_empty(), "{mode}: {}", output.stdout);
    }

    // Test both built-in and bundled extension names, including excluded tools.
    let output = run_rust(
        &fixture,
        &[
            "--tools",
            "read,spawn_agent",
            "--exclude-tools",
            "bash,spawn_agent",
            "tools",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let active = active_tool_names(&output.stdout);
    assert!(active.contains(&"read"), "{}", output.stdout);
    assert!(!active.contains(&"bash"), "{}", output.stdout);
    assert!(!active.contains(&"spawn_agent"), "{}", output.stdout);

    let mut args = base.to_vec();
    args.extend(["--tools", "read", "--exclude-tools", "bash,spawn_agent", "-p", "hello"]);
    let output = run_rust(&fixture, &args);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "hello\n");
    let request = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("valid selection reaches provider");
    let request: Value = serde_json::from_slice(&request).expect("provider request JSON");
    let tools = request["tools"].as_array().expect("provider tools");
    assert!(tools.iter().any(|tool| tool["function"]["name"] == "read"));
    assert!(!tools.iter().any(|tool| tool["function"]["name"] == "bash"));
}

#[test]
fn reminders_tool_is_absent_from_a_default_session() {
    let fixture = fixture();
    let output = run_rust(&fixture, &["tools"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        !output.stdout.lines().any(|line| {
            let mut columns = line.split_whitespace();
            columns.next() == Some("yes") && columns.next() == Some("reminders")
        }),
        "retired reminders tool is active:\n{}",
        output.stdout
    );
}

#[test]
fn cli_model_thinking_suffix_is_saved_to_the_session() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "reasoning": true, "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");

    let output = run_rust(
        &fixture,
        &[
            "--print",
            "--model",
            "demo/demo-model:high",
            "--api-key",
            "test",
            "hello",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let metadata = list_session_metadata(control_db).expect("session metadata");
    let levels: Vec<_> = metadata.iter().map(|session| session.thinking_level.clone()).collect();
    assert_eq!(levels, [Some("high".to_owned())]);
}

#[test]
fn cli_fork_preserves_the_session_sandbox_override() {
    for (command, expected) in [
        ("/sandbox read-only session", "Read Only"),
        ("/sandbox inherit session", "Inherit global/project"),
    ] {
        assert_cli_fork_sandbox_selection(command, expected);
    }
}

#[test]
fn cli_fork_keeps_the_unfinished_goal_of_the_source_session() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata, write_session_goal};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
    let print_args = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let source = run_rust(&fixture, &[&print_args[..], &["source turn"]].concat());
    assert_eq!(source.code, 0, "{}", source.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let sessions = list_session_metadata(control_db.clone()).expect("session metadata");
    let [source_session] = sessions.as_slice() else {
        panic!("expected one source session: {sessions:?}");
    };
    let goal = serde_json::json!({"objective": "Ship the fork fix", "branch": "master",
        "createdAt": "2026-12-09T00:00:00Z", "pausedAt": "2026-12-09T00:01:00Z",
        "pauseReason": "Paused by user."});
    write_session_goal(
        control_db.clone(),
        source_session.session_path.clone(),
        Some(&JsString::from(goal.to_string())),
    )
    .expect("source goal");

    let source_id = source_session.id.to_utf8_lossy();
    let fork = run_rust(
        &fixture,
        &[&print_args[..], &["--fork", &source_id, "fork turn"]].concat(),
    );
    assert_eq!(fork.code, 0, "{}", fork.stderr);
    let sessions = list_session_metadata(control_db).expect("session metadata");
    let forked = sessions
        .iter()
        .find(|session| session.id != source_session.id)
        .unwrap_or_else(|| panic!("expected the forked session: {sessions:?}"));
    let forked_goal: serde_json::Value =
        serde_json::from_str(&forked.goal_json.as_ref().expect("forked goal").to_utf8_lossy()).expect("goal json");
    assert_eq!(forked_goal["objective"], "Ship the fork fix");
    assert_eq!(forked_goal["pauseReason"], "Paused by user.");
}

#[test]
fn subagent_of_a_local_session_id_links_the_child_to_its_transcript() {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, list_session_metadata};
    use pi_js_compat::js_json::JsString;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    let models = serde_json::json!({"providers": {"demo": {
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "api": "openai-completions",
        "models": [{"id": "demo-model", "name": "Demo", "input": ["text"],
            "contextWindow": 64000, "maxTokens": 4096}],
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
    let print_args = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let parent = run_rust(&fixture, &[&print_args[..], &["parent turn"]].concat());
    assert_eq!(parent.code, 0, "{}", parent.stderr);
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let sessions = list_session_metadata(control_db.clone()).expect("session metadata");
    let [parent_session] = sessions.as_slice() else {
        panic!("expected one parent session: {sessions:?}");
    };

    let parent_id = parent_session.id.to_utf8_lossy();
    let child = run_rust(
        &fixture,
        &[&print_args[..], &["--subagent-of", &parent_id, "child turn"]].concat(),
    );
    assert_eq!(child.code, 0, "{}", child.stderr);
    let sessions = list_session_metadata(control_db).expect("session metadata");
    let child_session = sessions
        .iter()
        .find(|session| session.id != parent_session.id)
        .unwrap_or_else(|| panic!("expected the child session: {sessions:?}"));
    assert_eq!(
        child_session.parent_session_path.as_ref(),
        Some(&parent_session.session_path)
    );
}

#[tokio::test]
async fn package_progress_precedes_the_package_manager_output() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let fixture = fixture();
    let npm = fixture.work.join("npm");
    crate::shared_executable_script::write_executable_script(
        &npm,
        "#!/bin/sh\nprintf 'npm child running\\n'\nread -r input || :\n",
    );
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({"npmCommand": [npm]}).to_string(),
    )
    .unwrap();

    for (command, progress, completed) in [
        ("install", "Installing", "Installed"),
        ("update", "Updating", "Updated"),
        ("remove", "Removing", "Removed"),
    ] {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .args([command, "npm:progress-demo", "--approve"])
            .envs(environment(&fixture, &fixture.package_dir))
            .env("PI_OFFLINE", "0")
            .env_remove("NO_COLOR")
            .env("FORCE_COLOR", "1")
            .current_dir(&fixture.work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let prefix = tokio::time::timeout(Duration::from_secs(20), async {
            let mut text = String::new();
            while stdout.read_line(&mut text).await.unwrap() != 0 {
                if text.ends_with("npm child running\n") {
                    break;
                }
            }
            text
        })
        .await;
        // The fake npm cannot finish until the test releases its input pipe.
        drop(stdin);
        let (remainder, output) = tokio::time::timeout(Duration::from_secs(20), async {
            let mut remainder = String::new();
            stdout.read_to_string(&mut remainder).await.unwrap();
            (remainder, child.wait_with_output().await.unwrap())
        })
        .await
        .expect("package command must exit after npm finishes");
        assert!(output.status.success(), "{command}: {output:?}");
        assert_eq!(
            prefix.expect("npm must start while stdin is open"),
            format!("\x1b[2m{progress} npm:progress-demo...\x1b[22m\n\x1b[2m\x1b[22mnpm child running\n"),
            "{command}: progress before npm completes"
        );
        assert_eq!(remainder, format!("\x1b[32m{completed} npm:progress-demo\x1b[39m\n"));
    }
}

#[test]
fn initial_git_install_keeps_the_checkout_after_bad_ref() {
    let fixture = fixture();
    let remote = fixture.work.join("remote");
    std::fs::create_dir(&remote).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git").current_dir(&remote).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--initial-branch=main"]);
    std::fs::write(remote.join("ext.ts"), "initial extension\n").unwrap();
    git(&["add", "ext.ts"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-m",
        "initial",
    ]);

    let source = "https://github.com/acme/pi-demo";
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["install", &format!("{source}@v10"), "--approve"])
        .current_dir(&fixture.work)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", format!("url.file://{}.insteadOf", remote.display()))
        .env("GIT_CONFIG_VALUE_0", source)
        .env("GIT_ALLOW_PROTOCOL", "file");
    let output = run(&mut command, &environment(&fixture, &fixture.package_dir));
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stderr.ends_with("Error: git checkout v10 failed with code 1\n"),
        "{}",
        output.stderr
    );

    let checkout = fixture.agent_dir.join("git/github.com/acme/pi-demo");
    assert_eq!(
        std::fs::read_to_string(checkout.join("ext.ts")).unwrap(),
        "initial extension\n"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
    let list = run_rust(&fixture, &["list", "--approve"]);
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.stdout, "No packages installed.\n");
}

#[test]
fn install_accepts_an_empty_trailing_argument() {
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("my-extension")).unwrap();

    let output = run_rust(&fixture, &["install", "./my-extension", "", "--approve"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stderr.is_empty(), "{}", output.stderr);
    assert_eq!(
        output.stdout,
        "Installing ./my-extension...\nInstalled ./my-extension\n"
    );
    let settings = std::fs::read(fixture.agent_dir.join("settings.json")).unwrap();
    let settings: Value = serde_json::from_slice(&settings).unwrap();
    assert_eq!(settings["packages"], serde_json::json!(["../work/my-extension"]));
}

/// QA r108: when the project settings cannot be saved (target directory not writable) or read
/// (a directory in its place), install and remove fail instead of reporting success.
#[test]
fn package_commands_fail_when_settings_cannot_be_saved() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("project")).unwrap();
    std::fs::create_dir(fixture.work.join("rival")).unwrap();
    let installed = run_rust(&fixture, &["install", "-l", "./project", "--approve"]);
    assert_eq!(installed.code, 0, "{}", installed.stderr);

    // Saving follows the symlink and needs a writable target directory.
    let settings = fixture.work.join(".pi/settings.json");
    let target_dir = fixture.work.join("readonly-target");
    std::fs::create_dir(&target_dir).unwrap();
    std::fs::rename(&settings, target_dir.join("settings.json")).unwrap();
    std::os::unix::fs::symlink(target_dir.join("settings.json"), &settings).unwrap();
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let before = std::fs::read(target_dir.join("settings.json")).unwrap();

    let install = run_rust(&fixture, &["install", "-l", "./rival", "--approve"]);
    let remove = run_rust(&fixture, &["remove", "-l", "./project", "--approve"]);
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    for output in [&install, &remove] {
        assert_eq!(output.code, 1, "{}\n{}", output.stdout, output.stderr);
        assert!(
            !output.stdout.contains("Installed") && !output.stdout.contains("Removed"),
            "{}\n{}",
            output.stdout,
            output.stderr
        );
        assert!(
            output.stderr.contains("Could not save project settings"),
            "{}\n{}",
            output.stdout,
            output.stderr
        );
    }
    assert_eq!(std::fs::read(target_dir.join("settings.json")).unwrap(), before);

    // A settings path that cannot be read is not rewritten either; the command says so.
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    let blocked = run_rust(&fixture, &["install", "-l", "./rival", "--approve"]);
    assert_eq!(blocked.code, 1, "{}\n{}", blocked.stdout, blocked.stderr);
    assert!(
        blocked.stderr.contains("Cannot change project package settings"),
        "{}\n{}",
        blocked.stdout,
        blocked.stderr
    );
    assert!(
        !blocked.stdout.contains("Installed"),
        "{}\n{}",
        blocked.stdout,
        blocked.stderr
    );
}

/// `pi install` records the package in settings.json before the process exits (frozen Node keeps
/// running until the queued settings write finishes). The write used to race process exit and was
/// lost in about a third of runs, so repeat the install.
#[test]
fn install_persists_the_package_before_exit() {
    for attempt in 0..12 {
        let root = tempfile::tempdir().expect("temp dir");
        let package = root.path().join("pkg");
        std::fs::create_dir_all(package.join("extensions")).expect("package dir");
        std::fs::write(package.join("package.json"), r#"{"name":"demo","version":"1.0.0"}"#).expect("manifest");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&cwd).expect("cwd");
        let agent_dir = root.path().join("agent");
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("install")
            .arg(&package)
            .current_dir(&cwd)
            .env("HOME", root.path())
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .env("PI_OFFLINE", "1")
            .output()
            .expect("run pi install");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let settings = std::fs::read_to_string(agent_dir.join("settings.json"))
            .unwrap_or_else(|error| panic!("attempt {attempt}: settings.json missing: {error}"));
        let settings: serde_json::Value = serde_json::from_str(&settings).expect("settings JSON");
        assert_eq!(settings["packages"], serde_json::json!(["../pkg"]), "attempt {attempt}");
    }
}

#[test]
fn provider_without_model_reports_error_before_print_dispatch() {
    let fixture = fixture();
    let output = run_rust(
        &fixture,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "-ne",
            "--provider",
            "faux",
            "--print",
            "hello",
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    assert_eq!(
        output
            .stderr
            .matches("Error: --provider requires --model (for example: --provider faux --model <pattern>)")
            .count(),
        1,
        "{}",
        output.stderr
    );
}
