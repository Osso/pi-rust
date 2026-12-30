use super::*;

#[tokio::test]
async fn production_bound_child_exposes_the_live_model_and_effort_surface() {
    let env = test_env().await;
    let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
    options.create_session = Arc::new(|mut options| {
        options.resource_loader = Some(StaticResourceLoader::new());
        Box::pin(async move {
            let created = create_agent_session(options).await.map_err(|error| error.message)?;
            Ok(Arc::new(
                pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession::new(
                    created.session,
                ),
            ) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let child = factory
        .call(child_input(
            &env,
            child_agent(&env, "child", "worker"),
            SpawnContext::Fresh,
            "task",
        ))
        .await
        .unwrap();
    let target = child
        .session_mutation_target()
        .expect("bound child must retain the live mutation surface");
    assert_eq!(target.model().unwrap().id, "faux-1");
    target
        .set_thinking_level(pi_agent_core::harness::ThinkingLevel::High)
        .unwrap();
    assert_eq!(target.thinking_level(), pi_agent_core::harness::ThinkingLevel::High);
    assert!(target.model_registry().find("faux", "faux-1").is_some());
    assert!(
        target
            .cycle_model(pi_coding_agent::core::agent_session::CycleDirection::Forward)
            .await
            .unwrap()
            .is_none()
    );
    child.dispose().await.unwrap();
}

#[tokio::test]
async fn child_factory_repin_rejects_unavailable_recorded_attached_model() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "attached", "saved session");
    agent.origin = Some(pi_coding_agent::core::multi_agent_store::AgentOrigin::Attached);
    agent.model = Some(AgentModel {
        provider_id: "faux".to_owned(),
        model_id: "retired-model".to_owned(),
        thinking_level: Some("high".to_owned()),
    });

    let result = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "resume saved work"))
        .await;

    assert_eq!(
        result.err(),
        Some("Recorded session model is unavailable: faux/retired-model".into())
    );
    assert_eq!(*captured.calls.lock().expect("factory calls"), 0);
}

#[tokio::test]
async fn child_factory_repin_uses_parent_project_trust_for_same_cwd() {
    let env = test_env().await;
    let rules_dir = std::path::Path::new(&env.cwd).join(".pi/rules");
    std::fs::create_dir_all(&rules_dir).expect("project rules directory");
    std::fs::write(rules_dir.join("trust-probe.md"), "CHILD_TRUST_PROBE").expect("project rule");

    for parent_trusted in [false, true] {
        env.session
            .settings_manager_handle()
            .lock()
            .expect("parent settings")
            .set_project_trusted(parent_trusted);
        let system_prompt = Arc::new(Mutex::new(None));
        let observed_prompt = Arc::clone(&system_prompt);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        options.create_session = Arc::new(move |options| {
            let observed_prompt = Arc::clone(&observed_prompt);
            Box::pin(async move {
                let result = create_agent_session(options).await.map_err(|error| error.message)?;
                *observed_prompt.lock().expect("child prompt") = Some(result.session.system_prompt());
                Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
            })
        });
        let factory = create_production_child_agent_session_factory(options);
        let child = factory
            .call(child_input(
                &env,
                child_agent(&env, "trust-child", "trust probe"),
                SpawnContext::Fresh,
                "check project trust",
            ))
            .await
            .expect("build trusted child");
        let prompt = system_prompt
            .lock()
            .expect("captured prompt")
            .clone()
            .expect("system prompt");
        assert_eq!(prompt.contains("CHILD_TRUST_PROBE"), parent_trusted);
        child.dispose().await.expect("dispose child");
    }
}

#[tokio::test]
async fn child_factory_repin_uses_stored_and_default_project_trust_for_other_cwds() {
    let env = test_env().await;
    let parent_dir = std::path::Path::new(&env.cwd).parent().expect("test parent directory");
    let agent_dir = JsString::from(&env.agent_dir);
    let trust_store = pi_coding_agent::core::trust_manager::ProjectTrustStore::new(&agent_dir).expect("trust store");
    let cases = [
        (
            "stored-trusted",
            Some(pi_coding_agent::core::trust_manager::ProjectTrustDecision::Trusted),
            false,
            true,
        ),
        (
            "stored-untrusted",
            Some(pi_coding_agent::core::trust_manager::ProjectTrustDecision::Untrusted),
            false,
            false,
        ),
        ("unknown-with-rules", None, true, false),
        ("unknown-without-rules", None, false, true),
    ];

    for (name, decision, has_rules, expected_trust) in cases {
        let child_cwd = parent_dir.join(name);
        std::fs::create_dir_all(&child_cwd).expect("child cwd");
        let child_cwd = child_cwd.display().to_string();
        if let Some(decision) = decision {
            trust_store
                .set(&JsString::from(&child_cwd), decision)
                .expect("stored trust decision");
        }
        if has_rules {
            let rules_dir = std::path::Path::new(&child_cwd).join(".pi/rules");
            std::fs::create_dir_all(&rules_dir).expect("child project rules");
            std::fs::write(rules_dir.join("trust-probe.md"), "CHILD_TRUST_PROBE").expect("child rule");
        }

        let observed_trust = Arc::new(Mutex::new(None));
        let captured_trust = Arc::clone(&observed_trust);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        options.create_session = Arc::new(move |options| {
            let trust = options
                .settings_manager
                .as_ref()
                .map(|settings| settings.lock().expect("child settings").is_project_trusted());
            *captured_trust.lock().expect("observed project trust") = trust;
            Box::pin(async move {
                let result = create_agent_session(options).await.map_err(|error| error.message)?;
                Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
            })
        });
        let factory = create_production_child_agent_session_factory(options);
        let mut agent = child_agent(&env, "trust-child", "trust probe");
        agent.cwd = child_cwd.into();
        let child = factory
            .call(child_input(&env, agent, SpawnContext::Fresh, "check project trust"))
            .await
            .expect("build child with resolved project trust");

        assert_eq!(
            *observed_trust.lock().expect("observed project trust"),
            Some(expected_trust)
        );
        child.dispose().await.expect("dispose child");
    }
}

#[tokio::test]
async fn child_end_turn_requires_a_current_task_report_then_uses_the_core_tool() {
    let env = test_env().await;
    let definition = create_child_end_turn_tool_definition();
    let context = env.session.extension_runner().create_context();
    assert!(definition.description.contains(CHILD_REPORT_GUIDELINE));
    assert_eq!(
        definition
            .prompt_guidelines
            .as_ref()
            .and_then(|guidelines| guidelines.last()),
        Some(&JsString::from(CHILD_REPORT_GUIDELINE))
    );

    let no_prompt = (definition.execute)(
        "end-without-prompt".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(no_prompt.message, MISSING_CHILD_REPORT_ERROR);

    append_user(&env.session_manager, "Previous task");
    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message("Old report"))))
        .unwrap();
    append_user(&env.session_manager, "Current task");
    let rejected = (definition.execute)(
        "end-without-report".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(rejected.message, MISSING_CHILD_REPORT_ERROR);

    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message("Current report"))))
        .unwrap();
    let completed = (definition.execute)(
        "end-with-report".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    assert_eq!(completed.terminate, Some(true));
}

