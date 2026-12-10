use super::*;

#[tokio::test]
async fn extension_load_errors_become_trust_warnings() {
    let root = temp_dir("loader-error");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi")).unwrap();
    fs::write(project.join(".pi/settings.json"), "{}").unwrap();
    let agent = agent_dir("loader-error");
    let mut effects = FakeEffects::new(&project, &agent, bun_install_context(&root));
    effects.loader = Arc::new(ErroringExtensionsLoader {
        path: "/ext/broken.ts".to_owned(),
    });

    let outcome = execute_package_command(&args(&["list"]), &effects)
        .await
        .unwrap()
        .expect("list is handled");

    let warning = Chalk::stdout().yellow("Warning: Failed to load extension \"/ext/broken.ts\": boom") + "\n";
    assert!(outcome.stderr.contains(&warning), "{:?}", outcome.stderr);
}

#[tokio::test]
async fn config_command_passes_one_resolved_resource_set_and_ignores_old_local_flag() {
    let root = temp_dir("config");
    let project = root.join("project");
    let agent = root.join("agent");
    fs::create_dir_all(project.join(".pi/extensions")).unwrap();
    fs::create_dir_all(agent.join("extensions")).unwrap();
    let global_path = agent.join("extensions/global.ts");
    let project_path = project.join(".pi/extensions/local.ts");
    fs::write(&global_path, "export default () => {};").unwrap();
    fs::write(&project_path, "export default () => {};").unwrap();
    let effects = FakeEffects::new(&project, &agent, bun_install_context(&root));

    for flags in [vec!["config", "--approve"], vec!["config", "-l", "--approve"]] {
        let outcome = execute_config_command(&args(&flags), &effects).await.unwrap().unwrap();
        assert_eq!(outcome.exit_code, Some(0));
    }
    {
        let requests = effects.config_requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);
        let mut paths: Vec<_> = requests[0].extensions.iter().map(|r| r.path.clone()).collect();
        paths.sort();
        let mut expected: Vec<JsString> = vec![
            global_path.display().to_string().into(),
            project_path.display().to_string().into(),
        ];
        expected.sort();
        assert_eq!(paths, expected);
    }
    assert!(
        execute_config_command(&args(&["install", "x"]), &effects)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn config_old_local_flag_does_not_require_project_trust() {
    let root = temp_dir("config-trust");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi/extensions")).unwrap();
    fs::write(project.join(".pi/extensions/local.ts"), "export default () => {};").unwrap();
    let effects = FakeEffects::new(&project, &agent_dir("config-trust"), bun_install_context(&root));
    let outcome = execute_config_command(&args(&["config", "-l", "--no-approve"]), &effects)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.stderr.is_empty(), "{:?}", outcome.stderr);
    let requests = effects.config_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].extensions.is_empty());
}

#[test]
fn self_update_plan_decides_between_running_and_up_to_date() {
    let release = LatestPiRelease {
        version: "9.9.9".to_owned().into(),
        package_name: None,
        note: Some("note".to_owned().into()),
    };
    let (plan, line) = self_update_plan(false, &release, &JsString::from("0.0.0"));
    assert!(plan.should_run);
    assert_eq!(plan.install_spec, "@earendil-works/pi-coding-agent@9.9.9");
    assert_eq!(plan.note.as_ref(), Some(&JsString::from("note")));
    assert!(line.is_none());

    let (plan, line) = self_update_plan(false, &release, &JsString::from("9.9.9"));
    assert!(!plan.should_run);
    assert!(plan.note.is_none());
    assert_eq!(line, Some(Chalk::stdout().green("pi is already up to date (v9.9.9)")));

    let (plan, line) = self_update_plan(true, &release, &JsString::from("9.9.9"));
    assert!(plan.should_run);
    assert!(line.is_none());

    let renamed = LatestPiRelease {
        version: "1.0.0".to_owned().into(),
        package_name: Some("@other/pi".to_owned().into()),
        note: None,
    };
    let (plan, line) = self_update_plan(false, &renamed, &JsString::from("1.0.0"));
    assert!(plan.should_run);
    assert_eq!(plan.package_name, "@other/pi");
    assert_eq!(plan.install_spec, "@other/pi@1.0.0");
    assert!(line.is_none());
}

