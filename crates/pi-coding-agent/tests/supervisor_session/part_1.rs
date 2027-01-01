use super::*;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxProviderHandle, FauxResponseStep, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider, faux_tool_call,
};
use pi_ai::types::{Context, Message, TextOrImageContent, UserContent, UserMessage};
use pi_coding_agent::core::agent_session::AgentSession;
use pi_coding_agent::core::extensions::types::LoadExtensionsResult;
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::supervisor::request_evaluation::GENERIC_GOAL_CONTINUATION;
use pi_coding_agent::supervisor::service::SUPERVISOR_REQUEST_POLICY;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{encode_node_utf8, parse_lossless};

async fn start_supervisor_turn_session(cwd: &str, faux: &FauxProviderHandle) -> AgentSession {
    let path = JsString::from(cwd);
    let manager = SessionManager::create(&path, Some(&path), None).unwrap();
    let mut settings = supervisor_settings(manager.get_session_id().clone(), None, None);
    settings.insert("approvalPolicy".into(), JsValue::String("auto-approve".into()));
    let model_registry = ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(
        serde_json::Map::new(),
    ))
    .unwrap();
    crate::shared_scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    let runtime = create_extension_runtime();
    let extension = extension_support::extension(&runtime, cwd, "<first-party:supervisor-session>", |api| {
        supervisor_session_extension(api, DueTaskOptions::default()).unwrap();
    })
    .await;
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(path.clone()),
        agent_dir: Some(path),
        model_registry: Some(model_registry),
        model: faux.get_model(None),
        control_db_path: Some(get_control_db_path(cwd)),
        session_manager: Some(manager),
        settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
            settings,
            Default::default(),
        )))),
        resource_loader: Some(Arc::new(StaticResourceLoader {
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        })),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.bind_extensions(Default::default()).await.unwrap();
    session
}

fn scripted_supervisor_response(call_id: &str, arguments: &JsValue) -> AssistantMessage {
    faux_assistant_message(
        faux_tool_call(
            "supervisor_response",
            arguments.as_object().unwrap().clone(),
            Some(call_id.into()),
        ),
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    )
}

fn assert_goal_idle_review_context(context: &Context, payload: &JsValue) {
    let system_prompt = context.system_prompt.as_ref().expect("provider system prompt");
    assert!(
        system_prompt.contains(SUPERVISOR_REQUEST_POLICY),
        "missing Supervisor request policy in the first goal review system prompt"
    );

    let request_text = context
        .messages
        .iter()
        .find_map(|message| {
            let Message::User(UserMessage {
                content: UserContent::Blocks(blocks),
                ..
            }) = message
            else {
                return None;
            };
            let [TextOrImageContent::Text(text)] = blocks.as_slice() else {
                return None;
            };
            let text = encode_node_utf8(&text.text);
            text.starts_with("[Supervisor request]").then_some(text)
        })
        .expect("Supervisor request in the first provider context");
    let (_, request_json) = request_text
        .split_once("\nRequest:\n")
        .expect("Supervisor request JSON");
    let request = parse_lossless(request_json).expect("valid Supervisor request JSON");
    assert_eq!(request["kind"], js_json!("goal_idle_review"));
    assert_eq!(request["payload"]["objective"], payload["objective"]);
    assert_eq!(request["payload"]["openQuestions"], payload["openQuestions"]);
}

fn post_supervisor_turn_request(db: &JsString, kind: SupervisorRequestKind, payload: &JsValue) -> i64 {
    let id = post_supervisor_request(
        db,
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind,
            payload: payload.as_object().unwrap().clone(),
            reply_to: None,
            deadline_at: future_deadline(),
        },
    )
    .unwrap();
    notify_supervisor_request(db);
    id
}

fn assert_supervisor_tool_result(session: &AgentSession, call_id: &str, is_error: bool) -> JsString {
    let result = session
        .messages()
        .into_iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(result) if result.tool_call_id == call_id => Some(result),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing tool result for {call_id}"));
    assert_eq!(
        result.is_error, is_error,
        "tool result for {call_id}: {:?}",
        result.content
    );
    let [pi_ai::types::TextOrImageContent::Text(text)] = result.content.as_slice() else {
        panic!("expected a text response for {call_id}");
    };
    text.text.clone()
}