#[tokio::test]
async fn child_end_turn_accepts_successful_parent_delivery_without_assistant_text() {
    let env = test_env().await;
    let foreman =
        pi_coding_agent::bundled_extensions::agents_core::child_report::create_foreman_end_turn_tool_definition();
    append_user(&env.session_manager, "Current task");
    let rejected = (foreman.execute)(
        "idle".into(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(env.session.extension_runner().create_context()),
    )
    .await
    .unwrap_err();
    assert!(rejected.message.contains("contact_parent"));

    append_parent_report(&env);
    for definition in [create_child_end_turn_tool_definition(), foreman.clone()] {
        let completed = (definition.execute)(
            "end-after-parent-report".to_owned(),
            json!({"reason":"Done"}),
            None,
            None,
            Some(env.session.extension_runner().create_context()),
        )
        .await
        .expect("a successful contact_parent report is sufficient for a child");
        assert_eq!(completed.terminate, Some(true));
    }
    assert_previous_report_is_stale(&env, foreman).await;
}

fn append_parent_report(env: &TestEnv) {
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    let arguments = json!({"body":"Current child report"})
        .as_object()
        .expect("tool call arguments")
        .clone();
    assistant
        .content
        .push(pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "parent-report",
            "contact_parent",
            arguments,
        )));
    assistant.stop_reason = StopReason::ToolUse;
    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("append parent report call");
    let result: AgentMessage = pi_js_compat::js_json::from_value(&json!({
        "role":"toolResult",
        "toolCallId":"parent-report",
        "toolName":"contact_parent",
        "content":[{"type":"text","text":"Contacted parent."}],
        "details":{"message":{"id":"message-1","status":"pending"}},
        "isError":false,
        "timestamp":3
    }))
    .expect("parent delivery result");
    lock_session_manager(&env.session_manager)
        .append_message(result)
        .expect("append parent delivery result");
}

