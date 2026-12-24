//! Question dialogs, answers, and supervisor escalation through a real daemon.

use super::*;

#[tokio::test]
async fn actual_ask_questions_dialog_marks_review_and_session_answers_remove_the_entry() {
    use serde_json::json;
    for supervisor_host in [
        None,
        Some("local"),
        Some("local-review"),
        Some("fixture-remote-supervisor"),
    ] {
        let fixture = RealDaemonFixture::new();
        let provider = MockProvider::start(&fixture).await;
        if let Some(host) = supervisor_host {
            configure_supervisor_fixture(&fixture, host);
        }
        let (mut server, mut client) = fixture.start().await;
        let session = start_controlled_session(&fixture, &mut client).await;
        let mut inbox = tokio::io::BufReader::new(
            UnixStream::connect(fixture.path("runtime/pi/server.sock"))
                .await
                .unwrap(),
        );
        daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
        daemon_rpc(
            &mut client,
            &session,
            json!({"type":"prompt","message":"Ask one question."}),
        )
        .await;
        let (request, context) = provider.request().await;
        assert!(context.to_string().contains("Ask one question."));
        reply_with_tool(
            request,
            "question-call",
            "ask_questions",
            json!({"blocking":true,"questions":[{"question":"Answered here?"}]}),
            None,
        )
        .await;
        let dialog = daemon_event(&mut client, |event| event["event"]["method"] == "questions").await["event"].clone();
        let expected_review = if supervisor_host.is_some() {
            "supervisor"
        } else {
            "none"
        };
        assert_eq!(
            dialog.get("review").and_then(|value| value.as_str()),
            supervisor_host.map(|_| "supervisor")
        );
        let event = daemon_event(&mut inbox, |event| {
            event["question"]["toolCallId"] == "question-call" && event["question"]["state"] == "pending"
        })
        .await;
        let question_id = event["question"]["questionId"].clone();
        assert_eq!(event["question"]["review"], expected_review);
        let list = daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
        let questions = list["questions"].as_array().unwrap();
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert_eq!(questions[0]["review"], expected_review);
        answer_question_dialog(
            &fixture,
            &mut inbox,
            &mut client,
            &session,
            &question_id,
            &dialog["id"],
            supervisor_host,
        )
        .await;
        let no_other_pending = |event: &serde_json::Value| assert_no_other_pending(event, &question_id);
        let changed = daemon_event(&mut inbox, |event| {
            no_other_pending(event);
            event["question"]["questionId"] == question_id && event["question"]["state"] != "pending"
        })
        .await;
        let expected_final_review = if supervisor_host == Some("local") {
            "escalated"
        } else {
            expected_review
        };
        assert_eq!(changed["question"]["review"], expected_final_review);
        let (request, context) = provider.request().await;
        assert!(context.to_string().contains("Answered here?"));
        reply_with_tool(
            request,
            "finish",
            "end_turn",
            json!({"reason":"done"}),
            Some("Answered."),
        )
        .await;
        daemon_event(&mut client, |event| event["event"]["type"] == "agent_end").await;
        super::hub_links::assert_lists_no_questions(&mut inbox, "list-after", no_other_pending).await;
        if matches!(supervisor_host, Some("local" | "local-review")) {
            assert_supervisor_question_answer_recorded(&fixture);
        }
        drop(client);
        drop(inbox);
        fixture.stop(&mut server).await;
    }
}

