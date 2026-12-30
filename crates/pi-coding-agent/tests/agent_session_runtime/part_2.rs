use super::*;

#[tokio::test]
async fn fork_keeps_the_live_cwd_after_relocation() {
    let harness = build_harness(false, false).await;
    let original_cwd = harness.runtime.cwd().to_owned();
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist before relocation");
    let target = harness._temp.path().join("fork-target");
    std::fs::create_dir(&target).expect("target directory");
    let target_cwd = JsString::from(target.to_str().expect("target path"));
    harness.runtime.relocate(&target_cwd, None).await.expect("relocate");

    let relocated_session = harness.runtime.session();
    let session_file = relocated_session.session_file().expect("session file");
    let transcript = std::fs::read_to_string(encode_node_utf8(&session_file)).expect("transcript");
    let header_line = transcript.lines().next().expect("session header");
    let header: serde_json::Value = serde_json::from_str(header_line).expect("parse session header");
    let original_cwd_string = encode_node_utf8(&original_cwd);
    assert_eq!(header["cwd"].as_str(), Some(original_cwd_string.as_str()));

    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("done", Default::default()).into(),
    ]);
    relocated_session
        .prompt("Work in the changed directory", PromptOptions::default())
        .await
        .expect("prompt");
    let leaf_id = lock_session_manager(&relocated_session.session_manager_handle())
        .get_leaf_id()
        .expect("leaf")
        .to_owned();

    harness
        .runtime
        .fork(&leaf_id, ForkPosition::At, None)
        .await
        .expect("fork");

    assert_eq!(harness.runtime.cwd(), target_cwd);
    assert_eq!(*harness.runtime.session().cwd(), target_cwd);
}

#[tokio::test]
async fn in_memory_fork_tears_down_before_mutating_the_shared_session_manager() {
    for position in [ForkPosition::Before, ForkPosition::At] {
        let harness = build_in_memory_harness().await;
        let manager_handle = harness.runtime.session().session_manager_handle();
        let user_message = |text: &str, timestamp: f64| {
            AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text(JsString::from(text)),
                input_source: None,
                provider_native: None,
                timestamp,
            })
        };
        let (first_entry_id, previous_leaf_id) = {
            let mut manager = lock_session_manager(&manager_handle);
            let first_entry_id = manager
                .append_message(user_message("fork point", 1.0))
                .expect("first entry");
            manager
                .append_message(user_message("current tail", 2.0))
                .expect("tail entry");
            let previous_leaf_id = manager.get_leaf_id().cloned().expect("current leaf");
            (first_entry_id, previous_leaf_id)
        };
        assert_ne!(first_entry_id, previous_leaf_id);

        let result = harness
            .runtime
            .fork(&first_entry_id, position, None)
            .await
            .expect("fork");
        assert!(!result.cancelled);

        let logs = harness.logs.lock().unwrap().clone();
        let expected_shutdown_leaf = format!("shutdown-fork-leaf:{}", encode_node_utf8(&previous_leaf_id));
        assert!(logs.contains(&expected_shutdown_leaf), "logs: {logs:?}");
        if position == ForkPosition::At {
            assert_eq!(
                lock_session_manager(&harness.runtime.session().session_manager_handle())
                    .get_leaf_id()
                    .cloned(),
                Some(first_entry_id)
            );
        }
    }
}

#[tokio::test]
async fn before_switch_and_before_fork_cancellation_keep_the_current_session() {
    let harness = build_harness(true, true).await;
    let session_id = harness.runtime.session().session_id();
    let target = tempfile::NamedTempFile::new().expect("target transcript");

    let switched = harness
        .runtime
        .switch_session(&JsString::from(target.path().to_str().unwrap()), Default::default())
        .await
        .expect("switch");
    assert!(switched.cancelled);
    let created = harness
        .runtime
        .new_session(NewSessionOptions {
            parent_session: None,
            setup: None,
            with_session: None,
        })
        .await
        .expect("new");
    assert!(created.cancelled);
    let forked = harness
        .runtime
        .fork(&JsString::from("missing"), ForkPosition::Before, None)
        .await
        .expect("fork");
    assert!(forked.cancelled);
    assert_eq!(harness.runtime.session().session_id(), session_id);
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:resume".to_owned()), "logs: {logs:?}");
    assert!(logs.contains(&"before_fork:missing".to_owned()), "logs: {logs:?}");
}

/// `/resume` of an indexed session whose transcript is gone must fail without switching: opening
/// the path would create an empty session and rebind the index entry to it.
#[tokio::test]
async fn switch_session_rejects_a_missing_transcript_and_keeps_the_current_session() {
    // The handlers would cancel the switch; a missing transcript must be rejected before they run.
    let harness = build_harness(true, true).await;
    let session_id = harness.runtime.session().session_id();
    let missing = std::env::temp_dir().join(format!("pi-missing-{}.jsonl", session_id.to_utf8_lossy()));
    let missing = JsString::from(missing.to_str().unwrap());

    let error = harness
        .runtime
        .switch_session(&missing, Default::default())
        .await
        .expect_err("a missing transcript is rejected");

    assert_eq!(error.message, JsString::from("Session not found: ") + &missing);
    assert_eq!(harness.runtime.session().session_id(), session_id);
    assert!(!std::path::Path::new(&missing.to_utf8_lossy()).exists());
    let logs = harness.logs.lock().unwrap().clone();
    assert!(!logs.contains(&"before_switch:resume".to_owned()), "logs: {logs:?}");
}