fn append_work(env: &TestEnv) {
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    let arguments = json!({"command":"true"}).as_object().unwrap().clone();
    let call = pi_ai::types::ToolCall::new("more-work", "bash", arguments);
    assistant.content.push(pi_ai::types::AssistantContent::ToolCall(call));
    assistant.stop_reason = StopReason::ToolUse;
    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
}

async fn assert_previous_report_is_stale(
    env: &TestEnv,
    foreman: pi_coding_agent::core::extensions::types::ToolDefinition,
) {
    let result = json::from_value(&json!({
        "role":"toolResult", "toolCallId":"end-after-parent-report", "toolName":"end_turn",
        "content":[{"type":"text","text":"Turn ended"}], "isError":false, "timestamp":4
    }))
    .unwrap();
    lock_session_manager(&env.session_manager)
        .append_message(result)
        .unwrap();
    // Live loop 2026-12-15: contact_parent + end_turn in one batch does not stop the loop; the
    // model narrates and calls end_turn again. Narration alone must not demand a new report.
    append_assistant(&env.session_manager, "Waiting for results.");
    let narrated = (foreman.execute)(
        "idle-narrated".into(),
        json!({"reason":"Waiting"}),
        None,
        None,
        Some(env.session.extension_runner().create_context()),
    )
    .await
    .expect("narration after a reported end_turn may wait without another report");
    assert_eq!(narrated.terminate, Some(true));
    append_work(env);
    let error = (foreman.execute)(
        "idle-again".into(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(env.session.extension_runner().create_context()),
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("contact_parent"));
}

#[tokio::test]
async fn spawned_and_attached_children_register_parent_history_search() {
    for attached in [false, true] {
        for agent_type in ["explore", "browser"] {
            let env = test_env().await;
            append_user(&env.session_manager, "parent");
            lock_session_manager(&env.session_manager)
                .persist_for_recovery()
                .expect("persist parent session");
            let session_path = lock_session_manager(&env.session_manager)
                .get_session_file()
                .cloned()
                .expect("parent transcript path");
            let captured = Arc::new(Captured::default());
            let mut agent = child_agent(&env, agent_type, "worker");
            agent.agent_type = agent_type.into();

            let skills = std::path::Path::new(&env.agent_dir).join("skills");
            let root = JsString::from(skills.display().to_string());
            if attached {
                create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
                    agent_dir: Some(env.agent_dir.clone().into()),
                    browser_agent_config_root: Some(root),
                    create_session: create_child_session(Arc::clone(&captured), "done"),
                    extension_factories: None,
                    multi_agent_store: None,
                    session_dir: None,
                })
                .call(AttachedSessionDispatchInput {
                    recover_foreground: false,
                    active_tool_call_id: None,
                    agent,
                    ctx: env.session.extension_runner().create_context(),
                    prompt: "task".into(),
                    signal: None,
                    session_path,
                })
                .await
                .expect("attach child session");
            } else {
                let mut options = child_options(&env, Arc::clone(&captured), None, None);
                options.browser_agent_config_root = Some(root);
                create_production_child_agent_session_factory(options)
                    .call(child_input(&env, agent, SpawnContext::Fresh, "task"))
                    .await
                    .expect("spawn child session");
            }

            let options = captured.options.lock().unwrap().take().expect("child options");
            let names = options
                .custom_tool_definitions
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>();
            assert!(
                names.contains(&"search_parent_session_history".into()),
                "{attached}, {agent_type}: {names:?}"
            );
            if agent_type == "browser" {
                let read = options
                    .custom_tool_definitions
                    .iter()
                    .find(|tool| tool.name == "read")
                    .unwrap();
                let skill = skills.join("browser-cli/SKILL.md");
                std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
                std::fs::write(&skill, "Browser instructions").unwrap();
                let read_path = |path: &std::path::Path| {
                    (read.execute)(
                        "browser-read".into(),
                        json!({"path":path}),
                        None,
                        None,
                        Some(env.session.extension_runner().create_context()),
                    )
                };
                read_path(&skill).await.expect("mounted skill is readable");
                let denied = read_path(std::path::Path::new(&env.agent_dir)).await.unwrap_err();
                assert!(denied.message.contains("outside allowed roots"));
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn fresh_spawn_does_not_copy_the_parent_branch() {
    if crate::peak_memory::run_isolated() {
        return;
    }
    let env = test_env().await;
    for _ in 0..8 {
        let data = Value::String(JsString::from_utf16(vec![120; 1024 * 1024]));
        lock_session_manager(&env.session_manager)
            .append_custom_entry(&"parent-only".into(), Some(data))
            .unwrap();
    }
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, captured.clone(), None, None));
    let mut input = child_input(
        &env,
        child_agent(&env, "fresh", "Reader"),
        SpawnContext::Fresh,
        "Inspect labels",
    );
    input.active_tool_call_id = Some("fresh-call".to_owned());
    let measure = crate::peak_memory::measure_growth_kib();
    let child = factory.call(input).await.unwrap();
    let growth = measure();
    child.prompt("Inspect labels".into(), true).await.unwrap();
    assert_eq!(
        session_texts(&captured_session_manager(&captured)),
        [JsString::from("Inspect labels"), JsString::from("fresh child done")]
    );
    child.dispose().await.unwrap();
    eprintln!("fresh spawn peak growth: {growth} KiB");
    assert!(growth < 8192, "fresh spawn copied the parent transcript: {growth} KiB");
}

#[tokio::test]
async fn fresh_child_gets_its_own_session_with_only_the_assignment() {
    let env = test_env().await;
    append_user(&env.session_manager, "Parent-only context marker");
    append_assistant(&env.session_manager, "Parent-only assistant marker");
    let parent_messages_before = session_texts(&env.session_manager);
    let parent_session_id = lock_session_manager(&env.session_manager).get_session_id().to_owned();
    let parent_session_file = lock_session_manager(&env.session_manager).get_session_file().cloned();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(
        &env,
        Arc::clone(&captured),
        None,
        Some(Arc::clone(&store)),
    ));
    let agent = child_agent(&env, "agent_child", "Explorer");

    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Handle isolated task"))
        .await
        .expect("child session");
    child
        .prompt("Handle isolated task".to_owned().into(), true)
        .await
        .expect("prompt");

    {
        let captured_options = captured.options.lock().expect("options");
        let options = captured_options.as_ref().expect("options");
        assert_eq!(options.cwd.clone(), Some(JsString::from(&env.cwd)));
        assert_eq!(options.agent_dir.clone(), Some(JsString::from(&env.agent_dir)));
        assert_eq!(
            options.multi_agent_agent_id.clone(),
            Some(JsString::from("agent_child"))
        );
        assert_eq!(
            options.multi_agent_parent_session_id.clone(),
            Some(parent_session_id.clone())
        );
        assert!(options.multi_agent_requires_agent_id);
        assert_eq!(options.multi_agent_runtime_role, Some(MultiAgentRuntimeRole::Child));
        assert!(options.multi_agent_store.is_some());
        assert_eq!(
            options.exclude_tools.clone().expect("exclude tools"),
            vec![
                "agent_viewer",
                "answer_question",
                "answer_user_question",
                "attach_session_agent",
                "close_agent",
                "set_agent_model",
                "rename_agent",
                "steer_agent",
                "manage_questions",
                "ask_supervisor",
                "manage_goal",
                "change_working_directory",
                "set_session_name",
                "restart_self",
                "resume_session",
                "loop",
                "channel_post",
                "spawn_agent",
            ]
        );
        assert_eq!(
            options.thinking_level,
            Some(pi_agent_core::harness::ThinkingLevel::High)
        );
        assert_eq!(options.model.as_ref().map(|model| model.id.as_str()), Some("faux-1"));
        let event = options.session_start_event.clone().expect("session start event");
        assert_eq!(event.reason, SessionStartReason::Fork);
        assert_eq!(event.previous_session_file, parent_session_file);
    }

    let child_manager = captured_session_manager(&captured);
    assert_eq!(
        session_texts(&child_manager),
        vec!["Handle isolated task".to_owned(), "fresh child done".to_owned()]
    );
    let child_id = lock_session_manager(&child_manager).get_session_id().to_owned();
    let child_file = lock_session_manager(&child_manager).get_session_file().cloned();
    assert_ne!(child_id, parent_session_id);
    assert_ne!(child_file, parent_session_file);
    assert_eq!(session_texts(&env.session_manager), parent_messages_before);
    assert_eq!(*captured.calls.lock().expect("calls"), 1);
}

