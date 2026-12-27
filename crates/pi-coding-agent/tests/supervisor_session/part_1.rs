use super::*;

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
async fn due_tasks_are_delivered_and_acknowledged_through_a_local_server() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let options = due_options(20);
    let mut harness = build_harness(true, Some(stub.url.clone()), options).await;
    harness.start().await;
    let reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(content) = reminder.content else {
        panic!("reminder content is text");
    };
    assert!(content.contains("Reminder due: lt-7ccc Review pool order"));
    assert!(content.contains("Move open-grove after paid members."));
    assert!(content.contains("context, not authorization"));

    harness.settle().await;
    stub.wait_for_acknowledgement().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    {
        let requests = stub.requests.lock().unwrap();
        let acknowledgements = requests.iter().filter(|request| request.starts_with("POST ")).count();
        let reminders = harness
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.custom_type == "reminder")
            .count();
        assert_eq!(acknowledgements, 1);
        assert_eq!(reminders, 1);
        assert!(requests.iter().any(|request| {
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer local-test-token")
        }));
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"inspect_session"));
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"interrupt_session"));
        assert!(
            requests
                .iter()
                .any(|request| request.ends_with("{\"due_at\":\"2026-11-15T02:00:00Z\"}"))
        );
    }
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn dropped_reminder_is_released_at_settle_and_delivered_again() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(20)).await;
    harness.persist_reminders.store(false, Ordering::SeqCst);
    harness.start().await;
    let _dropped = harness.receive_message("reminder").await;

    harness.persist_reminders.store(true, Ordering::SeqCst);
    harness.settle().await;
    let _redelivered = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement().await;

    let reminder_count = harness
        .messages
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message.custom_type == "reminder")
        .count();
    assert_eq!(reminder_count, 2);
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn stale_due_task_acknowledgement_is_accepted_without_retry_or_error() {
    let stub = TasksStub::start(DUE_TASK_JSON, 409).await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(20)).await;
    harness.start().await;
    let _reminder = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement().await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let acknowledgements = stub
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.starts_with("POST "))
        .count();
    assert_eq!(acknowledgements, 1);
    assert!(harness.notifications.lock().unwrap().is_empty());
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn failed_reminder_ack_does_not_block_other_acks_or_due_polls() {
    let failing = serde_json::json!({"id":"lt-a","title":"Failing acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let healthy = serde_json::json!({"id":"lt-b","title":"Healthy acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let later = serde_json::json!({"id":"lt-c","title":"Due later","due_at":"2026-11-15T02:00:00Z"});
    let stub = TasksStub::start_with_plan(
        vec![
            serde_json::json!([failing, healthy]).to_string(),
            serde_json::json!([later]).to_string(),
        ],
        std::collections::HashMap::from([("/tasks/lt-a/delivered".to_owned(), 503)]),
    )
    .await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(100)).await;
    harness.start().await;
    let _failing = harness.receive_message("reminder").await;
    let _healthy = harness.receive_message("reminder").await;

    harness.settle().await;
    stub.wait_for_acknowledgement_path("/tasks/lt-b/delivered").await;
    let later_reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(later_content) = later_reminder.content else {
        panic!("reminder content is text");
    };
    assert!(later_content.contains("Reminder due: lt-c"));

    harness.settle().await;
    stub.wait_for_acknowledgement_path("/tasks/lt-c/delivered").await;
    {
        let requests = stub.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .filter(|request| request.contains("GET /tasks/due "))
                .count()
                >= 2
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-a/delivered "))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-b/delivered "))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-c/delivered "))
        );
    }
    assert!(
        harness
            .notifications
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.contains("Acknowledging reminder lt-a returned 503"))
    );
    harness.shutdown().await;
    stub.stop();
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