#[tokio::test]
async fn hidden_child_question_exposes_session_identity_in_event_and_list() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let child = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"child","type":"start_session","cwd":fixture.path("work"),"name":"implement",
                "parent":{"hostId":"origin","sessionId":"root","agentId":"agent-1"},
                "rootRef":"origin/root"
            }),
        )
        .await,
    );
    let session = &child["session"];
    let child_id = session["sessionId"].as_str().expect("started child session ID");
    let attach = json!({"id":"attach","type":"attach_session","sessionId":child_id,"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);

    let mut inbox = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(daemon_request(&mut inbox, json!({"id":"subscribe","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "child-question",
        "ask_questions",
        json!({"blocking":true,"questions":[{"question":"Continue implementation?"}]}),
        None,
    )
    .await;
    let update = daemon_event(&mut inbox, |event| {
        event["type"] == "question_updated"
            && event["question"]["toolCallId"] == "child-question"
            && event["question"]["state"] == "pending"
    })
    .await;
    let list = daemon_data(daemon_request(&mut inbox, json!({"id":"questions","type":"list_questions"})).await);
    let sessions = daemon_data(daemon_request(&mut inbox, json!({"id":"sessions","type":"list_sessions"})).await);
    fixture.stop(&mut server).await;

    let sessions = sessions["sessions"].as_array().unwrap();
    assert!(
        sessions.iter().all(|entry| entry["sessionId"] != child_id),
        "public list_sessions includes child {child_id}: {sessions:?}"
    );
    let questions = list["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{questions:?}");
    let pending = &update["question"];
    let listed = &questions[0];
    let question_id = pending["questionId"].as_str().expect("pending question ID");
    assert_eq!(listed["questionId"], question_id);
    assert_eq!(listed["state"], "pending");
    let expected = json!({
        "sessionName":"implement",
        "rootRef":"origin/root",
        "sessionId":child_id,
        "originSessionId":child_id,
        "agentId":null
    });
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(
            [pending.get(field), listed.get(field)],
            [Some(value); 2],
            "{field}: question_updated={pending}, list_questions={listed}"
        );
    }
}

/// A question answered through `answer_question` (phone, inbox, another desktop) must close the
/// dialog in every attached client, or their chat view keeps it open and hides later questions.
#[tokio::test]
async fn answer_question_dismisses_the_dialog_in_attached_clients() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "remote-answer",
        "ask_questions",
        json!({"blocking":true,"questions":[{"question":"Answered elsewhere?"}]}),
        None,
    )
    .await;
    let dialog = daemon_event(&mut client, |event| event["event"]["method"] == "questions").await["event"].clone();
    let pending = daemon_event(&mut inbox, |event| {
        event["question"]["toolCallId"] == "remote-answer" && event["question"]["state"] == "pending"
    })
    .await;
    let mut frame = json!({"id":"answer","type":"answer_question","questionId":pending["question"]["questionId"],"answers":{"Answered elsewhere?":"[image 1]"},"images":[{"question":"Wrong question","mimeType":"image/png","data":"YWJj"}]});
    assert_eq!(
        daemon_request(&mut inbox, frame.clone()).await["error"]["code"],
        "invalid_answer"
    );
    frame["images"][0]["question"] = json!("Answered elsewhere?");
    let answered = daemon_data(daemon_request(&mut inbox, frame.clone()).await);
    assert_eq!(answered["delivery"], "accepted");
    frame["images"][0]["data"] = json!("ZGVm");
    assert_eq!(
        daemon_request(&mut inbox, frame).await["error"]["code"],
        "already_resolved"
    );
    let (request, _) = provider.request().await;

    reply_with_tool(
        request,
        "finish",
        "end_turn",
        json!({"reason":"done"}),
        Some("Answered."),
    )
    .await;
    let first = daemon_event(&mut client, |event| {
        event["event"]["type"] == "extension_ui_dismiss" || event["event"]["type"] == "agent_end"
    })
    .await;
    assert_eq!(
        first["event"],
        json!({"type":"extension_ui_dismiss","id":dialog["id"]}),
        "the controller must receive the dismissal before the turn ends"
    );
    let event = daemon_event(&mut client, |event| {
        event["event"]["type"] == "tool_execution_end" && event["event"]["toolCallId"] == "remote-answer"
    })
    .await;
    assert_eq!(event["event"]["result"]["content"][1]["data"], "YWJj");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_worker_exit_cancels_pending_question() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "exit-question",
        "ask_questions",
        json!({"blocking":true,"questions":[{"question":"Still there?"}]}),
        None,
    )
    .await;
    let pending = daemon_event(&mut inbox, |frame| {
        frame["question"]["toolCallId"] == "exit-question" && frame["question"]["state"] == "pending"
    })
    .await;
    let question = pending["question"]["questionId"].clone();
    let before = daemon_data(daemon_request(&mut inbox, json!({"id":"before","type":"list_questions"})).await);
    assert_eq!(before["questions"].as_array().unwrap().len(), 1);
    assert_eq!(before["questions"][0]["questionId"], question);
    crash_fixture_worker(&fixture, &session);
    let cancelled = daemon_event(&mut inbox, |frame| {
        frame["question"]["questionId"] == question && frame["question"]["state"] != "pending"
    })
    .await;
    assert_eq!(cancelled["question"]["state"], "cancelled");
    let after = daemon_data(daemon_request(&mut inbox, json!({"id":"after","type":"list_questions"})).await);
    assert_eq!(after["questions"], json!([]));
    assert_session_command_errors(
        &mut inbox,
        [
            (
                json!({"type":"answer_question","questionId":question,"answers":{"Still there?":1}}),
                "invalid_answer",
                "Every answer must be text".to_owned(),
            ),
            (
                json!({"type":"answer_question","questionId":question,"answers":{"Still there?":"Yes"}}),
                "not_found",
                "Question not found".to_owned(),
            ),
        ],
    )
    .await;
    fixture.stop(&mut server).await;
}