/// Claude through `openai-responses`, 2026-12-22: the report before end_turn arrived as a reasoning
/// item. With a little visible text in the same reply, end_turn passed and the parent got only that.
#[test]
fn a_child_report_includes_narration_from_a_responses_reasoning_item() {
    use pi_ai::types::AssistantContent;
    use pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text;
    let reasoning = |text: &str, encrypted: &str| {
        let item = serde_json::json!({"type":"reasoning","id":"rs_1","encrypted_content":encrypted,
            "summary":[{"type":"summary_text","text":text}]});
        let mut thinking = pi_ai::types::ThinkingContent::new(text);
        thinking.thinking_signature = Some(item.to_string());
        AssistantContent::Thinking(thinking)
    };
    let report = |content| {
        let reply = faux_assistant_message(content, FauxAssistantMessageOptions::default());
        read_current_child_assistant_text(&[Arc::new(AgentMessage::Assistant(Box::new(reply)))], &[])
    };
    let narration = reasoning("Finding: the retry never stops.", "CAQSEwoRCBIYAjgBQgluYXJyYXRpb24=");
    let claude_thinking = reasoning("private Claude", "CAQSEgoQCBIYAjgBQgh0aGlua2luZw==");
    let gpt_reasoning = reasoning("private GPT", "gAAAAABpSUmZ_encrypted-by-openai==");

    let short_text = AssistantContent::Text(pi_ai::types::TextContent::new("Review done."));
    let content = vec![claude_thinking.clone(), gpt_reasoning.clone(), short_text, narration];
    assert_eq!(
        report(content).unwrap(),
        Some("Review done.\nFinding: the retry never stops.".into())
    );
    assert_eq!(
        report(vec![claude_thinking, gpt_reasoning]).unwrap_err(),
        JsString::from(MISSING_CHILD_RESPONSE_ERROR)
    );
}

