use super::*;

#[tokio::test]
async fn goal_extension_factory_is_filtered_from_child_sessions() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let goal = InlineExtension::Factory {
        extension_path: Some("<first-party:goal>".to_owned().into()),
        factory: Arc::new(|_pi| Box::pin(async { Ok(()) })),
    };
    let probe = InlineExtension::Factory {
        extension_path: Some("<first-party:probe>".to_owned().into()),
        factory: Arc::new(|_pi| Box::pin(async { Ok(()) })),
    };
    let factory = create_production_child_agent_session_factory(child_options(
        &env,
        Arc::clone(&captured),
        Some(ChildExtensionFactories::Static(vec![goal, probe])),
        None,
    ));
    factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            "Run",
        ))
        .await
        .expect("child session");
    let captured_options = captured.options.lock().expect("options");
    let options = captured_options.as_ref().expect("options");
    let paths: Vec<Option<&JsString>> = options
        .extension_factories
        .iter()
        .map(InlineExtension::explicit_extension_path)
        .collect();
    assert_eq!(paths, vec![Some(&JsString::from("<first-party:probe>"))]);
}

#[tokio::test]
async fn end_design_registration_is_conditional_and_matches_the_frozen_tool_contract() {
    let env = test_env_with_settings(Some(json!({
        "agents": {
            "design-and-implement": {"implementAs": "implement"},
            "browser": {"implementAs": "implement"},
            "implement": {"model": "faux/faux-1"}
        }
    })))
    .await;
    let captured = Arc::new(Captured::default());
    let mut options = child_options(&env, Arc::clone(&captured), None, None);
    options.browser_agent_config_root = Some(env.agent_dir.clone().into());
    let factory = create_production_child_agent_session_factory(options);

    let mut designer = child_agent(&env, "agent_designer", "Designer");
    designer.agent_type = "design-and-implement".into();
    factory
        .call(child_input(&env, designer, SpawnContext::Fresh, "Design"))
        .await
        .expect("designer child");
    {
        let captured_options = captured.options.lock().expect("options");
        let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
        let end_design = definitions.last().expect("end_design is appended last");
        assert_eq!(end_design.name, "end_design");
        assert_eq!(end_design.label, JsString::from("End Design"));
        assert_eq!(
            end_design.description,
            JsString::from(
                "End the design phase and continue implementing in this session on the \"implement\" profile's model. Call it once, after the design is decided and its acceptance tests are committed."
            )
        );
        assert_eq!(
            end_design.prompt_guidelines,
            Some(vec![JsString::from(
                "Decide the design and commit failing acceptance tests first, then call end_design with the handoff and implement it."
            )])
        );
        assert_eq!(end_design.approval_required, Some(false));
        assert_eq!(end_design.parameters["type"].as_str(), Some("object"));
        assert_eq!(end_design.parameters["additionalProperties"].as_bool(), Some(false));
        let required = end_design.parameters["required"].as_array().expect("required");
        assert_eq!(required.len(), 1);
        assert_eq!(required[0].as_str(), Some("handoff"));
        let handoff = &end_design.parameters["properties"]["handoff"];
        assert_eq!(handoff["type"].as_str(), Some("string"));
        assert_eq!(handoff["minLength"].as_u64(), Some(1));
        assert!(
            handoff.get("pattern").is_none(),
            "grammar-constrained decoders treat pattern as a full match"
        );
        assert_eq!(
            handoff["description"].as_str(),
            Some("The design to implement: decided rules, edge cases, design note path, and acceptance-test commit.")
        );
    }

    let mut browser = child_agent(&env, "agent_browser", "Browser");
    browser.agent_type = "browser".into();
    factory
        .call(child_input(&env, browser, SpawnContext::Fresh, "Browse"))
        .await
        .expect("browser child");
    {
        let captured_options = captured.options.lock().expect("options");
        let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
        let names: Vec<_> = definitions.iter().map(|definition| definition.name.as_str()).collect();
        assert_eq!(names.first().copied(), Some("end_turn"));
        let read_index = names.iter().position(|name| *name == "read").expect("browser read");
        let end_design_index = names.iter().position(|name| *name == "end_design").expect("end_design");
        assert!(read_index < end_design_index);
        assert_eq!(names.last().copied(), Some("end_design"));
    }

    let mut implementer = child_agent(&env, "agent_implementer", "Implementer");
    implementer.agent_type = "implement".into();
    factory
        .call(child_input(&env, implementer, SpawnContext::Fresh, "Implement"))
        .await
        .expect("implementer child");
    let captured_options = captured.options.lock().expect("options");
    let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
    assert!(!definitions.iter().any(|definition| definition.name == "end_design"));
}

