use super::*;

#[tokio::test]
async fn ask_command_finds_remote_targets_in_stored_user_questions() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    let host_text = remote_ask_host();
    let host = JsString::from(host_text.clone());
    let previous_id = post_user_question(
        harness.control_db_path.clone(),
        &PostUserQuestionInput {
            target_host: Some(host.clone()),
            target_session_id: "worker-from-user-question".into(),
            question: "Previous user question".into(),
            parent_id: None,
        },
    )
    .unwrap();
    assert_eq!(previous_id, 1);

    run_ask_command(&harness, "worker-from Why is this failing?").await;

    let questions = list_user_questions(&harness.control_db_path).unwrap();
    assert_eq!(questions.len(), 2);
    let added_question = questions
        .iter()
        .find(|question| question.question == "Why is this failing?")
        .expect("question from /ask is stored");
    assert_eq!(added_question.target_session_id, "worker-from-user-question");
    assert_eq!(added_question.target_host, Some(host.clone()));
    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![JsString::from("Asked u2. The answer shows in pi questions.")]
    );
    let relay = next_relay_mailbox(&harness.control_db_path, &host, None)
        .unwrap()
        .expect("new question is queued for the stored remote target");
    assert_eq!(relay.message_id, "user_question:2");
}

#[tokio::test]
async fn ask_command_picks_a_local_session_and_reads_the_question() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    seed_local_ask_target(&harness, "worker-local", "Local worker");
    *harness.select_result.lock().unwrap() = Some("worker-local Local worker".into());
    *harness.input_result.lock().unwrap() = Some(" Which package failed? ".into());

    run_ask_command(&harness, "").await;

    assert_eq!(
        *harness.select_calls.lock().unwrap(),
        vec![(
            JsString::from("Ask which session?"),
            vec![JsString::from("worker-local Local worker")],
        )]
    );
    assert_eq!(
        *harness.input_calls.lock().unwrap(),
        vec![JsString::from("Ask worker-local Local worker")]
    );
    let questions = list_user_questions(&harness.control_db_path).unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].target_session_id, "worker-local");
    assert_eq!(questions[0].target_host, None);
    assert_eq!(questions[0].question, "Which package failed?");
    let messages = list_runtime_mailbox_messages(&harness.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].recipient.session_id, "worker-local");
}

#[tokio::test]
async fn ask_command_rejects_empty_ambiguous_unknown_and_invalid_targets() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    seed_local_ask_target(&harness, "another-session", "Supervisor");
    run_ask_command(&harness, "").await;
    let own_session_id = harness.session.lock().unwrap().get_session_id().to_utf8().unwrap();
    let host = remote_ask_host();
    seed_remote_ask_target(&harness.control_db_path, &own_session_id, &host);
    run_ask_command(&harness, "").await;
    seed_remote_ask_target(&harness.control_db_path, "worker-1", &host);
    seed_remote_ask_target(&harness.control_db_path, "worker-2", &host);
    run_ask_command(&harness, "worker hello?").await;
    run_ask_command(&harness, "missing hello?").await;
    run_ask_command(&harness, "worker-1").await;

    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![
            JsString::from("No session can receive a question."),
            JsString::from("No session can receive a question."),
            JsString::from("worker matches 2 sessions; type more of the session ID."),
            JsString::from("No session ID starts with missing."),
            JsString::from("Usage: /ask [<session-id-prefix> <question>]"),
        ]
    );
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
}

#[tokio::test]
async fn ask_command_does_nothing_when_target_selection_or_input_is_cancelled() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    let host = remote_ask_host();
    seed_remote_ask_target(&harness.control_db_path, "worker-7f3a", &host);

    run_ask_command(&harness, "").await;
    *harness.select_result.lock().unwrap() = Some(format!("{host}:worker-7f3a").into());
    *harness.input_result.lock().unwrap() = Some(" \t ".into());
    run_ask_command(&harness, "").await;

    assert!(harness.notifications.lock().unwrap().is_empty());
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
    assert_eq!(harness.select_calls.lock().unwrap().len(), 2);
    assert_eq!(harness.input_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ask_command_reports_when_question_store_is_on_a_remote_supervisor() {
    let host = format!("{}-elsewhere", remote_ask_host());
    let harness =
        build_harness_with_supervisor_host(false, None, DueTaskOptions::default(), Some(host.clone().into())).await;

    run_ask_command(&harness, "worker hello?").await;

    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![JsString::from(format!(
            "The question store is on {host}; run pi questions there."
        ))]
    );
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
}