#[tokio::test]
async fn inherited_child_forks_the_parent_prefix() {
    let env = test_env().await;
    append_user(&env.session_manager, "Inherited parent context marker");
    append_assistant(&env.session_manager, "Inherited parent assistant marker");
    let parent_messages_before = session_texts(&env.session_manager);
    let parent_session_file = lock_session_manager(&env.session_manager)
        .get_session_file()
        .cloned()
        .expect("persisted parent");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let agent = child_agent(&env, "agent_child", "Explorer");

    let child = factory
        .call(child_input(
            &env,
            agent,
            SpawnContext::Inherit,
            "Continue integrated task",
        ))
        .await
        .expect("child session");
    let previous_messages = child.messages();
    assert_eq!(
        pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text(
            &child.messages(),
            &previous_messages
        )
        .unwrap_err(),
        JsString::from(MISSING_CHILD_RESPONSE_ERROR)
    );
    child
        .prompt("Continue integrated task".to_owned().into(), true)
        .await
        .expect("prompt");
    assert_eq!(
        pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text(
            &child.messages(),
            &previous_messages
        )
        .unwrap(),
        Some("fresh child done".into())
    );

    let child_manager = captured_session_manager(&captured);
    assert_eq!(
        session_texts(&child_manager),
        vec![
            "Inherited parent context marker".to_owned(),
            "Inherited parent assistant marker".to_owned(),
            "Continue integrated task".to_owned(),
            "fresh child done".to_owned(),
        ]
    );
    let parent_header = {
        let manager = lock_session_manager(&child_manager);
        manager.get_header().and_then(|header| header.parent_session().cloned())
    };
    assert_eq!(parent_header, Some(parent_session_file));
    assert_ne!(
        lock_session_manager(&child_manager).get_session_id(),
        lock_session_manager(&env.session_manager).get_session_id()
    );
    assert_eq!(session_texts(&env.session_manager), parent_messages_before);
}