fn assert_no_other_pending(event: &serde_json::Value, question_id: &serde_json::Value) {
    assert!(
        !(event["question"]["state"] == "pending" && event["question"]["questionId"] != *question_id),
        "an answered dialog reappeared under another id: {event}"
    );
}

pub(super) async fn answer_question_dialog(
    fixture: &RealDaemonFixture,
    inbox: &mut tokio::io::BufReader<UnixStream>,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    question_id: &serde_json::Value,
    dialog_id: &serde_json::Value,
    supervisor_host: Option<&str>,
) {
    use serde_json::json;
    if supervisor_host == Some("local") {
        assert_escalated_dialog_is_the_only_listed_question(fixture, inbox, client, session, question_id, dialog_id)
            .await;
        let answered = daemon_data(daemon_request(client, json!({"id":"answer-direct","type":"answer_question","questionId":question_id,"answers":{"Answered here?":"Yes"}})).await);
        assert_eq!(answered["delivery"], "accepted");
        assert_session_command_errors(
            client,
            [(
                json!({"type":"answer_question","questionId":question_id,"answers":{"Answered here?":"No"}}),
                "already_resolved",
                "Question was answered with different values".to_owned(),
            )],
        )
        .await;
    } else {
        daemon_rpc(
            client,
            session,
            json!({"type":"extension_ui_response","id":dialog_id,"answers":{"Answered here?":"Yes"}}),
        )
        .await;
    }
}

pub(super) fn assert_supervisor_question_answer_recorded(fixture: &RealDaemonFixture) {
    use pi_coding_agent::core::session_control_db::{SupervisorRequestStatus, read_supervisor_request};
    let stored = read_supervisor_request(fixture.db(), 1).unwrap().unwrap();
    assert_eq!(stored.status, SupervisorRequestStatus::Cancelled);
    let response = stored.response.expect("local dialog answer is recorded");
    assert_eq!(
        response.get("kind").and_then(pi_js_compat::js_json::JsValue::as_string),
        Some(&"answer".into())
    );
    assert_eq!(
        response
            .get("answeredBy")
            .and_then(pi_js_compat::js_json::JsValue::as_string),
        Some(&"local".into())
    );
    let answer = response
        .get("answers")
        .and_then(|answers| answers.get("Answered here?"))
        .expect("local answer is stored");
    assert_eq!(
        answer.get("answer"),
        Some(&pi_js_compat::js_json::JsValue::String("Yes".into()))
    );
    assert_eq!(answer.get("reason"), Some(&JsValue::String("".into())));
}

