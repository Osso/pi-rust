use super::*;

#[test]
fn completes_only_targeted_architect_request_threads() {
    let completer = CountingCompleter {
        completed: Mutex::new(Vec::new()),
    };
    complete_sent_architect_request(
        &completer,
        &SentArchitectMessage {
            thread_id: Some("architect-request:4".to_owned().into()),
            to_agent_id: "main".to_owned().into(),
            to_session_id: "sender-main".to_owned().into(),
        },
    )
    .unwrap();
    complete_sent_architect_request(
        &completer,
        &SentArchitectMessage {
            thread_id: Some("other-thread:4".to_owned().into()),
            to_agent_id: "main".to_owned().into(),
            to_session_id: "sender-main".to_owned().into(),
        },
    )
    .unwrap();
    complete_sent_architect_request(
        &completer,
        &SentArchitectMessage {
            thread_id: Some("architect-request:4".to_owned().into()),
            to_agent_id: "child".to_owned().into(),
            to_session_id: "sender-main".to_owned().into(),
        },
    )
    .unwrap();
    complete_sent_architect_request(
        &completer,
        &SentArchitectMessage {
            thread_id: Some("architect-request:0".to_owned().into()),
            to_agent_id: "main".to_owned().into(),
            to_session_id: "sender-main".to_owned().into(),
        },
    )
    .unwrap();
    assert_eq!(
        *completer.completed.lock().unwrap(),
        [(4, JsString::from("sender-main"))]
    );
}

#[test]
fn blocks_architect_restricted_tools() {
    for (tool, reason) in [
        (
            "channel_post",
            "Pi Architect must use direct agent messaging, not channel_post.",
        ),
        (
            "list_sessions",
            "Pi Architect must use its bounded structured observer snapshot, not list_sessions.",
        ),
    ] {
        let blocked = block_architect_restricted_tool(tool).unwrap();
        assert_eq!(blocked.block, Some(true));
        assert_eq!(blocked.reason, Some(JsString::from(reason)));
    }
    assert!(block_architect_restricted_tool("read").is_none());
    assert!(block_architect_restricted_tool("broadcast").is_none());
    assert!(!ARCHITECT_EXCLUDED_TOOL_NAMES.contains(&"broadcast"));
    assert_eq!(ARCHITECT_EXCLUDED_TOOL_NAMES.len(), 4);
}

#[tokio::test]
async fn architect_service_uses_the_default_main_rules_scope() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let rules_dir = agent_dir.join("rules");
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(rules_dir.join("shared.md"), "shared rule").unwrap();
    for (scope, rule) in [
        ("main", "main rule"),
        ("architect", "architect rule"),
        ("supervisor", "supervisor rule"),
    ] {
        std::fs::create_dir_all(rules_dir.join(scope)).unwrap();
        std::fs::write(rules_dir.join(scope).join("rule.md"), rule).unwrap();
    }

    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(Arc::new(Mutex::new(create_architect_settings_manager()))),
        no_extensions: true,
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        ..Default::default()
    })
    .unwrap();
    loader.reload().await.unwrap();

    assert_eq!(
        loader.get_rules_content().as_ref(),
        Some(&JsString::from("shared rule\n\nmain rule"))
    );
}

#[test]
fn console_snapshot_and_settings_match_the_service_contract() {
    let snapshot = create_architect_console_snapshot(&JsString::from("/home"), 42, None, Vec::new());
    assert_eq!(
        snapshot.service,
        pi_coding_agent::core::resident_console_transport::ResidentConsoleService::Architect
    );
    assert_eq!(snapshot.session_id, "architect");
    assert_eq!(snapshot.generation, 42);
    let settings = create_architect_settings_manager();
    assert_eq!(
        settings.get_explicit_sandbox_profile(),
        Some(pi_coding_agent::core::permissions::presets::SandboxProfileName::ReadOnly)
    );
}