#[tokio::test]
async fn fork_rejects_an_unknown_entry() {
    let harness = build_harness(false, false).await;
    let error = harness
        .runtime
        .fork(&JsString::from("missing"), ForkPosition::Before, None)
        .await
        .expect_err("invalid entry");
    assert_eq!(error.message, "Invalid entry ID for forking");
}

#[tokio::test]
async fn relocate_updates_cwd_and_appends_a_context_note() {
    let harness = build_harness(false, false).await;
    let target = tempfile::tempdir().expect("target dir");
    let target_cwd = target.path().display().to_string();
    harness
        .runtime
        .relocate(&JsString::from(&target_cwd), None)
        .await
        .expect("relocate");
    assert_eq!(*harness.runtime.session().cwd(), target_cwd);
    let entries = harness.runtime.session().session_manager().get_entries();
    let has_note = entries.iter().any(|entry| {
        matches!(
            entry,
            pi_coding_agent::core::session_manager::SessionEntry::Known(
                pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(custom)
            ) if custom.custom_type == "cwd_changed"
        )
    });
    assert!(has_note, "expected a cwd_changed entry");
}

#[tokio::test]
async fn relocation_keeps_the_system_prompt_and_sends_new_project_context_in_cwd_changed() {
    use pi_coding_agent::core::system_prompt::ContextFile;
    let temp = tempfile::tempdir().expect("temp dir");
    let (origin, target) = (temp.path().join("origin"), temp.path().join("target"));
    std::fs::create_dir(&origin).expect("origin directory");
    std::fs::create_dir(&target).expect("target directory");
    let origin_cwd = JsString::from(origin.to_str().expect("origin path"));
    let target_cwd = JsString::from(target.to_str().expect("target path"));
    let shared = ContextFile {
        path: "/home/user/AGENTS.md".into(),
        content: "Shared rule".into(),
    };
    let added = ContextFile {
        path: target_cwd.clone() + "/AGENTS.md",
        content: "Target rule".into(),
    };
    let resources_by_cwd = std::collections::HashMap::from([
        (origin_cwd.clone(), (vec![shared.clone()], Vec::new())),
        (
            target_cwd.clone(),
            (vec![shared, added], vec![project_skill("target-skill")]),
        ),
    ]);
    let (factory, faux) = per_cwd_resources_factory(temp.path(), resources_by_cwd);
    let sessions = JsString::from(temp.path().join("sessions").to_str().expect("sessions path"));
    let session_manager = SessionManager::create(&origin_cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory.clone(), &origin_cwd, &origin_cwd, session_manager, None, None)
        .await
        .expect("runtime");
    let before = runtime.session().system_prompt();
    assert!(before.contains(&js_format!("Current working directory: {}", origin_cwd)));
    assert!(before.contains("Shared rule") && !before.contains("Target rule"));
    assert!(
        !before.contains("target-skill"),
        "the target project's skill is not in the prompt"
    );

    runtime.relocate(&target_cwd, None).await.expect("relocate");
    let sent_prompt = Arc::new(Mutex::new(None));
    let prompt_capture = Arc::clone(&sent_prompt);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |context: Context, _, _, _| {
            *prompt_capture.lock().unwrap() = context.system_prompt.clone();
            Box::pin(async { Ok(faux_assistant_message("done", Default::default())) })
        },
    ))]);
    let session = runtime.session();
    session
        .prompt("continue", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(*session.cwd(), target_cwd);
    assert_eq!(
        sent_prompt.lock().unwrap().clone(),
        Some(before),
        "system prompt is byte-identical"
    );
    let note = session
        .session_manager()
        .get_entries()
        .iter()
        .find_map(|entry| match entry {
            pi_coding_agent::core::session_manager::SessionEntry::Known(
                pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(custom),
            ) if custom.custom_type == "cwd_changed" => Some(serde_json::to_value(&custom.content).unwrap()),
            _ => None,
        })
        .expect("cwd_changed entry");
    let (origin_cwd, target_cwd) = (origin.display(), target.display());
    let expected = format!(
        "Working directory changed from {origin_cwd} to {target_cwd}.\n\nProject-specific instructions and guidelines for the new working directory:\n\n<project_instructions path=\"{target_cwd}/AGENTS.md\">\nTarget rule\n</project_instructions>\n\n"
    );
    assert_eq!(note, json!(expected));
    let in_context = session.agent().messages().iter().any(|message| {
        matches!(message, AgentMessage::Custom(custom) if custom.get("customType").and_then(JsValue::as_string) == Some(&JsString::from("cwd_changed")))
    });
    assert!(in_context, "the note is in the model context");

    let sent_prompt = sent_prompt.lock().unwrap().clone().expect("sent prompt");
    let target_cwd = JsString::from(target.to_str().expect("target path"));
    let restarted = restart_session(factory, &session, &sessions, &target_cwd).await;
    assert_eq!(*restarted.session().cwd(), target_cwd);
    assert_eq!(
        restarted.session().system_prompt(),
        sent_prompt,
        "a restart rebuilds the byte-identical prompt"
    );
}

