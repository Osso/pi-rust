use super::*;

#[tokio::test]
async fn passes_through_oversized_tool_result_images_unchanged() {
    let fixture = fixture_with(
        Default::default(),
        vec![Arc::new(ScreenshotTool)],
        Some(vec!["screenshot".to_owned()]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "screenshot",
                serde_json::Map::new()
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("take a screenshot", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(tool_result_image(&fixture.session), oversized_png_base64());
}

#[tokio::test]
async fn keeps_oversized_tool_result_images_when_auto_resize_is_disabled() {
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("images"),
        JsValue::from(serde_json::json!({"autoResize": false})),
    );
    let fixture = fixture_with(
        settings,
        vec![Arc::new(ScreenshotTool)],
        Some(vec!["screenshot".to_owned()]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "screenshot",
                serde_json::Map::new()
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("take a screenshot", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(tool_result_image(&fixture.session), oversized_png_base64());
}

#[tokio::test]
async fn permission_prompt_tool_updates_input_before_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let approval = Arc::new(ApprovalPromptTool {
        name: "mcp__approval__prompt".to_owned(),
        calls: Arc::clone(&calls),
        response: json!({"behavior":"allow","updatedInput":{"text":"approved"}}),
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            approval,
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["approved".to_owned()]);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["tool_name"], JsValue::from(json!("echo")));
    assert_eq!(calls[0]["input"]["text"], JsValue::from(json!("original")));
}

/// Frozen tool approval passes `sendDesktopNotification` to the permission prompt handler.
#[test]
fn permission_prompt_sends_a_desktop_notification() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    let script = bin.join("notify-send");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$5\" >> \"$PI_NOTIFY_LOG\"\nprintf '42\\n'\n",
    )
    .expect("fake notify-send");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let log = directory.path().join("notify.log");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    env_probe::run_probe(
        "permission_prompt_notification_probe_child",
        &[("PATH", path.into()), ("PI_NOTIFY_LOG", log.clone().into_os_string())],
    );
    // notify-send runs detached from the prompt and can finish after the probe exits.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let titles = loop {
        let titles = std::fs::read_to_string(&log).unwrap_or_default();
        if titles.contains("Pi permission approval needed") || std::time::Instant::now() > deadline {
            break titles;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(titles.contains("Pi permission approval needed"), "{titles:?}");
}

#[tokio::test]
async fn discovers_single_permission_prompt_protocol_tool() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let approval = Arc::new(ApprovalPromptTool {
        name: "mcp__project-approval__approval_prompt".to_owned(),
        calls: Arc::clone(&calls),
        response: json!({"behavior":"allow","updatedInput":{"text":"hook-approved"}}),
    });
    let fixture = fixture_with(
        [("approvalPreset".into(), JsValue::from(json!("ask-me")))]
            .into_iter()
            .collect(),
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            approval,
        ],
        Some(vec![
            "echo".to_owned(),
            "mcp__project-approval__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["hook-approved".to_owned()]);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ambiguous_permission_prompt_tools_fall_back_to_native_approval() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let second_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with(
        [("approvalPreset".into(), JsValue::from(json!("ask-me")))]
            .into_iter()
            .collect(),
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__claude-bash-hook-approval__approval_prompt".to_owned(),
                calls: Arc::clone(&first_calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__other-approval__approval_prompt".to_owned(),
                calls: Arc::clone(&second_calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
        ],
        Some(vec![
            "echo".to_owned(),
            "mcp__claude-bash-hook-approval__approval_prompt".to_owned(),
            "mcp__other-approval__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    assert!(first_calls.lock().unwrap().is_empty());
    assert!(second_calls.lock().unwrap().is_empty());
    assert!(
        latest_tool_approval_error(&fixture.session)
            .contains("Tool call needs approval, but no one can approve it in this mode")
    );
}

#[tokio::test]
async fn denied_permission_prompt_blocks_tool_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&calls),
                response: json!({"behavior":"deny","message":"blocked by policy"}),
            }),
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    let blocked = fixture.session.messages().iter().any(|message| {
        match message {
        AgentMessage::ToolResult(result) => {
            result.is_error
                && result.content.iter().any(|block| {
                    matches!(block, pi_ai::types::TextOrImageContent::Text(text) if text.text == "blocked by policy")
                })
        }
        _ => false,
    }
    });
    assert!(blocked, "expected an error tool result with the denial reason");
}

#[tokio::test]
async fn persisted_allow_rule_skips_permission_prompt_tool() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    settings.insert(
        JsString::from("permissionRules"),
        JsValue::from(json!({"allow":{"echo":[json!({"text":"original"}).to_string()]}})),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(executed.lock().unwrap().as_slice(), ["original".to_owned()]);
}

#[tokio::test]
async fn mcp_permission_allow_skips_supervisor_review() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("Supervisor must not review MCP approval"),
        });
    let fixture = create_mcp_approval_fixture(json!({"behavior":"allow"}), "llm-approved-deny", Some(requester)).await;

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(fixture.executed.lock().unwrap().as_slice(), ["hello"]);
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    assert!(supervisor_calls.lock().unwrap().is_empty());
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn mcp_no_decision_still_reaches_supervisor_review() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("Supervisor rejected echo"),
        });
    let fixture = create_mcp_approval_fixture(json!({"behavior":"prompt"}), "llm-approved-deny", Some(requester)).await;

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(fixture.executed.lock().unwrap().is_empty());
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    assert_eq!(supervisor_calls.lock().unwrap().as_slice(), ["echo"]);
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn mcp_permission_allow_skips_native_approval_selector() {
    let fixture = create_mcp_approval_fixture(json!({"behavior":"allow"}), "ask-me", None).await;
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Deny"));
    fixture
        .fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(fixture.executed.lock().unwrap().as_slice(), ["hello"]);
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn binds_detached_job_lifecycle_when_a_store_is_configured() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let runtime = model_registry(&faux).await;
    let model = faux.get_model(None).expect("faux model");
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .expect("agent");
    let cwd = temp_dir.path().display().to_string();
    let session_dir = temp_dir.path().join("sessions").display().to_string();
    let control_db = temp_dir.path().join("control.db").display().to_string();
    let mut session_manager = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
        .expect("session manager");
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    session_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("hello")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .expect("append");
    session_manager.persist_for_recovery().expect("persist");
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&session_manager));

    let settings_manager = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(session_manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(settings_manager)),
        cwd: JsString::from(cwd.clone()),
        scoped_models: Vec::new(),
        resource_loader: pi_coding_agent::core::resource_loader::StaticResourceLoader::new(),
        model_registry: runtime,
        initial_active_tool_names: None,
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(JsString::from(cwd)),
        control_db_path: Some(JsString::from(control_db)),
        base_tools: Vec::new(),
        custom_tool_definitions: Vec::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: None,
        supervisor_decision_requester: None,
        multi_agent_store: Some(store),
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        keep_runtime_liveness: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .expect("session");

    let lifecycle = session.detached_job_lifecycle();
    assert!(lifecycle.is_some(), "expected a bound detached-job lifecycle");
    let context_lifecycle = session
        .extension_runner()
        .create_context()
        .detached_job_lifecycle()
        .expect("extension context");
    assert!(
        context_lifecycle.is_some(),
        "extension context must expose the bound detached-job lifecycle"
    );
}

