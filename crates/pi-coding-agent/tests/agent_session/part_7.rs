use super::*;

#[tokio::test]
async fn human_approval_offers_allow_once_or_deny_and_runs_the_tool_once() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Allow once"));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui.clone() as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                "call-1",
                "echo",
                serde_json::from_str(r#"{"text":"hello","2":2.0,"1":1.0}"#).unwrap(),
            ))],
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

    assert_eq!(executed.lock().unwrap().as_slice(), ["hello".to_owned()]);
    let expected_input = "{\n  \"1\": 1,\n  \"2\": 2,\n  \"text\": \"hello\"\n}";
    let titles = ui.titles.lock().unwrap().clone();
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0], format!("Approve echo?\n{expected_input}"));
    let options = ui.options.lock().unwrap().clone();
    assert_eq!(options[0], ["Allow once".to_owned(), "Deny".to_owned()]);
}

#[tokio::test]
async fn human_denial_blocks_tool_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Deny"));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty(), "denied tool must not run");
    assert_eq!(
        latest_tool_approval_error(&fixture.session),
        "Tool call rejected by user"
    );
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn pending_human_approval_does_not_count_against_thinking_phase_timeout() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let ui = Arc::new(PendingApprovalUi {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    });
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");
    set_tool_approval_responses(&fixture, "hello");

    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("ask to echo", PromptOptions::default()).await });
    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert!(!prompt.is_finished(), "the human approval must remain pending");

    release.notify_one();
    prompt.await.expect("prompt task").expect("prompt");

    assert_eq!(*executed.lock().unwrap(), ["hello"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn llm_reviewer_auto_approves_read_only_builtin_tools() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("should not be consulted"),
        });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-ask")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    std::fs::write(fixture._temp_dir.path().join("a.txt"), "phpstan composer.json").expect("fixture file");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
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
        .prompt("search composer.json", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(
        supervisor_calls.lock().unwrap().is_empty(),
        "read-only tools must not reach the Supervisor"
    );
    let tool_result = fixture
        .session
        .messages()
        .into_iter()
        .find_map(|message| message.as_tool_result().cloned())
        .expect("tool result");
    let text = tool_result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let text = JsString::join(text, "");
    assert!(text.contains("a.txt"), "tool result: {}", encode_node_utf8(&text));
    assert!(!tool_result.is_error);
}

#[test]
fn never_ask_deny_runs_read_only_builtins_but_blocks_write() {
    let temp = tempfile::tempdir().expect("probe directory");
    shared_executable_script::write_executable_script(
        &temp.path().join("code-index"),
        "#!/bin/sh\n\
         test -f sample.rs || exit 1\n\
         case \"$1/$2\" in\n\
         outline/sample.rs) printf 'outline: sample_function\\n';;\n\
         symbol/sample_function) printf 'symbol: sample_function\\n';;\n\
         references/sample_function) printf 'references: caller\\n';;\n\
         *) exit 1;;\n\
         esac\n",
    );
    let path = format!(
        "{}:{}",
        temp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    env_probe::run_probe(
        "never_ask_deny_read_only_builtins_probe",
        &[
            ("PATH", path.into()),
            ("HOME", temp.path().as_os_str().to_owned()),
            ("PI_CODING_AGENT_STATE_DIR", temp.path().join("state").into_os_string()),
            ("PI_OFFLINE", "1".into()),
        ],
    );
}

#[tokio::test]
async fn llm_reviewer_does_not_auto_approve_extension_tools_reusing_a_read_only_name() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("custom tool"),
        });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            custom_tool_definitions: vec![custom_grep_definition(Arc::clone(&executed))],
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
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
        .prompt("run custom grep", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty(), "custom grep must stay blocked");
    assert_eq!(supervisor_calls.lock().unwrap().as_slice(), ["grep".to_owned()]);
}

#[tokio::test]
async fn child_llm_approval_request_names_the_child_agent_as_sender() {
    let senders = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&senders);
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        sink.lock().unwrap().push(input.sender_agent_id);
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let store = Arc::new(pi_coding_agent::core::multi_agent_store::MultiAgentStore::new(
        Default::default(),
    ));
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            multi_agent: Some((store, "agent_child".to_owned())),
            supervisor_decision_requester: Some(requester),
            custom_tool_definitions: vec![custom_grep_definition(Arc::new(std::sync::Mutex::new(Vec::new())))],
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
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
        .prompt("run custom grep", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(
        senders.lock().unwrap().as_slice(),
        [Some(JsString::from("agent_child"))]
    );
}