#[tokio::test]
async fn escalated_question_opens_tui_panel_and_cancel_sends_no_reply() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let payload = pi_js_compat::js_json::parse_lossless(
        r#"{"questions":[{"question":"Which path should I use?","header":"Path","options":[{"label":"Local"},{"label":"Remote"}]}]}"#,
    )
    .unwrap()
    .as_object()
    .unwrap()
    .clone();
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("question-reply-1".into())),
    ]);
    let id = post_supervisor_request(
        harness.control_db_path.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(reply_to),
            deadline_at: future_deadline(),
        },
    )
    .unwrap();
    notify_supervisor_request(&harness.control_db_path);
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_text_response("I cannot decide without user input.");
    harness.settle().await;
    let reminder = harness.receive_message("supervisor_request").await;
    assert!(matches!(reminder.content, CustomMessageContent::Text(text) if text.contains("still open")));
    harness.append_text_response("The user must decide.");
    harness.settle().await;
    let escalated = wait_for_request_status(&harness.control_db_path, id, SupervisorRequestStatus::Escalated).await;
    assert_eq!(
        escalated
            .response
            .as_ref()
            .and_then(|response| response.get("kind"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("error"))
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.question_panels.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("escalated question is sent to the TUI panel");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    assert!(supervisor_replies_with_kind(&messages, "answer").is_empty());
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    harness.shutdown().await;
}

#[tokio::test]
async fn startup_recovery_replies_to_the_caller_of_an_expired_request() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("expired-advisory".into())),
    ]);
    let id = post_supervisor_request(
        harness.control_db_path.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: JsObject::new(),
            reply_to: Some(reply_to),
            deadline_at: "2000-01-01T00:00:00.000Z".into(),
        },
    )
    .unwrap();

    harness.start().await;
    let completed = wait_for_request_status(&harness.control_db_path, id, SupervisorRequestStatus::Completed).await;
    assert_eq!(
        completed
            .response
            .as_ref()
            .and_then(|response| response.get("reason"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Supervisor request deadline expired"))
    );
    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    harness.shutdown().await;
}

#[tokio::test]
async fn reopens_only_persisted_escalated_questions_at_startup() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    let escalated_id = post_path_question_request(&harness.control_db_path, "restart-escalated");
    let escalated_claim = claim_next_supervisor_request(&harness.control_db_path, &"escalated-claim".into())
        .unwrap()
        .unwrap();
    complete_supervisor_request(
        harness.control_db_path.clone(),
        escalated_claim.id,
        &"escalated-claim".into(),
        &JsValue::object([
            ("kind", JsValue::String("escalate".into())),
            ("reason", JsValue::String("The user must choose.".into())),
        ]),
    )
    .unwrap();

    let completed_id = post_path_question_request(&harness.control_db_path, "restart-completed");
    let completed_claim = claim_next_supervisor_request(&harness.control_db_path, &"completed-claim".into())
        .unwrap()
        .unwrap();
    complete_supervisor_request(
        harness.control_db_path.clone(),
        completed_claim.id,
        &"completed-claim".into(),
        &JsValue::object([
            ("kind", JsValue::String("answer".into())),
            (
                "answers",
                JsValue::object([(
                    "Which path should I use?",
                    JsValue::object([
                        ("answer", JsValue::String("Local".into())),
                        ("reason", JsValue::String("The repo is local.".into())),
                    ]),
                )]),
            ),
            ("answeredBy", JsValue::String("supervisor".into())),
        ]),
    )
    .unwrap();

    harness.start().await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.question_panels.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("persisted escalation reopens a question panel");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    assert_eq!(
        read_supervisor_request(harness.control_db_path.clone(), escalated_id)
            .unwrap()
            .unwrap()
            .status,
        SupervisorRequestStatus::Escalated
    );
    assert_eq!(
        read_supervisor_request(harness.control_db_path.clone(), completed_id)
            .unwrap()
            .unwrap()
            .status,
        SupervisorRequestStatus::Completed
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn user_answer_completes_escalation_and_reaches_the_asking_mailbox() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    *harness.question_panel_response.lock().unwrap() = Some(JsValue::object([
        (
            "answers",
            JsValue::object([("Which path should I use?", JsValue::String("Local".into()))]),
        ),
        ("cancelled", JsValue::Bool(false)),
    ]));
    harness.start().await;
    let id = post_path_question_request(&harness.control_db_path, "answer-escalated");
    notify_supervisor_request(&harness.control_db_path);
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_text_response("I cannot decide without user input.");
    harness.settle().await;
    let reminder = harness.receive_message("supervisor_request").await;
    assert!(matches!(reminder.content, CustomMessageContent::Text(text) if text.contains("still open")));
    harness.append_text_response("The user must decide.");
    harness.settle().await;

    let answered = wait_for_completed_request(&harness.control_db_path, id).await;
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    let stored_response = answered.response.expect("user answer is stored");
    assert_eq!(
        stored_response.get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("answer"))
    );
    assert_eq!(
        stored_response.get("answeredBy").and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    assert_eq!(
        stored_response
            .get("answers")
            .and_then(|answers| answers.get("Which path should I use?"))
            .and_then(|answer| answer.get("answer"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Local"))
    );

    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    let answer_replies = supervisor_replies_with_kind(&messages, "answer");
    assert_eq!(answer_replies.len(), 1);
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    assert_eq!(
        answer_replies[0].get("answeredBy").and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    assert_eq!(
        answer_replies[0]
            .get("response")
            .and_then(|response| response.get("answeredBy"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn inspect_session_tool_dispatches_remote_host_requests_through_the_relay() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("inspect_session")
        .expect("configured Supervisor registers inspect_session");
    let controller = AbortController::new();
    let signal = controller.signal();
    let execute = Arc::clone(&tool.execute);
    let control_db_path = harness.control_db_path.clone();
    let context = harness.runner.create_context();
    let task = tokio::spawn(async move {
        execute(
            "inspect-remote-call".to_owned(),
            JsValue::object([
                ("sessionId", JsValue::String("worker-session".into())),
                ("host", JsValue::String("remote-fixture.invalid".into())),
            ]),
            Some(signal),
            None,
            Some(context),
        )
        .await
    });
    let request = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(message) =
                next_relay_mailbox(&control_db_path, &JsString::from("remote-fixture.invalid"), None).unwrap()
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("remote inspection is queued for the requested host");

    assert!(request.message_id.starts_with("supervisor_inspect:"));
    controller.abort(None);
    let error = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("aborted remote inspection settles")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.to_string(), "Session inspection cancelled");
    harness.shutdown().await;
}

#[tokio::test]
async fn due_tasks_do_not_poll_outside_the_configured_session() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let harness = build_harness(false, Some(stub.url.clone()), due_options(10)).await;
    harness.start().await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(stub.requests.lock().unwrap().is_empty());
    assert!(harness.messages.lock().unwrap().is_empty());
    harness.shutdown().await;
    stub.stop();
}