#[tokio::test]
async fn navigating_to_a_turn_before_a_relocation_loads_the_instructions_of_the_current_cwd() {
    let temp = tempfile::tempdir().expect("temp dir");
    let (origin, target) = (temp.path().join("origin"), temp.path().join("target"));
    std::fs::create_dir(&origin).expect("origin directory");
    std::fs::create_dir(&target).expect("target directory");
    let origin_cwd = JsString::from(origin.to_str().expect("origin path"));
    let target_cwd = JsString::from(target.to_str().expect("target path"));
    let mut resources = project_resources(&origin_cwd, "Origin rule", Vec::new());
    resources.extend(project_resources(&target_cwd, "Target rule", Vec::new()));
    let (factory, faux) = per_cwd_resources_factory(temp.path(), resources);
    let sessions = JsString::from(temp.path().join("sessions").to_str().expect("sessions path"));
    let session_manager = SessionManager::create(&origin_cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory, &origin_cwd, &origin_cwd, session_manager, None, None)
        .await
        .expect("runtime");
    let origin_prompt = prompt_and_capture_system_prompt(&faux, &runtime.session()).await;
    let before_move = runtime
        .session()
        .session_manager()
        .get_leaf_id()
        .cloned()
        .expect("leaf");
    runtime.relocate(&target_cwd, None).await.expect("relocate");
    let session = runtime.session();
    prompt_and_capture_system_prompt(&faux, &session).await;
    let after_move = session.session_manager().get_leaf_id().cloned().expect("leaf");

    session
        .navigate_tree(&after_move, Default::default())
        .await
        .expect("navigate within the branch");
    assert_eq!(
        session.system_prompt(),
        origin_prompt,
        "the note is still in the context"
    );

    session
        .navigate_tree(&before_move, Default::default())
        .await
        .expect("navigate before the move");
    let sent = prompt_and_capture_system_prompt(&faux, &session).await;
    assert!(sent.contains(&js_format!("Current working directory: {}", target_cwd)));
    assert!(sent.contains("Target rule") && !sent.contains("Origin rule"));
}

/// The provider prompt cache needs the same system prompt after a pi-server restart, even when
/// the date or the loaded project resources changed meanwhile.
#[tokio::test]
async fn restart_rebuilds_the_recorded_system_prompt() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).expect("project directory");
    let cwd = JsString::from(project.to_str().expect("project path"));
    let (factory, faux) = per_cwd_resources_factory(temp.path(), project_resources(&cwd, "Rule one", Vec::new()));
    let sessions = JsString::from(temp.path().join("sessions").to_str().expect("sessions path"));
    let session_manager = SessionManager::create(&cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, session_manager, None, None)
        .await
        .expect("runtime");
    let session = runtime.session();
    let sent = prompt_and_capture_system_prompt(&faux, &session).await;
    assert!(sent.contains("Rule one"));

    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist the transcript");
    let session_file = session.session_file().expect("session file");
    let today = encode_node_utf8(&sent)
        .lines()
        .find_map(|line| line.strip_prefix("Current date: "))
        .expect("date line")
        .to_owned();
    // A session recorded on an earlier day keeps that day's date line.
    let transcript = std::fs::read_to_string(encode_node_utf8(&session_file)).expect("transcript");
    assert!(
        transcript.contains(&format!("\"date\":\"{today}\"")),
        "the transcript records the prompt inputs"
    );
    // Legacy transcripts recorded the date but not the rendered request prefix.
    let mut legacy = String::new();
    for line in transcript.lines() {
        let mut entry: serde_json::Value = serde_json::from_str(line).unwrap();
        if entry["customType"] == "system_prompt_basis" {
            let data = entry["data"].as_object_mut().unwrap();
            data.remove("requestPrefix");
            data.insert("date".into(), "2000-01-01".into());
        }
        legacy.push_str(&entry.to_string());
        legacy.push('\n');
    }
    std::fs::write(encode_node_utf8(&session_file), legacy).expect("write legacy basis");
    let (changed, _) = per_cwd_resources_factory(
        temp.path(),
        project_resources(&cwd, "Rule two", vec![project_skill("new-skill")]),
    );
    let reopened = SessionManager::open(&session_file, Some(&sessions), Some(&cwd)).expect("reopen");
    let restarted = create_agent_session_runtime(changed, &cwd, &cwd, reopened, None, None)
        .await
        .expect("restarted runtime");
    assert_eq!(
        restarted.session().system_prompt(),
        sent.replace(format!("Current date: {today}"), "Current date: 2000-01-01"),
        "a restart rebuilds the recorded prompt"
    );
}