#[tokio::test]
async fn supervisor_rejects_invalid_goal_decisions_and_accepts_retry() {
    let directory = tempfile::tempdir().unwrap();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let session = start_supervisor_turn_session(directory.path().to_str().unwrap(), &faux).await;
    let db = session.control_db_path().unwrap();
    let escalate = js_json!({"kind":"escalate", "reason":"The user must choose."});
    let complete = js_json!({"kind":"complete", "reason":"The build passed."});
    let goal_payload = js_json!({
        "objective": "Verify the release build",
        "openQuestions": [{
            "requestId": "release-notes-question",
            "questions": ["Should I attach the build log to the release notes?"]
        }]
    });
    let captured = Arc::new(Mutex::new(None));
    let captured_request = Arc::clone(&captured);
    let first_response = scripted_supervisor_response(
        "goal-continue",
        &js_json!({"kind":"continue", "instructions":"Continue the build."}),
    );
    faux.set_responses(vec![
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            *captured_request.lock().unwrap() = Some(context);
            let response = first_response.clone();
            Box::pin(async move { Ok(response) })
        })),
        scripted_supervisor_response("goal-escalate", &escalate).into(),
        scripted_supervisor_response("goal-blank", &js_json!({"kind":"complete", "reason":" "})).into(),
        scripted_supervisor_response("goal-complete", &complete).into(),
    ]);
    let goal_id = post_supervisor_turn_request(&db, SupervisorRequestKind::GoalIdleReview, &goal_payload);
    let goal = wait_for_completed_request(&db, goal_id).await;
    let first_request = captured
        .lock()
        .unwrap()
        .take()
        .expect("first goal review provider context");
    assert_goal_idle_review_context(&first_request, &goal_payload);
    assert_supervisor_tool_result(&session, "goal-continue", true);
    assert_supervisor_tool_result(&session, "goal-escalate", true);
    assert_supervisor_tool_result(&session, "goal-blank", true);
    assert_supervisor_tool_result(&session, "goal-complete", false);
    assert_eq!(goal.response.as_ref(), Some(&complete));

    faux.set_responses(vec![
        scripted_supervisor_response("question-escalate", &escalate).into(),
    ]);
    let question_id = post_path_question_request(&db, "escalation-control");
    notify_supervisor_request(&db);
    let question = wait_for_request_status(&db, question_id, SupervisorRequestStatus::Escalated).await;
    assert_supervisor_tool_result(&session, "question-escalate", false);
    assert_eq!(question.response.as_ref(), Some(&escalate));

    let approve = js_json!({"kind":"approve", "reason":"A bounded read."});
    faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("I approve this read.", Default::default()).into(),
        scripted_supervisor_response("approval-approve", &approve).into(),
    ]);
    let approval_id = post_supervisor_turn_request(
        &db,
        SupervisorRequestKind::ApprovalReview,
        &js_json!({"toolName":"read"}),
    );
    let approval = wait_for_completed_request(&db, approval_id).await;
    assert_supervisor_tool_result(&session, "approval-approve", false);
    assert_eq!(approval.response.as_ref(), Some(&approve));

    let advisory = js_json!({"kind":"advisory", "answer":"The build passed."});
    faux.set_responses(vec![scripted_supervisor_response("advisory-answer", &advisory).into()]);
    let advisory_id = post_supervisor_turn_request(
        &db,
        SupervisorRequestKind::SupervisorAdvisory,
        &js_json!({"question":"Did the build pass?"}),
    );
    let answered = wait_for_completed_request(&db, advisory_id).await;
    assert_supervisor_tool_result(&session, "advisory-answer", false);
    assert_eq!(answered.response.as_ref(), Some(&advisory));

    emit_session_shutdown_event(
        &session.extension_runner(),
        SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        },
    )
    .await;
    session.dispose();
}