#[tokio::test]
async fn console_prompt_queue_is_fifo_and_wakes_waiters() {
    let queue = Arc::new(ArchitectConsolePromptQueue::new());
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    queue.enqueue("first".to_owned().into(), "1".to_owned().into());
    queue.enqueue("second".to_owned().into(), "2".to_owned().into());
    assert_eq!(queue.take().unwrap().text, "first");
    assert_eq!(queue.take().unwrap().text, "second");
    assert!(queue.take().is_none());

    let waiting = {
        let queue = queue.clone();
        let signal = signal.clone();
        tokio::spawn(async move {
            queue.wait(&signal, 10_000).await;
        })
    };
    tokio::task::yield_now().await;
    queue.enqueue("third".to_owned().into(), "3".to_owned().into());
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
        .await
        .expect("waiter wakes")
        .unwrap();
    assert_eq!(queue.take().unwrap().text, "third");
}

#[tokio::test(start_paused = true)]
async fn architect_cycle_reports_request_renewal_failure_during_prompt() {
    let result = run_architect_cycle(Arc::new(FailingRenewalObserver), |_| async {
        tokio::time::sleep(std::time::Duration::from_millis(REQUEST_CLAIM_RENEW_INTERVAL_MS + 100)).await;
        Ok(())
    })
    .await;
    assert_eq!(
        result,
        Err(JsString::from("renewal failed-") + JsString::from_utf16(vec![0xd800]))
    );
}

#[tokio::test]
async fn architect_cycle_prompts_only_when_an_observation_exists() {
    let observer = Arc::new(FixedObserver {
        observations: Mutex::new(vec![
            None,
            Some(ArchitectObservation {
                requests: vec![request(4)],
                reason: ArchitectObservationReason::ArchitectRequest,
                sessions: vec![session()],
            }),
        ]),
        renewed: Mutex::new(Vec::new()),
    });
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let recorded = prompts.clone();
    run_architect_cycle(observer.clone(), move |prompt: JsString| {
        let recorded = recorded.clone();
        async move {
            recorded.lock().unwrap().push(prompt);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert!(prompts.lock().unwrap().is_empty());

    let prompts_for_closure = prompts.clone();
    run_architect_cycle(observer, move |prompt: JsString| {
        let recorded = prompts_for_closure.clone();
        async move {
            recorded.lock().unwrap().push(prompt);
            Ok(())
        }
    })
    .await
    .unwrap();
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("\"architect_request\""));
}

#[tokio::test]
async fn project_spec_tool_registration_reads_specs_and_reports_paths() {
    use pi_coding_agent::architect::project_spec::register_architect_project_spec_tool;
    use pi_coding_agent::core::auth_storage::AuthStorage;
    use pi_coding_agent::core::extensions::ExtensionRunner;
    use pi_coding_agent::core::extensions::loader::ExtensionFactory;
    use pi_coding_agent::core::model_registry::ModelRegistry;
    use pi_coding_agent::core::resource_loader::{
        DefaultResourceLoader, DefaultResourceLoaderOptions, InlineExtension, ResourceLoader,
    };
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json as json;
    use pi_js_compat::js_json::JsObject as Map;

    let project = TempDir::new().unwrap();
    let agent = TempDir::new().unwrap();
    let specs = project.path().join("docs").join("specs");
    std::fs::create_dir_all(&specs).unwrap();
    std::fs::write(specs.join("README.md"), "spec index").unwrap();
    std::fs::write(specs.join("feature.md"), "feature contract").unwrap();

    let factory: ExtensionFactory = Arc::new(|api| {
        let result = register_architect_project_spec_tool(api);
        Box::pin(async move { result })
    });
    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: project.path().display().to_string().into(),
        agent_dir: agent.path().display().to_string().into(),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: Some("<inline:architect>".to_owned().into()),
            factory,
        }],
        no_extensions: true,
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        ..Default::default()
    })
    .unwrap();
    loader.reload().await.unwrap();
    let extensions = loader.get_extensions();
    assert!(extensions.errors.is_empty());
    let definition = extensions.extensions[0]
        .read()
        .tools
        .get("read_project_spec")
        .expect("registered tool")
        .definition
        .clone();
    assert_eq!(definition.label, "Read project spec");
    assert_eq!(
        definition.description,
        "Read an authoritative Markdown spec from an explicit Architect request's project."
    );
    assert_eq!(definition.approval_required, Some(false));
    assert_eq!(definition.prompt_guidelines, Some(Vec::new()));
    assert_eq!(
        pi_js_compat::js_json::JsValue::from(definition.parameters),
        json!({
            "type": "object",
            "properties": {
                "project_cwd": {"type": "string", "description": "Exact projectCwd from the Architect request."},
                "spec_path": {"type": "string", "description": "Path relative to docs/specs, such as README.md."}
            },
            "required": ["project_cwd", "spec_path"]
        })
    );

    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(Map::new())).unwrap();
    let runner = ExtensionRunner::new(
        extensions.extensions.clone(),
        extensions.runtime.clone(),
        project.path().display().to_string(),
        Arc::new(Mutex::new(
            SessionManager::in_memory(Some(&JsString::from(project.path().display().to_string())), None).unwrap(),
        )),
        Arc::new(model_registry),
        None,
    );
    let context = runner.create_context();
    assert_project_spec_tool_execution(definition.execute, &project, context).await;
}