#[tokio::test]
async fn inherited_child_copies_only_the_active_tool_call_branch() {
    let env = test_env().await;
    append_user(&env.session_manager, "Shared branch prefix");
    let active_leaf = lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message(
            "Active branch response",
        ))))
        .expect("active leaf");
    lock_session_manager(&env.session_manager)
        .branch(&active_leaf)
        .expect("branch active");
    append_user(&env.session_manager, "Later branch only");
    append_assistant(&env.session_manager, "Later branch response");
    lock_session_manager(&env.session_manager)
        .branch(&active_leaf)
        .expect("branch back");
    let tool_entry = lock_session_manager(&env.session_manager)
        .append_message(assistant_with_tool_call("spawn_agent", "spawn_agent-call"))
        .expect("tool call entry");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let agent = child_agent(&env, "agent_child", "Explorer");
    let mut input = child_input(&env, agent, SpawnContext::Inherit, "Continue active branch");
    input.active_tool_call_id = Some("spawn_agent-call".to_owned());

    let child = factory.call(input).await.expect("child session");
    child
        .prompt("Continue active branch".to_owned().into(), true)
        .await
        .expect("prompt");

    let child_manager = captured_session_manager(&captured);
    let texts = session_texts(&child_manager);
    assert_eq!(
        texts,
        vec![
            "Shared branch prefix".to_owned(),
            "Active branch response".to_owned(),
            "Continue active branch".to_owned(),
            "fresh child done".to_owned(),
        ]
    );
    assert!(!texts.contains(&JsString::from("Later branch only")));
    let branch = lock_session_manager(&child_manager).get_branch(None);
    assert!(
        branch.iter().all(|entry| entry.id() != Some(&tool_entry)),
        "active spawn call must not be copied"
    );
}

#[tokio::test]
async fn inherited_child_rejects_an_unpersisted_parent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().display().to_string();
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(cwd.clone().into()),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("in-memory")),
        control_db_path: Some(dir.path().join("control.db").display().to_string().into()),
        ..Default::default()
    })
    .await
    .expect("parent session");
    let session_manager = result.session.session_manager_handle();
    let env = TestEnv {
        _dir: dir,
        cwd: cwd.clone(),
        agent_dir: cwd.clone(),
        control_db: String::new(),
        session: result.session,
        session_manager,
    };
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let error = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Inherit,
            "Continue integrated task",
        ))
        .await
        .err()
        .expect("unpersisted parent");
    assert_eq!(error, "Cannot inherit context from an unpersisted parent session");
    assert_eq!(*captured.calls.lock().expect("calls"), 0);
}

#[tokio::test]
async fn invalid_prompts_fail_before_session_creation() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));

    let empty = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            "   ",
        ))
        .await
        .err()
        .expect("empty prompt");
    assert_eq!(empty, "spawn_agent requires a non-empty prompt");

    let long = "x".repeat(10_001);
    let too_long = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            &long,
        ))
        .await
        .err()
        .expect("long prompt");
    assert_eq!(too_long, "spawn_agent prompt too long (10001 > 10000 UTF-16 units)");
    assert_eq!(*captured.calls.lock().expect("calls"), 0);

    let validation = validate_goal_objective("   ");
    assert_eq!(JsString::from(spawn_prompt_validation_message(&validation)), empty);
}

#[tokio::test]
async fn active_tool_call_identity_must_be_non_empty() {
    for context in [SpawnContext::Inherit, SpawnContext::Fresh] {
        let env = test_env().await;
        append_user(&env.session_manager, "parent");
        let captured = Arc::new(Captured::default());
        let factory =
            create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
        let mut input = child_input(&env, child_agent(&env, "agent_child", "Explorer"), context, "Continue");
        input.active_tool_call_id = Some("  ".to_owned());
        let error = factory.call(input).await.err().expect("blank tool call id");
        assert_eq!(
            error,
            "Cannot inherit context: active tool call identity must be non-empty"
        );
    }
}

#[tokio::test]
async fn inherited_child_rejects_an_active_tool_call_outside_the_parent_branch() {
    let env = test_env().await;
    append_user(&env.session_manager, "Parent prefix");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut input = child_input(
        &env,
        child_agent(&env, "agent_child", "Explorer"),
        SpawnContext::Inherit,
        "Continue",
    );
    input.active_tool_call_id = Some("missing-call".to_owned());
    let error = factory.call(input).await.err().expect("missing tool call");
    assert_eq!(
        error,
        "Cannot inherit context: active tool call missing-call is not in the parent branch"
    );
}