#[tokio::test]
async fn supervisor_retries_an_answer_keyed_by_a_previous_question() {
    let directory = tempfile::tempdir().unwrap();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let session = start_supervisor_turn_session(directory.path().to_str().unwrap(), &faux).await;
    let db = session.control_db_path().unwrap();
    let choice = js_json!({"answer":"Remote", "reason":"The file is on another host."});
    let stale = js_json!({"kind":"answer", "answers":{"Which files should I copy?":choice.clone()}});
    let current = js_json!({"kind":"answer", "answers":{"Which path should I use?":choice}});
    faux.set_responses(vec![
        scripted_supervisor_response("stale-key", &stale).into(),
        scripted_supervisor_response("current-key", &current).into(),
    ]);
    let id = post_path_question_request(&db, "wrong-key-retry");
    notify_supervisor_request(&db);
    let response = wait_for_completed_request(&db, id).await.response.unwrap();
    let retry = assert_supervisor_tool_result(&session, "stale-key", true);
    assert!(retry.contains("Which path should I use?"));
    assert_supervisor_tool_result(&session, "current-key", false);
    assert_eq!(response["answers"], current["answers"]);
    assert_eq!(response["answeredBy"].as_string().unwrap(), "supervisor");

    // Ending the turn after a rejected call must still trigger the missing-response reminder.
    faux.set_responses(vec![
        scripted_supervisor_response("rejected", &stale).into(),
        faux_assistant_message("I answered.", Default::default()).into(),
        scripted_supervisor_response("after-reminder", &current).into(),
    ]);
    let id = post_path_question_request(&db, "wrong-key-reminder");
    notify_supervisor_request(&db);
    let response = wait_for_completed_request(&db, id).await.response.unwrap();
    assert_supervisor_tool_result(&session, "rejected", true);
    assert_supervisor_tool_result(&session, "after-reminder", false);
    assert_eq!(response["answers"], current["answers"]);
    session.dispose();
}

#[tokio::test]
async fn goal_reviews_never_pass_supervisor_text_to_the_session() {
    let directory = tempfile::tempdir().unwrap();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let session = start_supervisor_turn_session(directory.path().to_str().unwrap(), &faux).await;
    let db = session.control_db_path().unwrap();
    let specific = "  Run the release build.\nAttach its log to the report.  ";
    let reason = "The release build has no result.";
    let cases = [
        (
            js_json!({"kind":"continue", "reason":reason, "instructions":specific}),
            GENERIC_GOAL_CONTINUATION,
        ),
        (
            js_json!({"kind":"continue", "reason":reason}),
            GENERIC_GOAL_CONTINUATION,
        ),
    ];
    let mut call_count = 0;
    for kind in [
        SupervisorRequestKind::GoalIdleReview,
        SupervisorRequestKind::GoalCompletionReview,
    ] {
        for (raw, instructions) in &cases {
            call_count += 1;
            let request_id = format!("goal-review-{call_count}");
            faux.set_responses(vec![scripted_supervisor_response(&request_id, raw).into()]);
            let id = post_routed_goal_review(&db, kind, &request_id);
            let reply = receive_goal_review_reply(&db, &request_id).await;
            let expected = js_json!({"kind":"continue", "reason":reason, "instructions":instructions});
            assert_eq!(reply["response"], expected);
            assert_eq!(wait_for_completed_request(&db, id).await.response, Some(expected));
            assert_eq!(faux.state().lock().unwrap().call_count, call_count);
        }
    }
    session.dispose();
}

fn post_routed_goal_review(db: &JsString, kind: SupervisorRequestKind, request_id: &str) -> i64 {
    let id = post_supervisor_request(
        db,
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind,
            payload: js_json!({"objective":"Verify the release build"})
                .into_object()
                .unwrap(),
            reply_to: Some(js_json!({"sessionId":"asking-session", "agentId":null, "requestId":request_id})),
            deadline_at: future_deadline(),
        },
    )
    .unwrap();
    notify_supervisor_request(db);
    id
}

