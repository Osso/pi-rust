use super::*;

#[test]
fn truthy_env_flags_match_javascript_lowercasing() {
    assert!(!is_truthy_env_flag(None));
    assert!(!is_truthy_env_flag(Some("")));
    assert!(!is_truthy_env_flag(Some("0")));
    assert!(!is_truthy_env_flag(Some("no")));
    assert!(!is_truthy_env_flag(Some(" true ")));
    assert!(is_truthy_env_flag(Some("1")));
    assert!(is_truthy_env_flag(Some("true")));
    assert!(is_truthy_env_flag(Some("TRUE")));
    assert!(is_truthy_env_flag(Some("Yes")));
}

#[test]
fn app_mode_follows_mode_print_and_tty_state() {
    let rpc = parse_args(&args(&["--mode", "rpc"]));
    assert_eq!(resolve_app_mode(&rpc, true, true), AppMode::Rpc);

    let json = parse_args(&args(&["--mode", "json"]));
    assert_eq!(resolve_app_mode(&json, true, true), AppMode::Json);

    let print = parse_args(&args(&["--print", "hello"]));
    assert_eq!(resolve_app_mode(&print, true, true), AppMode::Print);

    let plain = parse_args(&args(&["hello"]));
    assert_eq!(resolve_app_mode(&plain, false, true), AppMode::Print);
    assert_eq!(resolve_app_mode(&plain, true, false), AppMode::Print);
    assert_eq!(resolve_app_mode(&plain, true, true), AppMode::Interactive);

    assert_eq!(to_print_output_mode(AppMode::Json), Mode::Json);
    assert_eq!(to_print_output_mode(AppMode::Print), Mode::Text);
}

#[test]
fn plain_runtime_metadata_commands_skip_stdout_takeover() {
    for values in [
        vec!["--help"],
        vec!["--list-models"],
        vec!["--list-models", "sonnet"],
        vec!["tools"],
        vec!["extensions"],
        vec!["--help", "--mode", "json"],
        vec!["--print", "--help"],
        vec!["--mode", "json", "--list-models"],
    ] {
        assert!(
            is_plain_runtime_metadata_command(&parse_args(&args(&values))),
            "{values:?}"
        );
    }
    assert!(!is_plain_runtime_metadata_command(&parse_args(&args(&[
        "--mode", "json", "tools"
    ]))));
    assert!(!is_plain_runtime_metadata_command(&parse_args(&args(&["hello"]))));
}

#[test]
fn fork_conflicts_list_flags_in_source_order() {
    let parsed = parse_args(&args(&[
        "--fork",
        "abc",
        "--session",
        "def",
        "--continue",
        "--resume",
        "--no-session",
    ]));
    assert_eq!(
        fork_flag_conflict(&parsed).as_deref(),
        Some("Error: --fork cannot be combined with --session, --continue, --resume, --no-session")
    );
    assert_eq!(fork_flag_conflict(&parse_args(&args(&["--fork", "abc"]))), None);
    assert_eq!(fork_flag_conflict(&parse_args(&args(&["--continue"]))), None);
    assert_eq!(validate_fork_flags(&parsed), Err(MainExit(1)));
}

#[test]
fn session_id_conflicts_and_validation_match_the_source() {
    let parsed = parse_args(&args(&["--session-id", "abc", "--session", "def"]));
    assert_eq!(
        session_id_flag_conflict(&parsed).as_deref(),
        Some("Error: --session-id cannot be combined with --session")
    );
    assert_eq!(validate_session_id_flags(&parsed), Err(MainExit(1)));

    let invalid = parse_args(&args(&["--session-id", "-bad"]));
    assert_eq!(session_id_flag_conflict(&invalid), None);
    assert_eq!(validate_session_id_flags(&invalid), Err(MainExit(1)));

    let valid = parse_args(&args(&["--session-id", "good.id_1"]));
    assert_eq!(validate_session_id_flags(&valid), Ok(()));
}