#[tokio::test]
async fn llm_approval_uses_frozen_supervisor_timeout_and_original_user_request() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let request_sink = requests.clone();
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        request_sink
            .lock()
            .unwrap()
            .push((input.timeout_ms, JsValue::Object(input.payload)));
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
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
        .prompt("ask to echo", PromptOptions::default())
        .await
        .expect("prompt");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, 300_000.0);
    assert_eq!(
        requests[0].1["currentUserRequest"],
        JsValue::String("ask to echo".into())
    );
    let JsValue::Object(payload) = &requests[0].1 else {
        panic!("Supervisor approval payload must be an object");
    };
    assert!(
        !payload.contains_key(&JsString::from("activeGoal")),
        "an absent session goal must stay absent from the Supervisor wire payload"
    );
    assert!(executed.lock().unwrap().is_empty(), "denied tools must not execute");
    fixture.session.dispose();
}

async fn rejecting_echo_fixture(
    executed: Arc<std::sync::Mutex<Vec<JsString>>>,
    request_sink: Arc<std::sync::Mutex<Vec<JsValue>>>,
) -> Fixture {
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        request_sink.lock().unwrap().push(JsValue::Object(input.payload));
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool { executed })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await
}

#[tokio::test]
async fn programmatic_tool_call_approval_uses_latest_user_request_not_trailing_assistant() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = rejecting_echo_fixture(executed.clone(), requests.clone()).await;
    let user_message = |text: &str| {
        AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from(text)),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        })
    };
    fixture.session.agent().set_messages(vec![
        user_message("earlier user request"),
        user_message("latest user request"),
        AgentMessage::Assistant(Box::new(faux_assistant_message(
            "trailing assistant reply",
            FauxAssistantMessageOptions::default(),
        ))),
    ]);

    let result = fixture
        .session
        .call_active_tool(
            "echo",
            json!({"text": "hello"}).into(),
            None,
            Some("call-programmatic".to_owned()),
        )
        .await
        .expect("programmatic call");

    assert_eq!(
        result.is_error,
        Some(true),
        "denied programmatic call must be an error result"
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["currentUserRequest"],
        JsValue::String(JsString::from("latest user request")),
        "approval must see the latest user request, not the trailing assistant or earlier user text"
    );
    assert!(executed.lock().unwrap().is_empty(), "denied tools must not execute");
    fixture.session.dispose();
}

#[tokio::test]
async fn llm_reviewer_skips_self_review_for_supervisor_session() {
    let session_id = JsString::from("self-review-session");
    let cwd_temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(cwd_temp.path().display().to_string());
    let session_manager = SessionManager::in_memory(
        Some(&cwd),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some(session_id.clone()),
            ..Default::default()
        }),
    )
    .expect("session manager");
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let supervisor_calls = Arc::new(AtomicUsize::new(0));
    let call_count = Arc::clone(&supervisor_calls);
    let requester: SupervisorDecisionRequester = Arc::new(move |_| {
        call_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Approve {
                reason: JsString::from("approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    settings.insert(
        JsString::from("supervisor"),
        JsValue::from(json!({"sessionId": "self-review-session"})),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            session_manager: Some(session_manager),
            cwd: Some(cwd),
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(fixture.session.session_id(), session_id);
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("ask to echo", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(
        supervisor_calls.load(Ordering::SeqCst),
        0,
        "Supervisor must not review its own tool call"
    );
    assert_eq!(executed.lock().unwrap().as_slice(), ["hello".to_owned()]);
    fixture.session.dispose();
}

#[tokio::test]
async fn llm_approval_preserves_empty_current_user_request_in_supervisor_payload() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = rejecting_echo_fixture(executed.clone(), requests.clone()).await;
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("", PromptOptions::default())
        .await
        .expect("prompt");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["currentUserRequest"], JsValue::String(JsString::default()));
    assert!(executed.lock().unwrap().is_empty(), "denied tools must not execute");
    fixture.session.dispose();
}
