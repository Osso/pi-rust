use super::*;

#[test]
fn command_app_mode_requires_both_streams_to_be_terminals() {
    assert_eq!(command_app_mode(true, true), AppMode::Interactive);
    assert_eq!(command_app_mode(true, false), AppMode::Print);
    assert_eq!(command_app_mode(false, true), AppMode::Print);
    assert_eq!(command_app_mode(false, false), AppMode::Print);
}

#[tokio::test]
async fn install_prints_progress_then_the_installed_line() {
    let root = temp_dir("install");
    let mut effects = FakeEffects::new(&root, &agent_dir("install"), bun_install_context(&root));
    effects.progress_messages = vec!["Installing npm:@foo/bar".to_owned().into()];

    let outcome = execute_package_command(&args(&["install", "npm:@foo/bar", "-l", "--approve"]), &effects)
        .await
        .unwrap()
        .expect("install is handled");

    let chalk = Chalk::stdout();
    assert_eq!(
        outcome.stdout,
        vec![
            chalk.dim("Installing npm:@foo/bar\n"),
            chalk.green("Installed npm:@foo/bar") + "\n",
        ]
    );
    assert!(outcome.stderr.is_empty());
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(effects.calls(), vec!["install:npm:@foo/bar:true"]);
}

#[tokio::test]
async fn install_failure_prints_the_error_and_sets_exit_code() {
    let root = temp_dir("install-fail");
    let mut effects = FakeEffects::new(&root, &agent_dir("install-fail"), bun_install_context(&root));
    effects.install = Err("network down".to_owned().into());

    let outcome = execute_package_command(&args(&["install", "npm:x", "--approve"]), &effects)
        .await
        .unwrap()
        .expect("install is handled");

    assert!(outcome.stdout.is_empty());
    assert_eq!(
        outcome.stderr,
        console_lines([Chalk::stdout().red("Error: network down")])
    );
    assert_eq!(outcome.exit_code, 1);
}

#[tokio::test]
async fn local_writes_require_trust() {
    let root = temp_dir("trust");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi")).unwrap();
    fs::write(project.join(".pi/settings.json"), "{}").unwrap();
    let effects = FakeEffects::new(&project, &agent_dir("trust"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["install", "npm:x", "-l", "--no-approve"]), &effects)
        .await
        .unwrap()
        .expect("install is handled");

    assert_eq!(
        outcome.stderr,
        console_lines([Chalk::stdout().red("Project is not trusted. Use --approve to modify local package config.")])
    );
    assert_eq!(outcome.exit_code, 1);
    assert!(effects.calls().is_empty());
}

#[tokio::test]
async fn approved_local_install_runs_even_with_project_resources() {
    let root = temp_dir("approve");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi")).unwrap();
    fs::write(project.join(".pi/settings.json"), "{}").unwrap();
    let effects = FakeEffects::new(&project, &agent_dir("approve"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["install", "npm:x", "-l", "--approve"]), &effects)
        .await
        .unwrap()
        .expect("install is handled");

    assert_eq!(outcome.exit_code, 0);
    assert_eq!(effects.calls(), vec!["install:npm:x:true"]);
}

#[tokio::test]
async fn remove_reports_missing_packages() {
    let root = temp_dir("remove-missing");
    let mut effects = FakeEffects::new(&root, &agent_dir("remove-missing"), bun_install_context(&root));
    effects.remove = Ok(false);

    let outcome = execute_package_command(&args(&["remove", "npm:x", "--approve"]), &effects)
        .await
        .unwrap()
        .expect("remove is handled");

    assert_eq!(
        outcome.stderr,
        console_lines([Chalk::stdout().red("No matching package found for npm:x")])
    );
    assert_eq!(outcome.exit_code, 1);
}

#[tokio::test]
async fn remove_success_prints_the_removed_line() {
    let root = temp_dir("remove");
    let effects = FakeEffects::new(&root, &agent_dir("remove"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["uninstall", "npm:x", "--approve"]), &effects)
        .await
        .unwrap()
        .expect("uninstall is handled");

    assert_eq!(outcome.stdout, console_lines([Chalk::stdout().green("Removed npm:x")]));
    assert_eq!(effects.calls(), vec!["remove:npm:x:false"]);
}