#[tokio::test]
async fn get_self_update_plan_reports_lookup_failures() {
    struct FailingFetch;

    impl pi_ai::request::Fetch for FailingFetch {
        fn fetch(
            &self,
            _request: pi_ai::request::HttpRequest,
            _signal: Option<pi_js_compat::abort::AbortSignal>,
        ) -> BoxFuture<'_, Result<pi_ai::request::HttpResponse, pi_ai::request::CallbackError>> {
            Box::pin(async { Err(pi_ai::request::CallbackError::new("offline")) })
        }
    }

    let error = get_self_update_plan(&FailingFetch, &JsString::from("0.0.0"), false)
        .await
        .expect_err("offline lookup fails");
    assert_eq!(error, "Could not determine latest pi version: offline");
}

#[test]
fn self_update_note_renders_markdown_between_blank_lines() {
    assert!(self_update_note_lines(&JsString::from("   "), Some(80)).is_empty());
    let lines = self_update_note_lines(&JsString::from("**bold** text"), Some(40));
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[0], "");
    assert!(lines[1].contains("Update note"));
    assert!(lines[2].contains("bold"));
    assert_eq!(lines[3], "");
}

#[test]
fn self_update_helpers_render_the_expected_lines() {
    let command = SelfUpdateCommand {
        command: "bun".to_owned().into(),
        args: vec!["install".to_owned().into()],
        display: "bun install".to_owned().into(),
        steps: None,
    };
    assert_eq!(
        self_update_fallback_line(&command),
        Chalk::stdout().dim("If this keeps failing, run this command yourself: bun install")
    );
    let hints = pnpm_self_update_metadata_hint_lines();
    assert_eq!(hints.len(), 2);
    assert!(hints[0].contains("pnpm reports missing package versions"));
    assert!(hints[1].contains("pnpm store prune"));

    let root = temp_dir("unavailable");
    let context = bun_binary_install_context(&root);
    let target = pi_coding_agent::config::SelfUpdatePackageTarget::new("@earendil-works/pi-coding-agent");
    let lines = self_update_unavailable_lines(&context, None, &target, Some(&JsString::from("/usr/bin/pi"))).unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("error: "));
    assert!(lines[1].starts_with("Download from: "));
    assert_eq!(lines[2], "");
    assert_eq!(lines[3], "Location of pi executable: /usr/bin/pi");
}

#[tokio::test]
async fn run_self_update_reports_exit_codes_and_signals() {
    let success = SelfUpdateCommand {
        command: "sh".to_owned().into(),
        args: vec!["-c".to_owned().into(), "exit 0".to_owned().into()],
        display: "sh -c exit 0".to_owned().into(),
        steps: None,
    };
    assert_eq!(run_self_update(&success).await, Ok(()));

    let failure = SelfUpdateCommand {
        command: "sh".to_owned().into(),
        args: vec!["-c".to_owned().into(), "exit 3".to_owned().into()],
        display: "sh -c exit 3".to_owned().into(),
        steps: None,
    };
    assert_eq!(
        run_self_update(&failure).await,
        Err(JsString::from("sh -c exit 3 exited with code 3"))
    );

    let missing = SelfUpdateCommand {
        command: "/nonexistent/pi-self-update".to_owned().into(),
        args: Vec::new(),
        display: "missing".to_owned().into(),
        steps: None,
    };
    assert_eq!(
        run_self_update(&missing).await,
        Err(JsString::from("spawn /nonexistent/pi-self-update ENOENT"))
    );
}

#[tokio::test]
async fn self_update_uses_node_signal_names() {
    let command = SelfUpdateCommand {
        command: "sh".into(),
        args: vec!["-c".into(), "kill -TERM $$".into()],
        display: "terminate fixture".into(),
        steps: None,
    };
    assert_eq!(
        run_self_update(&command).await,
        Err(JsString::from("terminate fixture terminated by signal SIGTERM"))
    );
}

#[tokio::test]
async fn list_failure_is_reported_as_a_package_error() {
    let root = temp_dir("list-failure");
    let mut effects = FakeEffects::new(&root, &agent_dir("list-failure"), bun_install_context(&root));
    let error = JsString::from_utf16(vec![98, 97, 100, 0xd800]);
    effects.list_error = Some(error.clone());
    let outcome = execute_package_command(&args(&["list"]), &effects)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        outcome.stderr,
        console_lines([Chalk::stdout().red(&(JsString::from("Error: ") + error))])
    );
}