/// Compaction rewrites the provider prompt cache anyway, so the prompt takes up the inputs the
/// restarted process loaded.
#[tokio::test]
async fn compaction_refreshes_the_recorded_system_prompt() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).expect("project directory");
    let cwd = JsString::from(project.to_str().expect("project path"));
    let (factory, faux) = per_cwd_resources_factory(temp.path(), project_resources(&cwd, "Rule one", Vec::new()));
    let sessions = JsString::from(temp.path().join("sessions").to_str().expect("sessions path"));
    let session_manager = SessionManager::create(&cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, session_manager, None, None)
        .await
        .expect("runtime");
    prompt_and_capture_system_prompt(&faux, &runtime.session()).await;

    let (changed, faux) = per_cwd_resources_factory(temp.path(), project_resources(&cwd, "Rule two", Vec::new()));
    let restarted = restart_session(changed, &runtime.session(), &sessions, &cwd).await;
    let session = restarted.session();
    let settings = pi_js_compat::js_json::parse_lossless(r#"{"compaction":{"keepRecentMessages":1}}"#).unwrap();
    session
        .settings_manager()
        .apply_overrides(settings.as_object().expect("settings object"));
    let before_compaction = prompt_and_capture_system_prompt(&faux, &session).await;
    assert!(
        before_compaction.contains("Rule one"),
        "the prompt stays stable between compactions"
    );

    faux.set_responses(vec![
        faux_assistant_message("summary", Default::default()).into(),
        faux_assistant_message("prefix summary", Default::default()).into(),
    ]);
    session.compact(None).await.expect("compact");
    let after_compaction = prompt_and_capture_system_prompt(&faux, &session).await;
    assert!(
        after_compaction.contains("Rule two") && !after_compaction.contains("Rule one"),
        "compaction takes up the loaded inputs"
    );
}

fn project_resources(
    cwd: &JsString,
    rule: &str,
    skills: Vec<pi_coding_agent::core::skills::Skill>,
) -> std::collections::HashMap<JsString, ProjectResources> {
    let rule = pi_coding_agent::core::system_prompt::ContextFile {
        path: cwd.clone() + "/AGENTS.md",
        content: rule.into(),
    };
    std::collections::HashMap::from([(cwd.clone(), (vec![rule], skills))])
}

/// Prompts `session` once and returns the system prompt the provider received.
async fn prompt_and_capture_system_prompt(
    faux: &Arc<pi_ai::providers::faux::FauxProviderHandle>,
    session: &AgentSession,
) -> JsString {
    let sent = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&sent);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |context: Context, _, _, _| {
            *capture.lock().unwrap() = context.system_prompt.clone();
            Box::pin(async { Ok(faux_assistant_message("done", Default::default())) })
        },
    ))]);
    session.prompt("go", PromptOptions::default()).await.expect("prompt");
    let sent = sent.lock().unwrap().clone();
    sent.expect("sent system prompt")
}

/// A project's context files and skills.
type ProjectResources = (
    Vec<pi_coding_agent::core::system_prompt::ContextFile>,
    Vec<pi_coding_agent::core::skills::Skill>,
);

/// A runtime factory whose loader serves `resources_by_cwd` as each cwd's project resources.
fn per_cwd_resources_factory(
    temp: &std::path::Path,
    resources_by_cwd: std::collections::HashMap<JsString, ProjectResources>,
) -> (
    CreateAgentSessionRuntimeFactory,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
) {
    use pi_coding_agent::core::resource_loader::{LoadedAgentsFiles, LoadedSkills};
    let (faux, model_registry) = create_runtime_harness_provider();
    let control_db = Arc::new(temp.join("control.db").display().to_string());
    let provider = Arc::clone(&faux);
    let factory: CreateAgentSessionRuntimeFactory = Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        let (agents_files, skills) = resources_by_cwd[&request.cwd].clone();
        let loader = Arc::new(StaticResourceLoader {
            agents_files: LoadedAgentsFiles { agents_files },
            skills: LoadedSkills {
                skills,
                diagnostics: Vec::new(),
            },
            ..StaticResourceLoader::default()
        });
        Box::pin(create_runtime_harness_session(
            request,
            loader,
            Arc::clone(&provider),
            model_registry.clone(),
            Arc::clone(&control_db),
            Vec::new(),
        ))
    });
    (factory, faux)
}