pub(super) fn configure_supervisor_fixture(fixture: &RealDaemonFixture, host: &str) {
    use serde_json::json;
    let path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut supervisor = json!({"sessionId":"fixture-supervisor"});
    if !matches!(host, "local" | "local-review") {
        supervisor["host"] = json!(host);
    }
    settings["supervisor"] = supervisor;
    std::fs::write(path, settings.to_string()).unwrap();
}

pub(super) async fn assert_escalated_dialog_is_the_only_listed_question(
    fixture: &RealDaemonFixture,
    inbox: &mut tokio::io::BufReader<UnixStream>,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    direct_id: &serde_json::Value,
    dialog_id: &serde_json::Value,
) {
    use pi_coding_agent::core::session_control_db::{
        SupervisorReplyRoute, claim_next_supervisor_request, complete_supervisor_request,
    };
    use pi_coding_agent::supervisor::mail::send_supervisor_reply;
    use serde_json::json;
    let db = fixture.db();
    let claim = "test-claim".into();
    let request = claim_next_supervisor_request(&db, &claim).unwrap().unwrap();
    assert!(request.payload.get("inbox").is_none());
    complete_supervisor_request(
        &db,
        request.id,
        &claim,
        &json!({"kind":"escalate","reason":"Ask the user"}).into(),
    )
    .unwrap();
    let reply_to = request.reply_to.as_ref().expect("question stores its reply route");
    let route: SupervisorReplyRoute = pi_js_compat::js_json::from_value(reply_to).expect("decode question reply route");
    let reply = pi_js_compat::js_json::parse_lossless(
        json!({"requestKind":"question","response":{"kind":"escalate","reason":"Ask the user"}}).to_string(),
    )
    .expect("serialize Supervisor reply")
    .as_object()
    .expect("Supervisor reply is an object")
    .clone();
    send_supervisor_reply(&db, &"fixture-supervisor".into(), &route, &reply).unwrap();

    let update = tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(client, |event| event["event"]["type"] == "extension_ui_update"),
    )
    .await
    .expect("RPC escalation update reaches the session client");
    assert_eq!(
        update["event"],
        json!({"type":"extension_ui_update","id":dialog_id,"review":"escalated"})
    );
    let changed = tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(inbox, |event| {
            event["type"] == "question_updated"
                && event["question"]["questionId"].as_str() == direct_id.as_str()
                && event["question"]["review"] == "escalated"
        }),
    )
    .await
    .expect("server publishes the escalated direct-question summary");
    assert_eq!(changed["question"]["sessionId"], session["sessionId"]);

    let list = daemon_data(daemon_request(inbox, json!({"id":"list","type":"list_questions"})).await);
    let questions = list["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0]["questionId"].as_str(), direct_id.as_str());
    assert_eq!(questions[0]["review"], "escalated");
    assert_eq!(questions[0]["sessionId"], session["sessionId"]);
    let stored_answer = daemon_request(
        client,
        json!({
            "id":"answer-store",
            "type":"answer_question",
            "questionId":format!("a{}",request.id),
            "answers":{"Answered here?":"No"}
        }),
    )
    .await;
    assert_eq!(stored_answer["success"], false);
    assert_eq!(stored_answer["error"]["code"], "not_found");
}