#[tokio::test]
async fn self_update_uses_global_npm_command_not_project_override() {
    let root = temp_dir("npm-scope");
    let agent = agent_dir("npm-scope");
    let global_npm = root.join("global-npm");
    let project_npm = root.join("project-npm");
    let package_root = root.join("npm-global/node_modules");
    for executable in [&global_npm, &project_npm] {
        crate::shared_executable_script::write_executable_script(
            executable,
            &format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", package_root.display()),
        );
    }
    fs::write(
        agent.join("settings.json"),
        serde_json::json!({"npmCommand":[global_npm]}).to_string(),
    )
    .unwrap();
    fs::create_dir_all(root.join(".pi")).unwrap();
    fs::write(
        root.join(".pi/settings.json"),
        serde_json::json!({"npmCommand":[project_npm]}).to_string(),
    )
    .unwrap();
    let mut context = bun_install_context(&root);
    context.is_bun_runtime = false;
    context.package_dir = root.join("npm-global/node_modules/@earendil-works/pi-coding-agent");
    fs::create_dir_all(&context.package_dir).unwrap();
    let effects = FakeEffects::new(&root, &agent, context);
    let outcome = execute_package_command(&args(&["update", "--self", "--approve"]), &effects)
        .await
        .unwrap()
        .unwrap();
    assert!(outcome.stderr.is_empty(), "{:?}", outcome.stderr);
    let calls = effects.calls();
    let prefix = format!("self_update:{} ", global_npm.display());
    assert!(calls.iter().any(|call| call.starts_with(prefix.as_str())), "{calls:?}");
}

#[test]
fn report_project_trust_warnings_are_yellow() {
    assert_eq!(
        report_project_trust_warnings_lines(&["a".to_owned().into()]),
        vec![Chalk::stdout().yellow("Warning: a")]
    );
}

#[test]
fn empty_package_arguments_follow_frozen_truthiness() {
    use pi_coding_agent::package_manager_cli::handle_package_command;
    let missing = handle_package_command(&args(&["install", ""])).unwrap();
    assert_eq!(missing.exit_code, Some(1));
    assert_eq!(missing.stderr[0], Chalk::stdout().red("Missing install source."));
    let extension = handle_package_command(&args(&["update", "--extension", ""])).unwrap();
    assert_eq!(extension.exit_code, Some(1));
    assert_eq!(
        extension.stderr[0],
        Chalk::stdout().red("Missing value for --extension.")
    );
    let next = handle_package_command(&args(&["install", "", "./fixture"])).unwrap();
    assert_eq!(next.exit_code, None);
    assert_eq!(
        next.action,
        Some(pi_coding_agent::package_manager_cli::PackageAction::Install {
            source: "./fixture".into(),
            local: false,
        })
    );
}

#[test]
fn self_update_note_reads_stdout_terminal_width() {
    let winsize = nix::pty::Winsize {
        ws_row: 24,
        ws_col: 37,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty = nix::pty::openpty(Some(&winsize), None).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "package_command_execution::package_config_effects_struct_exposes_the_host_values",
            "--nocapture",
        ])
        .env("PI_PACKAGE_COLUMNS_CHILD", "37")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(pty.slave))
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8(output.stderr).unwrap());
}

#[tokio::test]
async fn gap_interactive_config_ignores_flags_with_last_trust_override_winning() {
    let root = temp_dir("config-ignored-flags");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi/extensions")).unwrap();
    let extension = project.join(".pi/extensions/local.ts");
    fs::write(&extension, "export default () => {};").unwrap();
    let effects = FakeEffects::new(&project, &agent_dir("config-ignored-flags"), bun_install_context(&root));
    for flags in [
        [
            "config",
            "--help",
            "--unknown",
            "positional",
            "--local",
            "--approve",
            "--no-approve",
        ],
        [
            "config",
            "--help",
            "--unknown",
            "positional",
            "--local",
            "--no-approve",
            "--approve",
        ],
    ] {
        let outcome = execute_config_command(&args(&flags), &effects).await.unwrap().unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.stderr.is_empty(), "{:?}", outcome.stderr);
    }
    let requests = effects.config_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].extensions.is_empty());
    assert_eq!(
        requests[1]
            .extensions
            .iter()
            .map(|resource| resource.path.clone())
            .collect::<Vec<_>>(),
        vec![JsString::from(extension.display().to_string())]
    );
}