fn project_skill(name: &str) -> pi_coding_agent::core::skills::Skill {
    let file_path = JsString::from(format!("/project/.agents/skills/{name}/SKILL.md"));
    pi_coding_agent::core::skills::Skill {
        name: name.into(),
        description: "A project skill".into(),
        base_dir: format!("/project/.agents/skills/{name}").into(),
        source_info: pi_coding_agent::core::source_info::create_synthetic_source_info(
            &file_path,
            &pi_coding_agent::core::source_info::SyntheticSourceInfoOptions {
                source: "test".into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        file_path,
        disable_model_invocation: false,
    }
}

/// Persists the session and reopens it in `cwd`, as a worker restart does.
async fn restart_session(
    factory: CreateAgentSessionRuntimeFactory,
    session: &AgentSession,
    sessions: &JsString,
    cwd: &JsString,
) -> AgentSessionRuntime {
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist the transcript");
    let session_file = session.session_file().expect("session file");
    let reopened = SessionManager::open(&session_file, Some(sessions), Some(cwd)).expect("reopen");
    create_agent_session_runtime(factory, cwd, cwd, reopened, None, None)
        .await
        .expect("restarted runtime")
}

/// A change_working_directory tool call relocates mid-run; the rest of that run must send the
/// provider the same system prompt, tools and earlier messages, even when `before_agent_start` would now return
/// a different prompt (as the goal block does after a goal is set mid-run).
#[tokio::test]
async fn relocated_run_keeps_the_provider_request_prefix() {
    let temp = tempfile::tempdir().expect("temp dir");
    let target = temp.path().join("target");
    std::fs::create_dir(&target).expect("target directory");
    let (runtime, faux) = runtime_with_a_per_run_prompt_block(temp.path()).await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let relocation_arguments = pi_js_compat::js_json::from_value::<pi_js_compat::js_json::JsObject>(&JsValue::from(
        json!({"path": target.display().to_string()}),
    ))
    .expect("relocation arguments");
    let end_turn_arguments = pi_js_compat::js_json::JsObject::from([("reason".into(), JsValue::String("done".into()))]);
    faux.set_responses(vec![
        recorded_tool_call_step(&requests, "change_working_directory", relocation_arguments),
        recorded_tool_call_step(&requests, "end_turn", end_turn_arguments),
    ]);

    runtime
        .session()
        .prompt("Move to the target", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(runtime.cwd(), JsString::from(target.display().to_string()));
    let requests = requests.lock().unwrap();
    let [before, after] = requests.as_slice() else {
        panic!("expected the request before and the request after the relocation");
    };
    assert!(
        before
            .system_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.ends_with("RUN-BLOCK-1"))
    );
    assert!(before.tools.as_ref().is_some_and(|tools| !tools.is_empty()));
    assert_eq!(
        after.system_prompt, before.system_prompt,
        "system prompt is byte-identical"
    );
    assert_eq!(after.tools, before.tools, "tools are identical");
    assert!(after.messages.len() > before.messages.len());
    assert_eq!(
        after.messages[..before.messages.len()],
        before.messages[..],
        "the earlier messages are an unchanged prefix"
    );
}

fn per_run_prompt_block_factory(
    temp: &std::path::Path,
    loader: &Arc<StaticResourceLoader>,
) -> (
    CreateAgentSessionRuntimeFactory,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
) {
    let (faux, model_registry) = create_runtime_harness_provider();
    let control_db = Arc::new(temp.join("control.db").display().to_string());
    let tools = ["change_working_directory".to_owned()];
    let factory = create_runtime_harness_factory(loader, &faux, &model_registry, &control_db, None, &tools);
    (factory, faux)
}

/// A compaction inside a run rewrites the provider prompt cache, so the rest of that run already
/// uses the current inputs. The next run then sends the same prompt and keeps the new cache.
#[tokio::test]
async fn compaction_inside_a_run_gives_the_rest_of_the_run_the_current_prompt_inputs() {
    use pi_coding_agent::core::resource_loader::LoadedAgentsFiles;
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = JsString::from(temp.path().display().to_string());
    let sessions = JsString::from(temp.path().join("sessions").display().to_string());
    let loader_with_rule = async |rule: &str| {
        let agents_files = project_resources(&cwd, rule, Vec::new())[&cwd].0.clone();
        let agents_files = LoadedAgentsFiles { agents_files };
        Arc::new(StaticResourceLoader {
            agents_files,
            ..per_run_prompt_block_loader(temp.path()).await
        })
    };
    let (factory, faux) = per_run_prompt_block_factory(temp.path(), &loader_with_rule("Rule one").await);
    let manager = SessionManager::create(&cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, manager, None, None)
        .await
        .expect("runtime");
    prompt_and_capture_system_prompt(&faux, &runtime.session()).await;
    let (factory, faux) = per_run_prompt_block_factory(temp.path(), &loader_with_rule("Rule two").await);
    let restarted = restart_session(factory, &runtime.session(), &sessions, &cwd).await;
    let session = restarted.session();
    let settings =
        pi_js_compat::js_json::parse_lossless(r#"{"compaction":{"keepRecentMessages":1,"thresholdTokens":20000}}"#)
            .unwrap();
    session
        .settings_manager()
        .apply_overrides(settings.as_object().expect("settings object"));

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::clone(&prompts);
    let reply = FauxResponseStep::Factory(Arc::new(move |context: Context, _, _, _| {
        let prompt = encode_node_utf8(&context.system_prompt.unwrap_or_default());
        let Some((inputs, _)) = prompt.split_once("RUN-BLOCK") else {
            return Box::pin(async { Ok(faux_assistant_message("summary", Default::default())) });
        };
        let mut sent = sent.lock().unwrap();
        sent.push(inputs.to_owned());
        let first = sent.len() == 1;
        Box::pin(async move {
            Ok(if first {
                let arguments = pi_js_compat::js_json::JsObject::from([(
                    "text".into(),
                    JsValue::String("long ".repeat(40_000).into()),
                )]);
                faux_assistant_message(
                    faux_tool_call("missing_tool", arguments, None),
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                )
            } else {
                faux_assistant_message("done", Default::default())
            })
        })
    }));
    faux.set_responses(vec![reply; 8]);
    session
        .prompt("fill the context", PromptOptions::default())
        .await
        .expect("prompt");
    session
        .prompt("next run", PromptOptions::default())
        .await
        .expect("prompt");

    let prompts = prompts.lock().unwrap();
    // The summary requests between `before` and `after` read the old cache, so they keep its prompt.
    let [before, .., after, next_run] = prompts.as_slice() else {
        panic!("expected three requests, got {}", prompts.len());
    };
    assert!(before.contains("Rule one"), "the prompt is stable until the compaction");
    assert!(
        after.contains("Rule two") && !after.contains("Rule one"),
        "the same run has the current inputs"
    );
    assert_eq!(after, next_run, "the next run keeps the prompt");
}

type RecordedRequests = Arc<Mutex<Vec<Context>>>;

/// A faux step that records the whole provider request context, then calls `tool`.
fn recorded_tool_call_step(
    requests: &RecordedRequests,
    tool: &'static str,
    arguments: pi_js_compat::js_json::JsObject,
) -> FauxResponseStep {
    let requests = Arc::clone(requests);
    FauxResponseStep::Factory(Arc::new(move |context: Context, _, _, _| {
        requests.lock().unwrap().push(context);
        let arguments = arguments.clone();
        Box::pin(async move {
            Ok(faux_assistant_message(
                faux_tool_call(tool, arguments, Some(tool.into())),
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            ))
        })
    }))
}

/// A resource loader with an extension whose `before_agent_start` appends `RUN-BLOCK-<n>` for its
/// n-th call.
async fn per_run_prompt_block_loader(temp: &std::path::Path) -> StaticResourceLoader {
    use pi_coding_agent::core::extensions::types::{
        BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionContext, HandlerError,
    };
    let extension_runtime = create_extension_runtime();
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let extension = load_extension(
        &extension_runtime,
        &temp.display().to_string(),
        &temp.join("run-block.ts").display().to_string(),
        move |api| {
            api.on_before_agent_start(move |event: BeforeAgentStartEvent, _context: ExtensionContext| {
                let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
                Box::pin(async move {
                    Ok(Some(BeforeAgentStartEventResult {
                        message: None,
                        system_prompt: Some(js_format!("{}\n\nRUN-BLOCK-{}", event.system_prompt, run)),
                    }))
                })
                    as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
            })
            .unwrap();
        },
    )
    .await;
    StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..StaticResourceLoader::default()
    }
}

/// A runtime with change_working_directory active and a per-run prompt block.
async fn runtime_with_a_per_run_prompt_block(
    temp: &std::path::Path,
) -> (AgentSessionRuntime, Arc<pi_ai::providers::faux::FauxProviderHandle>) {
    let cwd = JsString::from(temp.display().to_string());
    let loader = Arc::new(per_run_prompt_block_loader(temp).await);
    let (factory, faux) = per_run_prompt_block_factory(temp, &loader);
    let sessions = JsString::from(temp.join("sessions").display().to_string());
    let session_manager = SessionManager::create(&cwd, Some(&sessions), None).expect("session manager");
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, session_manager, None, None)
        .await
        .expect("runtime");
    (runtime, faux)
}

#[tokio::test]
async fn import_does_not_inherit_stale_metadata_or_historical_jsonl_names() {
    let harness = build_harness(false, false).await;
    let control_db_path = attach_control_db(&harness);
    let temp_dir = harness._temp.path().to_path_buf();
    let source_dir = temp_dir.join("import-source");
    std::fs::create_dir_all(&source_dir).expect("source dir");
    let source_path = source_dir.join("imported.jsonl");
    let session_dir = lock_session_manager(&harness.runtime.session().session_manager_handle())
        .get_session_dir()
        .to_owned();
    let destination_path = std::path::Path::new(&encode_node_utf8(&session_dir))
        .join("imported.jsonl")
        .display()
        .to_string();
    std::fs::write(
        &source_path,
        [
            json!({
                "type": "session",
                "version": 3,
                "id": "imported-session",
                "timestamp": "2026-08-23T00:00:00.000Z",
                "cwd": temp_dir.display().to_string(),
            })
            .to_string(),
            json!({
                "type": "session_info",
                "id": "historical-name",
                "parentId": null,
                "timestamp": "2026-08-23T00:00:01.000Z",
                "name": "Historical Import Name",
            })
            .to_string(),
            String::new(),
        ]
        .join("\n"),
    )
    .expect("source file");
    write_session_metadata(
        &control_db_path,
        &session_metadata_row(
            &destination_path,
            "stale-session",
            &temp_dir.display().to_string(),
            Some("Stale Destination Name"),
        ),
    )
    .expect("stale metadata");

    harness
        .runtime
        .import_from_jsonl(&JsString::from(&source_path.display().to_string()), None)
        .await
        .expect("import");

    let session = harness.runtime.session();
    assert_eq!(
        session.session_file().as_ref(),
        Some(JsString::from(destination_path.as_str())).as_ref()
    );
    assert_eq!(session.session_name(), None);
    assert!(
        !lock_session_manager(&session.session_manager_handle()).has_session_name_state(),
        "a copied import starts with no stored name state"
    );
    assert_eq!(
        read_session_metadata(&control_db_path, &destination_path)
            .expect("metadata")
            .and_then(|metadata| metadata.name),
        None
    );
    assert!(
        !read_session_name_state(&control_db_path, &destination_path)
            .expect("state")
            .has_stored_value
    );
}

#[tokio::test]
async fn importing_a_session_with_a_colliding_name_preserves_the_existing_session() {
    let harness = build_harness(false, false).await;
    let session_dir = lock_session_manager(&harness.runtime.session().session_manager_handle())
        .get_session_dir()
        .to_owned();
    let session_dir = encode_node_utf8(&session_dir);
    let session_dir = std::path::Path::new(&session_dir);
    let import_dir = harness._temp.path().join("import");
    let stored_path = session_dir.join("collision.jsonl");
    let import_path = import_dir.join("collision.jsonl");
    std::fs::create_dir_all(&import_dir).expect("import dir");
    let header = |id: &str| {
        json!({
            "type": "session",
            "version": 3,
            "id": id,
            "timestamp": "2026-08-23T00:00:00.000Z",
            "cwd": harness._temp.path().display().to_string(),
        })
        .to_string()
            + "\n"
    };
    let stored_session = header("stored");
    std::fs::write(&stored_path, &stored_session).expect("stored session");
    std::fs::write(&import_path, header("imported")).expect("import source");

    harness
        .runtime
        .import_from_jsonl(&JsString::from(&import_path.display().to_string()), None)
        .await
        .expect("import");

    assert_eq!(
        std::fs::read_to_string(&stored_path).expect("stored transcript"),
        stored_session
    );
    let imported_path = session_dir.join("collision-1.jsonl");
    assert_eq!(
        harness.runtime.session().session_file(),
        Some(JsString::from(&imported_path.display().to_string()))
    );
    assert!(
        std::fs::read_to_string(imported_path)
            .expect("imported transcript")
            .contains("\"id\":\"imported\"")
    );
}

#[tokio::test]
async fn failed_import_with_missing_cwd_removes_copy_and_allows_retry() {
    let harness = build_harness(false, false).await;
    let manager_handle = harness.runtime.session().session_manager_handle();
    let session_dir = lock_session_manager(&manager_handle).get_session_dir().to_owned();
    let session_dir = std::path::PathBuf::from(encode_node_utf8(&session_dir));
    let import_path = harness._temp.path().join("import").join("moved.jsonl");
    std::fs::create_dir_all(import_path.parent().unwrap()).expect("import directory");
    let missing_cwd = harness._temp.path().join("gone").display().to_string();
    let header = json!({
        "type": "session",
        "version": 3,
        "id": "moved",
        "timestamp": "2026-11-26T00:00:00.000Z",
        "cwd": missing_cwd,
    });
    std::fs::write(&import_path, format!("{header}\n")).expect("import session");
    let source_path = JsString::from(import_path.display().to_string());
    let destination_path = session_dir.join("moved.jsonl");
    let original_session_file = harness.runtime.session().session_file();

    let error = match harness.runtime.import_from_jsonl(&source_path, None).await {
        Ok(_) => panic!("missing imported cwd must reject"),
        Err(error) => error,
    };
    let error_message = encode_node_utf8(&error.message);
    assert!(error_message.contains("does not exist"), "{error_message}");
    assert!(import_path.exists(), "the source transcript must remain");
    assert!(!destination_path.exists(), "the failed copy must be removed");
    assert_eq!(harness.runtime.session().session_file(), original_session_file);

    let cwd_override = JsString::from(harness._temp.path().display().to_string());
    let result = harness
        .runtime
        .import_from_jsonl(&source_path, Some(&cwd_override))
        .await
        .expect("retry with an existing cwd");
    assert!(!result.cancelled);
    assert_eq!(
        harness.runtime.session().session_file(),
        Some(JsString::from(destination_path.display().to_string()))
    );
    let copied_sessions = std::fs::read_dir(&session_dir)
        .expect("session directory")
        .map(|entry| {
            entry
                .expect("session entry")
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .filter(|name| name.starts_with("moved") && name.ends_with(".jsonl"))
        .collect::<Vec<_>>();
    assert_eq!(copied_sessions, vec!["moved.jsonl".to_owned()]);
}

#[tokio::test]
async fn fork_does_not_inherit_the_parent_session_name() {
    let harness = build_harness(false, false).await;
    let control_db_path = attach_control_db(&harness);
    let session = harness.runtime.session().clone();
    session.prompt("hello", PromptOptions::default()).await.expect("prompt");
    session.prompt("again", PromptOptions::default()).await.expect("prompt");
    session
        .set_session_name(Some(&JsString::from("Parent Session Name")), None)
        .expect("set name");
    let previous_session_file = session.session_file();
    let leaf_id = lock_session_manager(&session.session_manager_handle())
        .get_leaf_id()
        .expect("leaf")
        .to_owned();

    let result = harness
        .runtime
        .fork(&leaf_id, ForkPosition::At, None)
        .await
        .expect("fork");
    assert!(!result.cancelled);
    let forked_session_file = harness.runtime.session().session_file().expect("forked file");
    assert_ne!(Some(&forked_session_file), previous_session_file.as_ref());
    let forked = harness.runtime.session();
    assert_eq!(forked.session_name(), None);
    assert!(!lock_session_manager(&forked.session_manager_handle()).has_session_name_state());
    assert_eq!(
        read_session_metadata(&control_db_path, &forked_session_file)
            .expect("metadata")
            .and_then(|metadata| metadata.name),
        None
    );
}

#[tokio::test]
async fn import_from_jsonl_switches_to_the_imported_session() {
    let harness = build_harness(false, false).await;
    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions").display().to_string();
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions)),
        None,
    )
    .expect("source manager");
    source_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("imported")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .expect("append");
    source_manager.persist_for_recovery().expect("persist");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    let result = harness
        .runtime
        .import_from_jsonl(&source_file, Some(&JsString::from(&source_cwd)))
        .await
        .expect("import");
    assert!(!result.cancelled);
    assert_eq!(*harness.runtime.session().cwd(), source_cwd);
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:resume".to_owned()), "logs: {logs:?}");
}