async fn receive_goal_review_reply(db: &JsString, request_id: &str) -> JsValue {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let messages = list_runtime_mailbox_messages(db).unwrap();
            let mut replies = messages
                .into_iter()
                .filter(|message| {
                    message.kind == RuntimeMailboxMessageKind::Reply && message.recipient.session_id == "asking-session"
                })
                .map(|message| parse_lossless(&message.body).unwrap());
            if let Some(reply) = replies.find(|reply| reply["requestId"].as_string().is_some_and(|id| id == request_id))
            {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Supervisor replies to the asking session")
}

async fn name_reminder_count(harness: &Harness, prompt: &JsString) -> usize {
    let event = harness
        .runner
        .emit_before_agent_start(
            prompt,
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &"system".into(),
            Default::default(),
        )
        .await;
    let messages = event.and_then(|event| event.messages).unwrap_or_default();
    messages
        .iter()
        .filter(|message| message.custom_type == "session-name-reminder")
        .count()
}

#[tokio::test]
async fn supervisor_chat_does_not_repeat_unavailable_naming_requests() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    for prompt in ["First chat", "Second chat"] {
        assert_eq!(name_reminder_count(&harness, &prompt.into()).await, 0, "{prompt}");
    }
    harness.shutdown().await;
}

#[tokio::test]
async fn configured_session_serves_a_request_and_gates_supervisor_response() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    assert!(harness.runner.get_tool_definition("inspect_session").is_some());
    assert!(harness.runner.get_tool_definition("supervisor_response").is_some());

    let blocked = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("supervisor_response"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked.block, Some(true));
    assert!(
        blocked
            .reason
            .unwrap()
            .contains("Answer the user's message in plain text")
    );
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("read"))
            .await
            .unwrap()
            .is_none()
    );
    let blocked_bash = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("bash"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked_bash.block, Some(true));
    assert!(blocked_bash.reason.unwrap().contains("cannot use bash"));

    let request_id = harness.post_approval_request();
    let request_message = harness.receive_message("supervisor_request").await;
    let CustomMessageContent::Text(prompt) = request_message.content else {
        panic!("expected a request prompt")
    };
    assert_eq!(name_reminder_count(&harness, &prompt).await, 0);
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("supervisor_response"))
            .await
            .unwrap()
            .is_none()
    );
    let blocked_end_turn = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("end_turn"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked_end_turn.block, Some(true));
    assert!(blocked_end_turn.reason.unwrap().contains("kind approve or reject"));

    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("approve".into())),
        ("reason".into(), JsValue::String("bounded read".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("approve"))
    );
    let blocked_after_turn = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("supervisor_response"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked_after_turn.block, Some(true));
    harness.shutdown().await;
}

#[tokio::test]
async fn other_session_keeps_its_tools_and_does_not_start_the_supervisor_server() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    harness.start().await;
    assert!(harness.runner.get_tool_definition("inspect_session").is_none());
    assert_eq!(name_reminder_count(&harness, &"First chat".into()).await, 1);
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("bash"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(harness.messages.lock().unwrap().is_empty());
    harness.shutdown().await;
}