#[tokio::test]
async fn console_server_exposes_the_architect_snapshot_and_prompt_queue() {
    use pi_ai::providers::faux::{FauxModelDefinition, RegisterFauxProviderOptions, faux_provider};
    use pi_coding_agent::architect::main::{
        ArchitectConsolePrompt, CreateArchitectConsoleServerInput, create_architect_console_server,
    };
    use pi_coding_agent::core::auth_storage::AuthStorage;
    use pi_coding_agent::core::model_registry::ModelRegistry;
    use pi_coding_agent::core::resident_console_transport::{ResidentConsoleClient, ResidentConsoleService};
    use pi_coding_agent::core::resource_loader::StaticResourceLoader;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::{NewSessionOptions, SessionEntry, SessionManager};

    let temp = TempDir::new().unwrap();
    let cwd = temp.path().display().to_string();
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("openai-codex".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "gpt-5.6-sol".to_owned(),
            name: Some("Sol".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(200_000.0),
            max_tokens: Some(8192.0),
        }]),
        ..Default::default()
    });
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new())).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    let model = runtime.find("openai-codex", "gpt-5.6-sol").unwrap();
    let session_manager = SessionManager::create(
        &JsString::from(&cwd),
        Some(&JsString::from(temp.path().join("sessions").display().to_string())),
        Some(NewSessionOptions {
            id: Some("architect".to_owned().into()),
            ..Default::default()
        }),
    )
    .unwrap();
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.into()),
        agent_dir: Some(temp.path().display().to_string().into()),
        control_db_path: Some(temp.path().join("control.sqlite").display().to_string().into()),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        thinking_level: Some(pi_agent_core::harness::types::ThinkingLevel::High),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    let control_db_path = temp.path().join("control.sqlite").display().to_string();
    let prompt_queue = Arc::new(ArchitectConsolePromptQueue::new());
    let server = create_architect_console_server(CreateArchitectConsoleServerInput {
        control_db_path: control_db_path.clone().into(),
        cwd: "/fixed/architect".to_owned().into(),
        generation: 17,
        prompt_queue: Arc::clone(&prompt_queue),
        session,
    });
    server.start().await.unwrap();
    let client = ResidentConsoleClient::<SessionEntry, pi_js_compat::js_json::JsValue>::connect(
        &format!("{control_db_path}.architect-console.sock"),
        ResidentConsoleService::Architect,
    )
    .await
    .unwrap();
    let snapshot = client.snapshot();
    assert_eq!(snapshot.service, ResidentConsoleService::Architect);
    assert_eq!(snapshot.session_id, "architect");
    assert_eq!(snapshot.cwd, "/fixed/architect");
    assert_eq!(snapshot.generation, 17);
    client.prompt("prompt-1", "inspect this").await.unwrap();
    assert_eq!(
        prompt_queue.take(),
        Some(ArchitectConsolePrompt {
            id: "prompt-1".to_owned().into(),
            text: "inspect this".to_owned().into(),
        })
    );
    client.close().await;
    server.close().unwrap();
}