#[tokio::test]
async fn session_replacement_rebinds_the_shared_extension_handle() {
    let harness = build_harness(false, false).await;
    let original_handle = harness.runtime.session().session_manager_handle();

    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions").display().to_string();
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions)),
        None,
    )
    .expect("source manager");
    source_manager.persist_for_recovery().expect("persist source");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    harness
        .runtime
        .switch_session(
            &source_file,
            pi_coding_agent::core::agent_session_runtime::SwitchSessionOptions {
                cwd_override: Some(JsString::from(&source_cwd)),
                ..Default::default()
            },
        )
        .await
        .expect("switch");

    let session = harness.runtime.session();
    let live_handle = session.session_manager_handle();
    assert!(!Arc::ptr_eq(&original_handle, &live_handle));
    let context = session.extension_runner().create_context();
    let extension_handle = context.session_manager().expect("session manager");
    assert_eq!(
        extension_handle.get_session_file(),
        lock_session_manager(&live_handle).get_session_file().cloned()
    );
    let extension_session_id = extension_handle.get_session_id();
    assert_eq!(extension_session_id, session.session_id());

    session
        .set_session_name(Some(&JsString::from("renamed-by-extension")), None)
        .expect("set session name through the API action");
    assert_eq!(extension_handle.get_session_name(), Some("renamed-by-extension".into()));
    assert_eq!(
        session.session_manager().get_session_name().as_ref(),
        Some(&JsString::from("renamed-by-extension"))
    );
}