#[tokio::test]
async fn prompt_with_streaming_steer_queues_instead_of_failing() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("steered", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture
        .session
        .prompt(
            "steered",
            PromptOptions {
                streaming_behavior: Some(StreamingBehavior::Steer),
                ..Default::default()
            },
        )
        .await
        .expect("steer prompt");
    assert_eq!(fixture.session.get_steering_messages(), vec!["steered"]);
    gate.notify_one();
    prompt_task.await.expect("prompt task");
    assert!(fixture.session.get_steering_messages().is_empty());
}

#[tokio::test]
async fn update_compaction_summary_returns_the_persistence_error() {
    use pi_ai::types::{UserContent, UserMessage, UserRole};

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let session = &fixture.session;
    let (compaction_id, session_file) = {
        let mut manager = session.session_manager();
        let first_kept = manager
            .append_message(AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text(JsString::from("kept")),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }))
            .expect("user message");
        let id = manager
            .append_compaction(
                &JsString::from("original summary"),
                &first_kept,
                42_000.0,
                pi_coding_agent::core::session_manager::CompactionAppendOptions {
                    from_hook: Some(true),
                    duration_ms: Some(321.0),
                    ..Default::default()
                },
            )
            .expect("compaction");
        (
            id,
            manager.get_session_file().expect("persisted session file").to_owned(),
        )
    };
    if exists_sync(&session_file) {
        std::fs::remove_file(encode_node_utf8(&session_file)).expect("remove session file");
    }
    std::fs::create_dir(encode_node_utf8(&session_file)).expect("replace with directory");

    let before = session.messages();
    let error = session
        .update_compaction_summary(&compaction_id, &JsString::from("edited summary"))
        .expect_err("persistence failure must surface");
    assert!(!error.message().is_empty());
    assert_eq!(session.messages(), before);
    let compaction = session
        .session_manager()
        .get_entry(&compaction_id)
        .and_then(pi_coding_agent::SessionEntry::as_compaction)
        .map(std::borrow::Cow::into_owned)
        .expect("compaction entry");
    assert_eq!(compaction.summary, "original summary");
}