/// The Inbox shows an open secret prompt as a pointer to its session, and never its value.
#[tokio::test]
async fn open_secret_prompt_is_listed_until_it_is_answered_and_again_after_a_restart() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let secret_path = fixture.path("work/private/key");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = connect_inbox(&fixture).await;
    let empty = daemon_data(daemon_request(&mut inbox, json!({"id":"empty","type":"list_questions"})).await);
    assert_eq!(empty["secretPrompts"], json!([]));

    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask a secret."}),
    )
    .await;
    let (request, _) = provider.request().await;
    let arguments = json!({"path":secret_path,"label":"Fixture passphrase"});
    reply_with_tool(request, "secret-call", "ask_secret", arguments, None).await;
    let dialog = daemon_event(&mut client, |event| event["event"]["method"] == "input").await["event"].clone();
    let opened = daemon_event(&mut inbox, |event| event["type"] == "secret_prompts_updated").await;
    let prompt = &opened["secretPrompts"][0];
    assert!(prompt["createdAt"].as_str().unwrap().ends_with('Z'), "{prompt}");
    assert_eq!(
        opened["secretPrompts"],
        json!([{"sessionId":session["sessionId"],"dialogId":dialog["id"],"title":"Fixture passphrase",
            "createdAt":prompt["createdAt"]}])
    );
    let listed = daemon_data(daemon_request(&mut inbox, json!({"id":"open","type":"list_questions"})).await);
    assert_eq!(listed["secretPrompts"], opened["secretPrompts"]);
    assert_eq!(listed["questions"], json!([]));
    assert_eq!(listed["revision"], opened["revision"]);
    let answer = json!({"id":"answer","type":"answer_question","questionId":dialog["id"],
        "answers":{"Fixture passphrase":"typed"}});
    assert_eq!(daemon_request(&mut inbox, answer).await["error"]["code"], "not_found");
    drop((client, inbox));
    fixture.stop(&mut server).await;

    let (mut server, mut client) = fixture.start().await;
    let mut inbox = connect_inbox(&fixture).await;
    let mut listed = daemon_data(daemon_request(&mut inbox, json!({"id":"again","type":"list_questions"})).await);
    if listed["secretPrompts"] == json!([]) {
        listed = daemon_event(&mut inbox, |event| event["type"] == "secret_prompts_updated").await;
    }
    let reopened = &listed["secretPrompts"][0];
    assert_eq!(reopened["sessionId"], session["sessionId"]);
    assert_eq!(reopened["title"], "Fixture passphrase");
    assert_ne!(reopened["dialogId"], dialog["id"]);

    let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let restored =
        owned_restore::wait_for_session_status(&mut client, session["sessionId"].as_str().unwrap(), "running").await;
    let answer = json!({"type":"extension_ui_response","id":reopened["dialogId"],"value":"fixture-value"});
    daemon_rpc(&mut client, &restored, answer).await;
    let closed = daemon_event(&mut inbox, |event| {
        assert!(!event.to_string().contains("fixture-value"), "{event}");
        event["type"] == "secret_prompts_updated"
    })
    .await;
    assert_eq!(closed["secretPrompts"], json!([]));
    let (request, _) = provider.request().await;
    assert_eq!(std::fs::read_to_string(&secret_path).unwrap(), "fixture-value\n");
    reply_with_tool(request, "done", "end_turn", json!({"reason":"done"}), Some("Saved.")).await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn secret_prompt_of_a_stopped_worker_leaves_the_list() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let mut inbox = connect_inbox(&fixture).await;
    daemon_data(daemon_request(&mut inbox, json!({"id":"list","type":"list_questions"})).await);
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask a secret."}),
    )
    .await;
    let (request, _) = provider.request().await;
    let arguments = json!({"path":fixture.path("work/private/key"),"label":"Fixture passphrase"});
    reply_with_tool(request, "secret-call", "ask_secret", arguments, None).await;
    let opened = daemon_event(&mut inbox, |event| event["type"] == "secret_prompts_updated").await;
    assert_eq!(opened["secretPrompts"].as_array().unwrap().len(), 1);
    let stop = json!({"id":"stop","type":"stop_session","sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, stop).await);
    let closed = daemon_event(&mut inbox, |event| event["type"] == "secret_prompts_updated").await;
    assert_eq!(closed["secretPrompts"], json!([]));
    fixture.stop(&mut server).await;
}

async fn connect_inbox(fixture: &RealDaemonFixture) -> tokio::io::BufReader<UnixStream> {
    let socket = fixture.path("runtime/pi/server.sock");
    tokio::io::BufReader::new(UnixStream::connect(socket).await.unwrap())
}