#[tokio::test]
async fn request_policy_is_added_only_to_the_configured_session_prompt() {
    let supervisor = build_harness(true, None, DueTaskOptions::default()).await;
    let event = BeforeAgentStartEvent {
        prompt: "Hello".into(),
        images: None,
        source: pi_coding_agent::core::extensions::types::InputSource::Interactive,
        system_prompt: "base prompt".into(),
        system_prompt_options: Default::default(),
    };
    let result = before_supervisor_agent_start(event, &supervisor.runner.create_context())
        .unwrap()
        .unwrap();
    assert!(result.system_prompt.unwrap().contains("# Supervisor requests"));

    let other = build_harness(false, None, DueTaskOptions::default()).await;
    let event = BeforeAgentStartEvent {
        prompt: "Hello".into(),
        images: None,
        source: pi_coding_agent::core::extensions::types::InputSource::Interactive,
        system_prompt: "base prompt".into(),
        system_prompt_options: Default::default(),
    };
    assert!(
        before_supervisor_agent_start(event, &other.runner.create_context())
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn approval_request_interrupts_chat_and_resumes_after_the_queue_drains() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.idle.store(false, Ordering::SeqCst);
    harness.start().await;
    let request_id = harness.post_approval_request();
    tokio::time::timeout(Duration::from_secs(5), async {
        while harness.abort_count.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("running chat turn is aborted");

    harness.idle.store(true, Ordering::SeqCst);
    harness.settle().await;
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("reject".into())),
        ("reason".into(), JsValue::String("outside scope".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("reject"))
    );
    let _resume_message = harness.receive_message("supervisor_resume").await;
    assert_eq!(
        harness
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.custom_type == "supervisor_resume")
            .count(),
        1
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn due_tasks_are_delivered_and_acknowledged_through_lt() {
    let stub = LtStub::start(DUE_TASK_JSON, 0);
    let mut harness = build_harness(true, Some("on".into()), stub.options(20)).await;
    harness.start().await;
    let reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(content) = reminder.content else {
        panic!("reminder content is text");
    };
    assert!(content.contains("Reminder due: lt-7ccc Review pool order"));
    assert!(content.contains("Move open-grove after paid members."));
    assert!(content.contains("context, not authorization"));

    harness.settle().await;
    stub.wait_for_acknowledgement("lt-7ccc").await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    {
        let acknowledgements = stub.acknowledgements();
        let reminders = harness
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.custom_type == "reminder")
            .count();
        assert_eq!(acknowledgements.len(), 1);
        let hostname = gethostname::gethostname().into_string().unwrap();
        assert_eq!(
            acknowledgements[0],
            format!("--actor {hostname}-supervisor delivered lt-7ccc 2026-11-15T02:00:00Z")
        );
        assert_eq!(reminders, 1);
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"inspect_session"));
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"interrupt_session"));
    }
    harness.shutdown().await;
}

#[tokio::test]
async fn dropped_reminder_is_released_at_settle_and_delivered_again() {
    let stub = LtStub::start(DUE_TASK_JSON, 0);
    let mut harness = build_harness(true, Some("on".into()), stub.options(20)).await;
    harness.persist_reminders.store(false, Ordering::SeqCst);
    harness.start().await;
    let _dropped = harness.receive_message("reminder").await;

    harness.persist_reminders.store(true, Ordering::SeqCst);
    harness.settle().await;
    let _redelivered = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement("lt-7ccc").await;

    let reminder_count = harness
        .messages
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message.custom_type == "reminder")
        .count();
    assert_eq!(reminder_count, 2);
    harness.shutdown().await;
}

#[tokio::test]
async fn stale_due_task_acknowledgement_is_accepted_without_retry_or_error() {
    let stub = LtStub::start(DUE_TASK_JSON, 3);
    let mut harness = build_harness(true, Some("on".into()), stub.options(20)).await;
    harness.start().await;
    let _reminder = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement("lt-7ccc").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    assert_eq!(stub.acknowledgements().len(), 1);
    assert!(harness.notifications.lock().unwrap().is_empty());
    harness.shutdown().await;
}