#[test]
fn settings_diagnostics_prefix_scope_and_context() {
    let root = tempfile::tempdir().expect("temp dir");
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::write(agent_dir.join("settings.json"), "{ invalid json").expect("settings");
    let mut manager = settings_manager("/tmp", &agent_dir);

    let diagnostics = collect_settings_diagnostics(&mut manager, "startup session lookup");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].diagnostic_type, "warning");
    assert!(
        diagnostics[0]
            .message
            .starts_with("(startup session lookup, global settings) ")
    );
    assert!(collect_settings_diagnostics(&mut manager, "startup session lookup").is_empty());
}

#[test]
fn session_paths_resolve_locally_globally_and_by_prefix() {
    let root = tempfile::tempdir().expect("temp dir");
    let session_dir = root.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let project_a = root.path().join("project-a");
    let project_b = root.path().join("project-b");
    std::fs::create_dir_all(&project_a).expect("project a");
    std::fs::create_dir_all(&project_b).expect("project b");
    let session_dir = session_dir.display().to_string();
    let project_a = project_a.display().to_string();
    let project_b = project_b.display().to_string();

    let session = create_session(&project_a, &session_dir, "from A");
    let session_id = session.get_session_id().to_owned();
    let session_file = session.get_session_file().expect("session file").to_owned();
    assert_eq!(
        SessionManager::list_all(Some(&JsString::from(&session_dir)), None, None)
            .expect("all")
            .len(),
        1
    );
    let listed = SessionManager::list(
        &JsString::from(&project_a),
        Some(&JsString::from(&session_dir)),
        None,
        None,
    )
    .expect("list");
    assert_eq!(listed.len(), 1, "cwd={project_a} sessions={listed:?}");
    let listed = SessionManager::list(
        &JsString::from(&project_a),
        Some(&JsString::from(&session_dir)),
        None,
        None,
    )
    .expect("list");
    assert_eq!(listed.len(), 1, "cwd={project_a} sessions={listed:?}");

    let resolved = resolve_session_path(
        &session_id.slice(0, 6),
        &JsString::from(&project_a),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("resolved");
    assert_eq!(resolved, ResolvedSession::Local(session_file.clone()));

    let resolved = resolve_session_path(
        &session_id,
        &JsString::from(&project_b),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("resolved");
    assert_eq!(
        resolved,
        ResolvedSession::Global {
            path: session_file.clone(),
            cwd: JsString::from(project_a.clone())
        }
    );

    let resolved = resolve_session_path(
        &session_file,
        &JsString::from(&project_b),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("resolved");
    assert_eq!(resolved, ResolvedSession::Path(session_file));

    let missing_jsonl = root.path().join("missing.jsonl").display().to_string();
    let resolved = resolve_session_path(
        &JsString::from(&missing_jsonl),
        &JsString::from(&project_b),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("resolved");
    assert_eq!(resolved, ResolvedSession::Path(JsString::from(missing_jsonl)));

    let resolved = resolve_session_path(
        &JsString::from("does-not-exist"),
        &JsString::from(&project_a),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("resolved");
    assert_eq!(resolved, ResolvedSession::NotFound(JsString::from("does-not-exist")));
}

#[test]
fn session_project_membership_uses_the_git_common_directory() {
    let root = tempfile::tempdir().expect("temp dir");
    let repo = root.path().join("repo");
    let sibling = root.path().join("sibling");
    std::fs::create_dir_all(&repo).expect("repo");
    std::fs::create_dir_all(&sibling).expect("sibling");
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "--quiet"])
        .status()
        .expect("git init");
    assert!(status.success());
    let worktree = repo.join("worktree");
    std::fs::create_dir_all(&worktree).expect("worktree");

    let repo = repo.display().to_string();
    let worktree = worktree.display().to_string();
    let sibling = sibling.display().to_string();
    assert!(session_belongs_to_project(
        &JsString::from(&repo),
        &JsString::from(&repo)
    ));
    assert!(session_belongs_to_project(
        &JsString::from(&worktree),
        &JsString::from(&repo)
    ));
    assert!(!session_belongs_to_project(
        &JsString::from(&sibling),
        &JsString::from(&repo)
    ));
}

#[test]
fn cli_paths_resolve_local_entries_only() {
    let root = tempfile::tempdir().expect("temp dir");
    let cwd = root.path().display().to_string();
    let resolved = resolve_cli_paths(
        &JsString::from(&cwd),
        Some(&[
            "./skills".to_owned(),
            "npm:package".to_owned(),
            "/absolute/path".to_owned(),
        ]),
    )
    .expect("paths")
    .expect("some");
    assert_eq!(
        resolved,
        vec![
            Path::new(&cwd).join("skills").display().to_string(),
            "npm:package".to_owned(),
            "/absolute/path".to_owned(),
        ]
    );
    assert_eq!(resolve_cli_paths(&JsString::from(&cwd), None).expect("paths"), None);
}

#[tokio::test]
async fn initial_message_concatenates_stdin_and_the_first_cli_message() {
    let cwd = JsString::from("/tmp");
    let mut parsed = parse_args(&args(&["hello", "second"]));
    let result = prepare_initial_message(&mut parsed, &cwd, true, Some("piped\n"))
        .await
        .expect("initial message");
    assert_eq!(result.initial_message.as_ref(), Some(&JsString::from("piped\nhello")));
    assert_eq!(parsed.messages, vec!["second".to_owned()]);

    let mut parsed = parse_args(&args(&[]));
    let result = prepare_initial_message(&mut parsed, &cwd, true, None)
        .await
        .expect("initial message");
    assert_eq!(result.initial_message, None);
}

#[tokio::test]
async fn initial_message_files_resolve_from_the_supplied_working_directory() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("note.txt"), "File from selected cwd").unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let mut parsed = parse_args(&args(&["@note.txt"]));

    let result = prepare_initial_message(&mut parsed, &cwd, true, None)
        .await
        .expect("initial message");

    assert_eq!(
        result.initial_message,
        Some(JsString::from(format!(
            "<file name=\"{}\">\nFile from selected cwd\n</file>\n",
            root.path().join("note.txt").display()
        )))
    );
}

#[tokio::test]
async fn build_session_options_prefers_cli_model_and_explicit_thinking() {
    let (runtime, model) = model_registry().await;
    let root = tempfile::tempdir().expect("temp dir");
    let settings = settings_manager("/tmp", root.path());

    let parsed = parse_args(&args(&["--model", &format!("{}:high", model.id)]));
    let built = build_session_options(&parsed, &[], false, &runtime, &settings).unwrap();
    assert!(built.diagnostics.is_empty());
    assert_eq!(
        built.options.model.as_ref().map(|model| model.id.as_str()),
        Some(model.id.as_str())
    );
    assert_eq!(built.options.thinking_level, Some(ThinkingLevel::High));
    assert!(built.cli_thinking_from_model);

    let parsed = parse_args(&args(&["--model", &model.id, "--thinking", "off"]));
    let built = build_session_options(&parsed, &[], false, &runtime, &settings).unwrap();
    assert_eq!(built.options.thinking_level, Some(ThinkingLevel::Off));
    assert!(!built.cli_thinking_from_model);
}

#[tokio::test]
async fn build_session_options_uses_scoped_models_and_tool_flags() {
    let (runtime, model) = model_registry().await;
    let root = tempfile::tempdir().expect("temp dir");
    let mut settings = settings_manager("/tmp", root.path());
    settings.set_default_provider(&model.provider);
    settings.set_default_model(&model.id);
    let scoped = vec![ScopedModel {
        model: model.clone(),
        thinking_level: Some(ThinkingLevel::Medium),
    }];

    let parsed = parse_args(&args(&[
        "--no-builtin-tools",
        "--tools",
        "read,write",
        "--exclude-tools",
        "bash",
    ]));
    let built = build_session_options(&parsed, &scoped, false, &runtime, &settings).unwrap();
    assert_eq!(
        built.options.model.as_ref().map(|model| model.id.as_str()),
        Some(model.id.as_str())
    );
    assert_eq!(built.options.thinking_level, Some(ThinkingLevel::Medium));
    assert_eq!(built.options.no_tools, Some(NoTools::Builtin));
    assert_eq!(built.options.tools, Some(vec!["read".to_owned(), "write".to_owned()]));
    assert_eq!(built.options.exclude_tools, Some(vec!["bash".to_owned()]));
    assert_eq!(built.options.scoped_models.len(), 1);

    let built = build_session_options(&parsed, &scoped, true, &runtime, &settings).unwrap();
    assert!(built.options.model.is_none());
}

#[tokio::test]
async fn build_session_options_requires_a_nonempty_model_when_provider_is_set() {
    let (runtime, _) = model_registry().await;
    let root = tempfile::tempdir().unwrap();
    let settings = settings_manager("/tmp", root.path());
    let expected = JsString::from("--provider requires --model (for example: --provider faux --model <pattern>)");

    for values in [
        args(&["--provider", "faux"]),
        args(&["--provider", "faux", "--model", ""]),
    ] {
        let parsed = parse_args(&values);
        let built = build_session_options(&parsed, &[], false, &runtime, &settings).unwrap();
        assert_eq!(built.diagnostics.len(), 1);
        assert_eq!(built.diagnostics[0].diagnostic_type, "error");
        assert_eq!(built.diagnostics[0].message, expected);
    }

    let parsed = parse_args(&args(&["--model", ""]));
    let built = build_session_options(&parsed, &[], false, &runtime, &settings).unwrap();
    assert!(built.diagnostics.is_empty());
    assert!(built.options.model.is_none());
}

#[tokio::test]
async fn session_argument_opens_other_project_without_fork_or_prompt() {
    let root = tempfile::tempdir().unwrap();
    let project_a = root.path().join("a");
    let project_b = root.path().join("b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let sessions = JsString::from(root.path().join("sessions").to_str().unwrap());
    let cwd_a = JsString::from(project_a.to_str().unwrap());
    let cwd_b = JsString::from(project_b.to_str().unwrap());
    let original = create_session(&cwd_a.to_utf8().unwrap(), &sessions.to_utf8().unwrap(), "original");
    let parsed = parse_args(&args(&["--session", &original.get_session_id().to_utf8().unwrap()]));
    let settings = SettingsManager::in_memory(Default::default(), Default::default());
    let opened = create_session_manager(&parsed, &cwd_b, Some(&sessions), &settings, None)
        .await
        .unwrap();
    assert_eq!(opened.get_session_id(), original.get_session_id());
    assert_eq!(opened.get_session_file(), original.get_session_file());
    assert_eq!(opened.get_cwd(), &cwd_a);
}

#[tokio::test]
async fn empty_session_and_fork_values_are_absent_like_js_truthiness() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let sessions = JsString::from(root.path().join("sessions").to_str().unwrap());
    let cwd = JsString::from(project.to_str().unwrap());
    let existing = create_session(&cwd.to_utf8().unwrap(), &sessions.to_utf8().unwrap(), "existing");
    let settings = SettingsManager::in_memory(Default::default(), Default::default());

    for flag in ["--session", "--fork"] {
        let parsed = parse_args(&args(&[flag, ""]));
        let opened = create_session_manager(&parsed, &cwd, Some(&sessions), &settings, None)
            .await
            .unwrap();
        assert_ne!(
            opened.get_session_id(),
            existing.get_session_id(),
            "{flag} \"\" opens no existing session"
        );
        assert!(
            opened.get_entries().is_empty(),
            "{flag} \"\" creates an empty session, not a fork"
        );
    }
    assert_eq!(
        fork_flag_conflict(&parse_args(&args(&["--fork", "", "--continue"]))),
        None
    );
    assert_eq!(
        fork_flag_conflict(&parse_args(&args(&["--fork", "abc", "--session", ""]))),
        None
    );
}

#[tokio::test]
async fn session_argument_for_new_file_uses_resolved_startup_cwd() {
    let root = tempfile::tempdir().unwrap();
    let worktree = root.path().join("feature");
    std::fs::create_dir_all(&worktree).unwrap();
    let sessions = JsString::from(root.path().join("sessions").to_str().unwrap());
    let cwd = JsString::from(worktree.to_str().unwrap());
    let session_path = JsString::from(root.path().join("new-session.jsonl").to_str().unwrap());
    let parsed = parse_args(&args(&["--session", &session_path.to_utf8().unwrap()]));
    let settings = SettingsManager::in_memory(Default::default(), Default::default());

    let db = JsString::from(root.path().join("explicit.sqlite").to_str().unwrap());
    let opened = create_session_manager(&parsed, &cwd, Some(&sessions), &settings, Some(&db))
        .await
        .expect("open new session file");

    assert_eq!(opened.get_cwd(), &cwd);
    assert_eq!(opened.get_session_file(), Some(&session_path));
    assert_eq!(opened.get_metadata_control_db_path(), Some(&db));
}

#[test]
fn compressed_transcript_argument_is_a_path_even_when_missing() {
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let resolved = resolve_session_path(&"saved.jsonl.zst".into(), &cwd, None, None).unwrap();
    let expected = JsString::from(root.path().join("saved.jsonl.zst").to_str().unwrap());
    assert_eq!(resolved, ResolvedSession::Path(expected));
}

#[tokio::test]
async fn session_argument_restores_archive_before_open() {
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let sessions = JsString::from(root.path().join("sessions").to_str().unwrap());
    let original = create_session(&cwd.to_utf8().unwrap(), &sessions.to_utf8().unwrap(), "archived");
    let path = original.get_session_file().unwrap();
    let db = JsString::from(root.path().join("control.sqlite").to_str().unwrap());
    let archived = pi_coding_agent::core::session_archive_storage::archive_session_file(path).unwrap();
    let parsed = parse_args(&args(&["--session", &archived.to_utf8().unwrap()]));
    let settings = SettingsManager::in_memory(Default::default(), Default::default());
    let opened = create_session_manager(&parsed, &cwd, Some(&sessions), &settings, Some(&db))
        .await
        .unwrap();
    assert_eq!(opened.get_session_id(), original.get_session_id());
    assert_eq!(opened.get_session_file(), Some(path));
    assert_eq!(opened.get_metadata_control_db_path(), Some(&db));
    assert!(std::path::Path::new(&path.to_utf8().unwrap()).exists());
}

#[tokio::test]
async fn create_session_manager_honors_help_in_memory_and_session_ids() {
    let root = tempfile::tempdir().expect("temp dir");
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    let session_dir = root.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let cwd = root.path().display().to_string();
    let session_dir = session_dir.display().to_string();
    let settings = settings_manager(&cwd, &agent_dir);

    let parsed = parse_args(&args(&["--help"]));
    let manager = create_session_manager(
        &parsed,
        &JsString::from(&cwd),
        Some(&JsString::from(&session_dir)),
        &settings,
        None,
    )
    .await
    .expect("manager");
    assert!(manager.get_session_file().is_none());

    let parsed = parse_args(&args(&["--session-id", "chosen-id"]));
    let manager = create_session_manager(
        &parsed,
        &JsString::from(&cwd),
        Some(&JsString::from(&session_dir)),
        &settings,
        None,
    )
    .await
    .expect("manager");
    assert_eq!(manager.get_session_id(), "chosen-id");
    assert!(manager.get_session_file().is_some());

    let parsed = parse_args(&args(&["--fork", "missing-session"]));
    assert_eq!(
        create_session_manager(
            &parsed,
            &JsString::from(&cwd),
            Some(&JsString::from(&session_dir)),
            &settings,
            None
        )
        .await
        .err(),
        Some(pi_coding_agent::main_runner::MainFailure::Exit(MainExit(1)))
    );
}