#[tokio::test]
async fn end_design_switches_to_the_implementation_model_for_next_requests_and_rejects_repeat() {
    let settings = json!({
        "agents": {
            "design-and-implement": {"implementAs": "implement"},
            "implement": {"model": "faux-design/implementer", "thinkingLevel": "low"}
        }
    });
    let (env, faux) = test_env_with_faux(faux_design(), Some(settings)).await;
    let observed = Arc::new(Mutex::new(Vec::new()));
    faux.set_responses(vec![
        faux_end_design_response(Arc::clone(&observed), "Credit only on the final boss kill."),
        faux_end_design_response(Arc::clone(&observed), "again"),
        faux_text_response(Arc::clone(&observed), "implemented"),
    ]);

    let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
    options.create_session = Arc::new(|options| {
        Box::pin(async move {
            let result = create_agent_session(options).await.map_err(|error| error.message)?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let mut agent = child_agent(&env, "agent_designer", "Designer");
    agent.agent_type = "design-and-implement".into();
    agent.model = Some(AgentModel {
        provider_id: "faux-design".to_owned(),
        model_id: "designer".to_owned(),
        thinking_level: Some("high".to_owned()),
    });
    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Design then implement"))
        .await
        .expect("child session");
    child
        .prompt("Design then implement".into(), true)
        .await
        .expect("child prompt");

    assert_eq!(faux.get_pending_response_count(), 0);
    assert_eq!(
        *observed.lock().expect("observed faux requests"),
        vec![
            ("designer".to_owned(), Some("high".to_owned())),
            ("implementer".to_owned(), Some("low".to_owned())),
            ("implementer".to_owned(), Some("low".to_owned())),
        ]
    );
    let tool_results: Vec<_> = child
        .messages()
        .into_iter()
        .filter_map(|message| match message.as_ref() {
            AgentMessage::ToolResult(result) if result.tool_name == "end_design" => {
                let serialized = json::to_value(result).expect("tool result JSON");
                Some((result.is_error, json::stringify_lossless(&serialized)))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(!tool_results[0].0);
    assert!(
        tool_results[0]
            .1
            .contains("Design ended. From your next request you run faux-design/implementer at effort low.")
    );
    assert!(tool_results[0].1.contains("Credit only on the final boss kill."));
    assert!(tool_results[0].1.contains("\"thinkingLevel\":\"low\""));
    assert!(tool_results[1].0);
    assert!(
        tool_results[1]
            .1
            .contains("Design already ended: this agent already runs faux-design/implementer")
    );
}

#[tokio::test]
async fn end_design_reports_missing_and_unknown_profile_models_exactly() {
    let cases = [
        (
            json!({"agents": {"implement": {"thinkingLevel": "low"}}}),
            "Agent profile \"implement\" has no model",
        ),
        (
            json!({"agents": {"implement": {"model": "faux/missing"}}}),
            "Model not found: faux/missing",
        ),
    ];
    for (settings, expected_error) in cases {
        let env = test_env_with_settings(Some(settings)).await;
        let definition = create_end_design_tool_definition("implement".into());
        let context = env.session.extension_runner().create_context();
        let error = (definition.execute)(
            "end-design-call".into(),
            json!({"handoff": "Implement the design."}),
            None,
            None,
            Some(context),
        )
        .await
        .expect_err("invalid implementation profile");
        assert_eq!(error.message.to_utf8().expect("error is scalar"), expected_error);
    }
}

#[tokio::test]
async fn end_design_rejects_blank_handoff() {
    let env = test_env().await;
    let definition = create_end_design_tool_definition("implement".into());
    let context = env.session.extension_runner().create_context();
    for handoff in ["", " \n\t"] {
        let error = (definition.execute)(
            "end-design-blank".into(),
            json!({"handoff": handoff}),
            None,
            None,
            Some(context.clone()),
        )
        .await
        .expect_err("blank handoff must fail");
        assert_eq!(
            error.message.to_utf8().expect("error is scalar"),
            "End design handoff must be nonblank."
        );
    }
}

#[tokio::test]
async fn end_design_reports_the_exact_missing_api_key_error() {
    let env = test_env().await;
    let context = env.session.extension_runner().create_context();
    let registry = context.model_registry().expect("model registry");
    let target = registry
        .get_all()
        .into_iter()
        .find(|model| model.provider != "faux" && registry.has_configured_auth(model).is_ok_and(|has_auth| !has_auth))
        .expect("a built-in model without configured auth");
    let model_reference = format!("{}/{}", target.provider, target.id);
    let settings = json!({"agents": {"implement": {"model": model_reference}}});
    std::fs::write(
        std::path::Path::new(&env.agent_dir).join("settings.json"),
        serde_json::to_string(&settings).expect("settings JSON"),
    )
    .expect("settings file");
    context
        .settings_manager()
        .expect("settings manager result")
        .expect("settings manager")
        .lock()
        .expect("settings manager lock")
        .reload();

    let definition = create_end_design_tool_definition("implement".into());
    let error = (definition.execute)(
        "end-design-call".into(),
        json!({"handoff": "Implement the design."}),
        None,
        None,
        Some(context),
    )
    .await
    .expect_err("target model without auth");
    assert_eq!(
        error.message.to_utf8().expect("error is scalar"),
        format!("No API key for {model_reference}")
    );
}

#[tokio::test]
async fn foreman_receives_goal_and_parent_reporting_guidance_and_tools_to_manage_its_children() {
    let env = test_env_with_settings(Some(json!({"agents": {"foreman": {"tools": ["read"]}}}))).await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "agent_lead", "Lead");
    agent.agent_type = "foreman".into();
    factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Build and verify"))
        .await
        .unwrap();
    let options = captured.options.lock().unwrap();
    let options = options.as_ref().unwrap();
    let excluded = options.exclude_tools.as_ref().unwrap();
    let allowed = options.tools.as_ref().unwrap();
    for name in ["answer_question", "set_agent_model"] {
        assert!(!excluded.iter().any(|tool| tool == name));
        assert!(allowed.iter().any(|tool| tool == name));
    }
    for name in ["loop", "channel_post"] {
        assert!(!excluded.iter().any(|tool| tool == name));
    }
    for name in [
        "answer_user_question",
        "attach_session_agent",
        "manage_goal",
        "wait_agent",
    ] {
        assert!(excluded.iter().any(|tool| tool == name));
    }
    let end = options
        .custom_tool_definitions
        .iter()
        .find(|tool| tool.name == "end_turn")
        .unwrap();
    let guidance = end.prompt_guidelines.as_ref().unwrap();
    assert!(
        guidance
            .iter()
            .any(|line| line.contains("foreman") && line.contains("contact_parent") && line.contains("close_agent"))
    );
}

#[tokio::test]
async fn child_agent_tools_append_control_tools_in_order() {
    let env = test_env_with_settings(Some(json!({
        "agents": {
            "explore": {"tools": ["read", "end_turn", "grep", "rename_agent"]}
        }
    })))
    .await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "agent_child", "Explorer");
    agent.agent_type = "explore".to_owned().into();
    factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Run"))
        .await
        .expect("child session");
    let captured_options = captured.options.lock().expect("options");
    let options = captured_options.as_ref().expect("options");
    assert_eq!(
        options.tools.clone().expect("tools"),
        vec![
            "read".to_owned(),
            "end_turn".to_owned(),
            "grep".to_owned(),
            "rename_agent".to_owned(),
            "ask_questions".to_owned(),
            "contact_parent".to_owned(),
            "send_agent_message".to_owned(),
            "spawn_agent".to_owned(),
            "wait_agent".to_owned(),
            "web_search".to_owned(),
        ]
    );
    assert!(
        options
            .exclude_tools
            .as_ref()
            .expect("excluded tools")
            .contains(&"rename_agent".to_owned())
    );
    let excluded = options.exclude_tools.as_ref().expect("excluded tools");
    for name in ["answer_user_question", "resume_session", "restart_self"] {
        assert!(
            excluded.contains(&name.to_owned()),
            "{name} is not excluded: {excluded:?}"
        );
    }
}

/// QA r145 EEC O2 (user decision 2026-12-11): `resume_session` and `restart_self` always fail in
/// a child, so a real child session does not activate them.
#[tokio::test]
async fn child_session_active_tools_exclude_resume_session_and_restart_self() {
    let env = test_env().await;
    let self_restart = InlineExtension::Factory {
        extension_path: Some("<first-party:self-restart>".into()),
        factory: Arc::new(|pi| {
            let result = pi_coding_agent::bundled_extensions::self_restart::self_restart_extension(pi);
            Box::pin(async move { result })
        }),
    };
    let child_session = Arc::new(Mutex::new(None));
    let recorded = Arc::clone(&child_session);
    let mut options = child_options(
        &env,
        Arc::new(Captured::default()),
        Some(ChildExtensionFactories::Static(vec![self_restart])),
        None,
    );
    options.create_session = Arc::new(move |options| {
        let recorded = Arc::clone(&recorded);
        Box::pin(async move {
            let session = create_agent_session(options)
                .await
                .map_err(|error| error.message)?
                .session;
            *recorded.lock().unwrap() = Some(session.clone());
            Ok(Arc::new(AgentSessionChildSession::new(session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let mut agent = child_agent(&env, "agent_child", "Worker");
    agent.agent_type = "worker".into();
    factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Run"))
        .await
        .expect("child session");

    let session = child_session.lock().unwrap().clone().expect("real child session");
    let extension_tool = session.extension_runner().get_tool_definition("restart_self");
    assert!(extension_tool.is_some(), "the self-restart extension did not load");
    let all_tools: Vec<String> = session.get_all_tools().into_iter().map(|tool| tool.name).collect();
    let active = session.get_active_tool_names();
    assert!(active.contains(&"read".to_owned()), "{active:?}");
    for name in ["resume_session", "restart_self"] {
        assert!(
            !all_tools.contains(&name.to_owned()),
            "{name} is registered in a child: {all_tools:?}"
        );
        assert!(
            !active.contains(&name.to_owned()),
            "{name} is active in a child: {active:?}"
        );
    }
}

/// The skill list is a large part of each request, and explore agents almost never open a skill.
#[tokio::test]
async fn only_explore_agents_start_without_the_skill_list() {
    let env = test_env().await;
    let skill_dir = std::path::Path::new(&env.agent_dir).join("skills/sample-skill");
    std::fs::create_dir_all(&skill_dir).expect("skill directory");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: sample-skill\ndescription: A sample.\n---\nText",
    )
    .expect("skill");
    for (agent_type, lists_skill) in [("explore", false), ("worker", true)] {
        let prompt = Arc::new(Mutex::new(JsString::default()));
        let recorded = Arc::clone(&prompt);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        options.create_session = Arc::new(move |options| {
            let recorded = Arc::clone(&recorded);
            Box::pin(async move {
                let session = create_agent_session(options)
                    .await
                    .map_err(|error| error.message)?
                    .session;
                *recorded.lock().unwrap() = session.system_prompt();
                Ok(Arc::new(AgentSessionChildSession::new(session)) as Arc<dyn UnboundChildAgentSession>)
            })
        });
        let mut agent = child_agent(&env, &format!("agent_{agent_type}"), "Child");
        agent.agent_type = agent_type.into();
        create_production_child_agent_session_factory(options)
            .call(child_input(&env, agent, SpawnContext::Fresh, "Run"))
            .await
            .expect("child session");
        let prompt = prompt.lock().unwrap().clone();
        assert!(!prompt.is_empty(), "{agent_type}");
        assert_eq!(prompt.contains("sample-skill"), lists_skill, "{agent_type}");
    }
}

/// From 2026-12-16 most audits only forwarded the report of a nested child that could not measure.
/// Most explore agents gave their whole task to a second explore agent.
#[tokio::test]
async fn the_periodic_audit_and_explore_agents_cannot_delegate() {
    let env = test_env().await;
    for (name, agent_type, can_spawn) in [
        ("periodic-checks-audit", "worker", false),
        ("Search", "explore", false),
        ("Worker", "worker", true),
    ] {
        let excluded = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&excluded);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        let create_session = Arc::clone(&options.create_session);
        options.create_session = Arc::new(move |options| {
            *recorded.lock().unwrap() = options.exclude_tools.clone().unwrap_or_default();
            create_session(options)
        });
        let mut agent = child_agent(&env, "agent_child", name);
        agent.agent_type = agent_type.into();
        create_production_child_agent_session_factory(options)
            .call(child_input(&env, agent, SpawnContext::Fresh, "Run"))
            .await
            .expect("child session");
        let excluded = excluded.lock().unwrap().clone();
        assert_eq!(
            !excluded.contains(&"spawn_agent".to_owned()),
            can_spawn,
            "{name}: {excluded:?}"
        );
    }
}

/// Provider-hosted search was in every request, whatever a profile's tool list said.
#[tokio::test]
async fn an_explore_consultation_keeps_web_search_with_a_configured_tool_list() {
    let env = test_env_with_settings(Some(json!({"agents": {"explore": {"tools": ["read", "bash"]}}}))).await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "consultation", "Consultation");
    agent.agent_type = "explore".into();
    pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut agent);
    factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Read"))
        .await
        .expect("consultation session");
    let options = captured.options.lock().expect("options").take().expect("options");
    assert_eq!(options.tools.expect("tools"), ["read", "web_search"]);
}

#[tokio::test]
async fn explore_consultation_rejects_forced_write_and_process_tools() {
    let settings = json!({
        "agents": {
            "explore": {
                "model": "faux/faux-1",
                "thinkingLevel": "off",
                "tools": ["read", "grep", "write", "edit", "bash", "pyrun_eval", "spawn_agent"]
            }
        }
    });
    let (env, faux) = test_env_with_faux(faux(), Some(settings)).await;
    let prompts_dir = std::path::Path::new(&env.agent_dir).join("prompts");
    std::fs::create_dir_all(&prompts_dir).expect("prompt directory");
    std::fs::write(
        prompts_dir.join("consult.md"),
        "---\ndescription: Expand only when requested\n---\nCONSULTATION_TEMPLATE_EXPANDED",
    )
    .expect("prompt template");
    let source_path = std::path::Path::new(&env.cwd).join("consultation-source.txt");
    let write_path = std::path::Path::new(&env.cwd).join("consultation-write-must-not-exist.txt");
    std::fs::write(&source_path, "CONSULTATION_SOURCE_41b9").expect("source file");
    let source_path = source_path.to_string_lossy().to_string();
    let write_path = write_path.to_string_lossy().to_string();
    let arguments = |value: Value| value.as_object().expect("tool arguments").clone();
    faux.set_responses(vec![
        faux_assistant_message(
            vec![
                faux_tool_call("read", arguments(json!({"path": source_path})), None),
                faux_tool_call(
                    "grep",
                    arguments(json!({"pattern": "CONSULTATION_SOURCE_41b9", "path": source_path})),
                    None,
                ),
                faux_tool_call("write", arguments(json!({"path": write_path, "content": "forbidden"})), None),
                faux_tool_call("edit", arguments(json!({"path": source_path, "oldText": "CONSULTATION_SOURCE_41b9", "newText": "forbidden"})), None),
                faux_tool_call("bash", arguments(json!({"command": format!("touch {write_path}")})), None),
                faux_tool_call(
                    "pyrun_eval",
                    arguments(json!({"code": format!("from pathlib import Path; Path({write_path:?}).write_text('forbidden')")})),
                    None,
                ),
                faux_tool_call("spawn_agent", arguments(json!({"agentType": "explore", "prompt": "recursive"})), None),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("Consultation complete.", FauxAssistantMessageOptions::default()).into(),
    ]);

    let captured = Arc::new(Captured::default());
    let mut options = child_options(&env, captured, None, None);
    options.create_session = Arc::new(|options| {
        Box::pin(async move {
            let result = create_agent_session(options).await.map_err(|error| error.message)?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let mut agent = child_agent(&env, "consultation", "Consultation");
    agent.agent_type = "explore".into();
    pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut agent);
    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Read the source."))
        .await
        .expect("consultation session");
    child
        .prompt("/consult".into(), false)
        .await
        .expect("consultation prompt");

    let messages = child.messages();
    assert_consultation_prompt(&messages);

    assert_consultation_tool_permissions(messages);
    assert!(!std::path::Path::new(&write_path).exists());
    assert_eq!(
        std::fs::read_to_string(&source_path).expect("source remains readable"),
        "CONSULTATION_SOURCE_41b9"
    );
    assert_eq!(faux.get_pending_response_count(), 0);
}

#[tokio::test]
async fn attached_session_opens_the_transcript_with_child_settings() {
    let env = test_env().await;
    let target_dir = env._dir.path().join("target").display().to_string();
    std::fs::create_dir_all(&target_dir).expect("target dir");
    let target_session_dir = env._dir.path().join("target-sessions").display().to_string();
    let mut target = SessionManager::create(
        &JsString::from(&target_dir),
        Some(&JsString::from(target_session_dir)),
        None,
    )
    .expect("target session");
    target
        .append_message(user_message(JsString::from("existing")))
        .expect("append target");
    target.persist_for_recovery().expect("persist target");
    let target_path = target.get_session_file().expect("target file").to_owned();
    let target_id = target.get_session_id().to_owned();
    let parent_session_file = lock_session_manager(&env.session_manager).get_session_file().cloned();
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "attached done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let mut agent = child_agent(&env, "agent_attached", "Attached");
    agent.cwd = target_dir.into();
    agent.permission.policy = "never".to_owned().into();
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: target_id.clone(),
        path: Some(target_path.clone()),
        host: None,
    });

    let child = factory
        .call(AttachedSessionDispatchInput {
            recover_foreground: false,
            active_tool_call_id: None,
            agent,
            ctx: env.session.extension_runner().create_context(),
            prompt: "resume".to_owned().into(),
            signal: None,
            session_path: target_path.clone(),
        })
        .await
        .expect("attached session");
    child.prompt("continue".to_owned().into(), true).await.expect("prompt");

    let options = captured.options.lock().expect("options").take().expect("options");
    let manager = captured_session_manager(&captured);
    assert_eq!(lock_session_manager(&manager).get_session_id(), &target_id);
    assert_eq!(
        session_texts(&manager),
        vec!["existing".to_owned(), "continue".to_owned(), "attached done".to_owned()]
    );
    let event = options.session_start_event.clone().expect("session start event");
    assert_eq!(event.reason, SessionStartReason::Resume);
    assert_eq!(event.previous_session_file, parent_session_file);
    assert!(
        options.settings_manager.is_some(),
        "frozen factory supplies child settings to session construction"
    );
    let control_db = lock_session_manager(&manager).get_metadata_control_db_path().cloned();
    assert_eq!(control_db, Some(JsString::from(&env.control_db)));
}

#[tokio::test]
async fn attached_session_rejects_missing_paths_and_session_mismatches() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "attached done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let input = |session_path: &str, agent: AgentSnapshot| AttachedSessionDispatchInput {
        recover_foreground: false,
        active_tool_call_id: None,
        agent,
        ctx: env.session.extension_runner().create_context(),
        prompt: "resume".to_owned().into(),
        signal: None,
        session_path: session_path.to_owned().into(),
    };

    let error = factory
        .call(input("", child_agent(&env, "agent_attached", "Attached")))
        .await
        .err()
        .expect("empty path");
    assert_eq!(error, "Cannot resume attached session without a session path");

    let missing = env._dir.path().join("missing.jsonl").display().to_string();
    let error = factory
        .call(input(&missing, child_agent(&env, "agent_attached", "Attached")))
        .await
        .err()
        .expect("missing path");
    assert_eq!(error, format!("Child agent transcript does not exist: {missing}"));

    let target_dir = env._dir.path().join("target").display().to_string();
    std::fs::create_dir_all(&target_dir).expect("target dir");
    let target_session_dir = env._dir.path().join("target-sessions").display().to_string();
    let mut target = SessionManager::create(
        &JsString::from(&target_dir),
        Some(&JsString::from(target_session_dir)),
        None,
    )
    .expect("target session");
    target
        .append_message(user_message(JsString::from("existing")))
        .expect("append target");
    target.persist_for_recovery().expect("persist target");
    let target_path = target.get_session_file().expect("target file").to_owned();
    let target_id = target.get_session_id().to_owned();
    let mut agent = child_agent(&env, "agent_attached", "Attached");
    agent.cwd = target_dir.into();
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: "different-session".to_owned().into(),
        path: Some(target_path.clone()),
        host: None,
    });
    let error = factory
        .call(input(&target_path.to_utf8().expect("utf-8 test path"), agent))
        .await
        .err()
        .expect("mismatch");
    assert_eq!(
        error,
        JsString::join(
            [
                JsString::from("Child agent transcript session mismatch: expected different-session, found "),
                target_id
            ],
            ""
        )
    );
    assert_eq!(*captured.calls.lock().expect("calls"), 0);
}

#[tokio::test]
async fn attached_factory_restores_archived_transcript_before_opening() {
    use pi_coding_agent::core::session_archive_storage::archive_session_file;
    let env = test_env().await;
    let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
    target
        .append_message(user_message("archived conversation".into()))
        .unwrap();
    target.persist_for_recovery().unwrap();
    let original = target.get_session_file().cloned().unwrap();
    let archived = archive_session_file(&original).unwrap();
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let child = factory
        .call(AttachedSessionDispatchInput {
            recover_foreground: false,
            active_tool_call_id: None,
            agent: child_agent(&env, "restored", "worker"),
            ctx: env.session.extension_runner().create_context(),
            prompt: "resume".into(),
            signal: None,
            session_path: archived.clone(),
        })
        .await
        .unwrap();
    assert_eq!(child.transcript().unwrap().path, Some(original.clone()));
    assert!(std::path::Path::new(&original.to_utf8().unwrap()).exists());
    assert!(!std::path::Path::new(&archived.to_utf8().unwrap()).exists());
    assert_eq!(
        session_texts(&captured_session_manager(&captured)),
        vec![JsString::from("archived conversation")]
    );
}

#[tokio::test]
async fn attach_path_uses_control_metadata_restores_archive_and_keeps_on_request_policy() {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::{
        MultiAgentExtensionOptions, create_multi_agent_pi_request_handler,
    };
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    for archived in [false, true] {
        let env = test_env_with_settings(Some(json!({"approvalPolicy":"never"}))).await;
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        lock_session_manager(&env.session_manager)
            .persist_for_recovery()
            .unwrap();
        store.set_persistence_session_manager(Some(&*lock_session_manager(&env.session_manager)));
        let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
        target
            .set_metadata_control_db_path(Some(&env.control_db.clone().into()), Default::default())
            .unwrap();
        target.persist_for_recovery().unwrap();
        target.set_session_name(Some(&"Metadata 🦀".into()), None).unwrap();
        let path = target.get_session_file().cloned().unwrap();
        assert_eq!(
            pi_coding_agent::core::session_control_db::read_session_metadata(&env.control_db, &path)
                .unwrap()
                .unwrap()
                .name,
            Some("Metadata 🦀".into())
        );
        let input = if archived {
            archive_persisted_session(&env.control_db.clone().into(), &path).unwrap()
        } else {
            path.clone()
        };
        let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
            store: Some(store),
            ..Default::default()
        });
        let details = handler
            .handle(
                &json!({"method":"agents.attachSession","params":{"path":input}}),
                &env.session.extension_runner().create_context(),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(details["agent"]["displayName"], json!("Metadata 🦀"));
        assert_eq!(details["agent"]["permission"]["policy"], json!("on-request"));
        assert_eq!(details["agent"]["transcript"]["path"], json!(path));
    }
}