#[tokio::test]
async fn failed_reminder_ack_does_not_block_other_acks_or_due_polls() {
    let failing = serde_json::json!({"id":"lt-a","title":"Failing acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let healthy = serde_json::json!({"id":"lt-b","title":"Healthy acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let later = serde_json::json!({"id":"lt-c","title":"Due later","due_at":"2026-11-15T02:00:00Z"});
    let stub = LtStub::start_with_plan(
        vec![
            serde_json::json!([failing, healthy]).to_string(),
            serde_json::json!([later]).to_string(),
        ],
        "lt-a",
    );
    let mut harness = build_harness(true, Some("on".into()), stub.options(100)).await;
    harness.start().await;
    let _failing = harness.receive_message("reminder").await;
    let _healthy = harness.receive_message("reminder").await;

    harness.settle().await;
    stub.wait_for_acknowledgement("lt-b").await;
    let later_reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(later_content) = later_reminder.content else {
        panic!("reminder content is text");
    };
    assert!(later_content.contains("Reminder due: lt-c"));

    harness.settle().await;
    stub.wait_for_acknowledgement("lt-c").await;
    let due_polls = stub
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| *call == "--json due")
        .count();
    assert!(due_polls >= 2, "{due_polls}");
    assert!(
        stub.acknowledgements()
            .iter()
            .any(|call| call.contains(" delivered lt-a "))
    );
    assert!(
        harness
            .notifications
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.contains("Acknowledging reminder lt-a failed: Error: temporary failure"))
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn supervisor_mailbox_request_is_ingested_and_served() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let session_id = harness.session.lock().unwrap().get_session_id().clone();
    let result = harness
        .runner
        .emit_runtime_mailbox(RuntimeMailboxEvent {
            message: incoming_supervisor_request_mail(session_id),
        })
        .await
        .unwrap();
    assert!(result.handled);

    let _request_message = harness.receive_message("supervisor_request").await;
    let request_id = 1;
    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("advisory".into())),
        ("answer".into(), JsValue::String("The pinned contract matches.".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("advisory"))
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn interrupt_session_tool_queues_a_remote_interrupt_with_the_reason() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("interrupt_session")
        .expect("configured Supervisor registers interrupt_session");
    let host = JsString::from(remote_ask_host());
    let result = (tool.execute)(
        "interrupt-call".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("worker-session".into())),
            ("host", JsValue::String(host.clone())),
            ("reason", JsValue::String("  stuck build  ".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap();
    let text = result
        .content
        .iter()
        .find_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(content) => Some(content.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .expect("interrupt tool returns text");
    assert_eq!(
        text,
        JsString::from(format!(
            "Interrupt queued for session worker-session on host {}; the relay delivers it.",
            host.to_utf8().unwrap()
        ))
    );
    let relay = next_relay_mailbox(&harness.control_db_path, &host, None)
        .unwrap()
        .expect("remote interrupt is queued for relay");
    assert!(relay.message_id.starts_with("supervisor_interrupt:worker-session:"));
    assert_eq!(relay.session_path, "supervisor-mail");
    let messages = list_runtime_mailbox_messages(&harness.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].recipient.session_id, "worker-session");
    assert_eq!(
        messages[0].sender.session_id,
        harness.session.lock().unwrap().get_session_id().clone()
    );
    assert_eq!(
        messages[0].body,
        "Supervisor interrupt: stuck build\nIf a tool call or turn was running, the Supervisor stopped it. Continue your work with this in mind."
    );

    let empty_reason = (tool.execute)(
        "empty-reason".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("remote-session".into())),
            ("host", JsValue::String(host.clone())),
            ("reason", JsValue::String("  ".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(empty_reason.message, "interrupt_session requires a reason");

    let supervisor_session_id = harness.session.lock().unwrap().get_session_id().clone();
    let self_interrupt = (tool.execute)(
        "self-interrupt".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String(supervisor_session_id)),
            ("reason", JsValue::String("stop".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(self_interrupt.message, "The Supervisor cannot interrupt itself");

    let stopped_session = (tool.execute)(
        "stopped-session".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("missing-session".into())),
            ("reason", JsValue::String("stop".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(stopped_session.message, "Session missing-session is not running here");
    assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"interrupt_session"));
    harness.shutdown().await;
}

#[tokio::test]
async fn inspect_session_tool_returns_a_local_session_description() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("inspect_session")
        .expect("configured Supervisor registers inspect_session");
    let result = (tool.execute)(
        "inspect-call".to_owned(),
        JsValue::object([("sessionId", JsValue::String("missing-session".into()))]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap();
    let description = result
        .content
        .iter()
        .find_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(content) => Some(content.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .expect("inspection returns text");
    assert!(description.contains("No session missing-session"));
    harness.shutdown().await;
}