#[tokio::test]
async fn list_prints_the_configured_package_table() {
    let root = temp_dir("list");
    let mut effects = FakeEffects::new(&root, &agent_dir("list"), bun_install_context(&root));
    effects.packages = vec![
        ConfiguredPackage {
            source: "npm:@foo/bar".to_owned().into(),
            scope: InstalledScope::User,
            filtered: false,
            installed_path: Some("/agent/node_modules/@foo/bar".to_owned().into()),
        },
        ConfiguredPackage {
            source: "git:github.com/x/y".to_owned().into(),
            scope: InstalledScope::Project,
            filtered: true,
            installed_path: None,
        },
    ];

    let outcome = execute_package_command(&args(&["list"]), &effects)
        .await
        .unwrap()
        .expect("list is handled");

    assert_eq!(outcome.stdout, console_lines([format_package_list(&effects.packages)]));
}

#[tokio::test]
async fn default_update_notes_skipped_extensions_and_runs_self_update() {
    let root = temp_dir("self-update");
    let effects = FakeEffects::new(&root, &agent_dir("self-update"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["update"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    let chalk = Chalk::stdout();
    let calls = effects.calls();
    assert_eq!(calls[0], "latest_release");
    assert_eq!(
        calls[1],
        "self_update:bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9"
    );
    let skipped = chalk.dim(format!(
        "Extensions are skipped. Run {app} update --extensions to update extensions."
    ));
    let updating = chalk.dim(format!(
        "Updating {app} with bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9..."
    ));
    assert_eq!(
        *effects.stdout_before_release.lock().unwrap(),
        console_lines([skipped.clone()])
    );
    assert_eq!(
        *effects.stdout_before_self_update.lock().unwrap(),
        console_lines([skipped.clone(), updating.clone()])
    );
    assert_eq!(
        outcome.stdout,
        console_lines([
            skipped,
            updating,
            chalk.green(format!("Updated {app} from {} to 9.9.9", current_version())),
        ])
    );
    assert_eq!(outcome.exit_code, 0);
}

#[tokio::test]
async fn up_to_date_release_prints_the_up_to_date_line() {
    let root = temp_dir("up-to-date");
    let mut effects = FakeEffects::new(&root, &agent_dir("up-to-date"), bun_install_context(&root));
    effects.release = Ok(LatestPiRelease {
        version: current_version().into(),
        package_name: None,
        note: None,
    });

    let outcome = execute_package_command(&args(&["update"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    assert_eq!(
        outcome.stdout,
        console_lines([
            Chalk::stdout().dim(format!(
                "Extensions are skipped. Run {app} update --extensions to update extensions."
            )),
            Chalk::stdout().green(format!("{app} is already up to date (v{})", current_version())),
        ])
    );
    assert_eq!(effects.calls(), vec!["latest_release"]);
}

#[tokio::test]
async fn force_runs_the_self_update_even_when_current() {
    let root = temp_dir("force");
    let mut effects = FakeEffects::new(&root, &agent_dir("force"), bun_install_context(&root));
    effects.release = Ok(LatestPiRelease {
        version: current_version().into(),
        package_name: None,
        note: None,
    });

    let outcome = execute_package_command(&args(&["update", "--self", "--force"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    assert_eq!(
        outcome.stdout,
        console_lines([
            Chalk::stdout().dim(format!(
                "Updating {app} with bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@{}...",
                current_version()
            )),
            Chalk::stdout().green(format!("Updated {app} from {0} to {0}", current_version())),
        ])
    );
}

#[tokio::test]
async fn self_update_failure_prints_the_fallback_hint() {
    let root = temp_dir("self-update-fail");
    let mut effects = FakeEffects::new(&root, &agent_dir("self-update-fail"), bun_install_context(&root));
    effects.self_update = Err("bun install -g exited with code 1".to_owned().into());

    let outcome = execute_package_command(&args(&["update", "--self"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        outcome.stderr,
        console_lines([
            Chalk::stdout().red("Error: bun install -g exited with code 1"),
            Chalk::stdout().dim(
                "If this keeps failing, run this command yourself: bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9"
            ),
        ])
    );
    assert_eq!(
        outcome.stdout,
        console_lines([Chalk::stdout().dim(format!(
            "Updating {app} with bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9..."
        ))])
    );
}

#[tokio::test]
async fn bun_binary_install_reports_the_download_instruction() {
    let root = temp_dir("bun-binary");
    let effects = FakeEffects::new(&root, &agent_dir("bun-binary"), bun_binary_install_context(&root));

    let outcome = execute_package_command(&args(&["update", "--self"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        outcome.stderr,
        console_lines([
            format!("error: {app} cannot self-update this installation."),
            "Download from: https://github.com/earendil-works/pi-mono/releases/latest".to_owned(),
        ])
    );
    assert!(effects.calls().iter().all(|call| call == "latest_release"));
}

#[tokio::test]
async fn release_lookup_failure_sets_exit_code() {
    let root = temp_dir("release-fail");
    let mut effects = FakeEffects::new(&root, &agent_dir("release-fail"), bun_install_context(&root));
    effects.release = Err("Could not determine latest pi version.".to_owned().into());

    let outcome = execute_package_command(&args(&["update", "--self"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    assert_eq!(
        outcome.stderr,
        console_lines([Chalk::stdout().red("Error: Could not determine latest pi version.")])
    );
    assert_eq!(outcome.exit_code, 1);
}

#[tokio::test]
async fn extension_updates_print_the_updated_line() {
    let root = temp_dir("extensions");
    let effects = FakeEffects::new(&root, &agent_dir("extensions"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["update", "--extension", "npm:x"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    assert_eq!(outcome.stdout, console_lines([Chalk::stdout().green("Updated npm:x")]));
    assert_eq!(effects.calls(), vec!["update:npm:x"]);
}

#[tokio::test]
async fn all_updates_extensions_then_self() {
    let root = temp_dir("all");
    let mut effects = FakeEffects::new(&root, &agent_dir("all"), bun_install_context(&root));
    effects.release.as_mut().unwrap().note = Some("Read me".into());

    let outcome = execute_package_command(&args(&["update", "--all"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    let app = pi_coding_agent::config::package_config()
        .app_name
        .to_utf8()
        .expect("fixture app name is scalar");
    assert_eq!(
        effects.calls(),
        vec![
            "update:<all>",
            "latest_release",
            "self_update:bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9",
        ]
    );
    let chalk = Chalk::stdout();
    let updated_packages = chalk.green("Updated packages");
    assert_eq!(
        *effects.stdout_before_release.lock().unwrap(),
        console_lines([updated_packages.clone()])
    );
    let mut expected_stdout = console_lines([
        updated_packages,
        JsString::default(),
        chalk.bold(chalk.yellow("Update note")),
        "Read me".into(),
        JsString::default(),
        chalk.dim(format!(
            "Updating {app} with bun install -g --ignore-scripts --minimum-release-age=0 @earendil-works/pi-coding-agent@9.9.9..."
        )),
    ]);
    assert_eq!(*effects.stdout_before_self_update.lock().unwrap(), expected_stdout);
    expected_stdout.push(chalk.green(format!("Updated {app} from {} to 9.9.9", current_version())) + "\n");
    assert_eq!(outcome.stdout, expected_stdout);
}

#[tokio::test]
async fn help_and_validation_stay_synchronous() {
    let root = temp_dir("help");
    let effects = FakeEffects::new(&root, &agent_dir("help"), bun_install_context(&root));

    let outcome = execute_package_command(&args(&["update", "--bogus"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");
    assert_eq!(outcome.exit_code, 1);
    assert!(effects.calls().is_empty());

    let outcome = execute_package_command(&args(&["update", "--help"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");
    assert!(outcome.stdout[0].contains("Update pi and installed packages."));

    assert!(
        execute_package_command(&args(&["other"]), &effects)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn saved_project_trust_is_used_for_updates() {
    let root = temp_dir("saved-trust");
    let project = root.join("project");
    fs::create_dir_all(project.join(".pi")).unwrap();
    fs::write(project.join(".pi/settings.json"), "{}").unwrap();
    let agent = agent_dir("saved-trust");
    let store = ProjectTrustStore::new(&JsString::from(&agent.display().to_string())).unwrap();
    store
        .set(
            &JsString::from(&project.display().to_string()),
            ProjectTrustDecision::Trusted,
        )
        .unwrap();
    let mut effects = FakeEffects::new(&project, &agent, bun_install_context(&root));
    effects.release = Ok(LatestPiRelease {
        version: current_version().into(),
        package_name: None,
        note: None,
    });

    let outcome = execute_package_command(&args(&["update", "--self"]), &effects)
        .await
        .unwrap()
        .expect("update is handled");

    // Trusted via the saved store, so the update proceeds to the release check.
    assert_eq!(effects.calls()[0], "latest_release");
    assert_eq!(outcome.exit_code, 0);
}