/// A model-requested `resume_session` tears the outgoing session down before its tool call can
/// return through the agent loop. The committed switch still records exactly one tool result in
/// the outgoing transcript (Supervisor answer to an ask_questions request, 2026-12-07).
#[tokio::test]
async fn resume_session_tool_records_its_result_in_the_outgoing_transcript() {
    let (source_file, target_file, results) = run_model_requested_resume(false, false).await;
    assert_eq!(results.len(), 1, "{results:?}");
    let message = &results[0]["message"];
    assert_eq!(message["toolCallId"], "resume-call");
    assert_eq!(message["toolName"], "resume_session");
    assert_eq!(message["isError"], false);
    assert_eq!(
        message["content"][0]["text"],
        format!("Resumed session: {}", encode_node_utf8(&target_file))
    );
    assert_eq!(message["details"]["resumed"], true);
    assert_ne!(source_file, target_file);
}

/// A switch cancelled by an extension records only the ordinary cancelled result.
#[tokio::test]
async fn cancelled_resume_session_tool_records_only_the_cancelled_result() {
    let (_source_file, target_file, results) = run_model_requested_resume(true, false).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(
        results[0]["message"]["content"][0]["text"],
        format!("Resume cancelled: {}", encode_node_utf8(&target_file))
    );
    assert_eq!(results[0]["message"]["details"]["resumed"], false);
}

/// A switch that fails during teardown records only the failure, never a success result.
#[tokio::test]
async fn resume_session_failing_in_teardown_records_only_the_error() {
    let (_source_file, _target_file, results) = run_model_requested_resume(false, true).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["message"]["isError"], true);
    assert_eq!(results[0]["message"]["content"][0]["text"], "fixture teardown failure");
}
