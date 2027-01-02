use super::*;

#[tokio::test]
async fn blocking_question_screenshot_reaches_tool_content() {
    let mut ui = Ui::new(vec![keys(&["\x16", "\r"])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let result = AskQuestionsTool::new()
        .execute(
            "image-answer".into(),
            json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
            None,
            None,
            Some(ctx(ui).await),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("[image 1]"));
    assert!(result.content.iter().any(|block| matches!(block,
        pi_ai::types::TextOrImageContent::Image(image) if &*image.data == "aW1hZ2U=" && image.mime_type == "image/png"
    )));
}

#[tokio::test]
async fn question_paste_without_image_keeps_text_and_reports_warning() {
    let ui = Ui::new(vec![keys(&["typed answer", "\x16", "\r"])]);
    let result = AskQuestionsTool::new()
        .execute(
            "no-image".into(),
            json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
            None,
            None,
            Some(ctx(ui.clone()).await),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("typed answer"));
    assert_eq!(result.content.len(), 1);
    assert!(
        ui.seen
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("No image in clipboard"))
    );
}

#[tokio::test]
async fn question_other_limits_screenshots_and_discards_cancelled_draft() {
    let mut ui = Ui::new(vec![keys(&[
        "\x1b[B", "\x1b[B", "\r", "\x16", "\x16", "\x16", "\x16", "\x16", "\x1b", "\r", "\x16", "\r",
    ])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let result = AskQuestionsTool::new().execute(
        "other".into(), json!({"blocking":true,"questions":[{"question":"Screenshot?","options":[{"label":"One"},{"label":"Two"}]}]}),
        None, None, Some(ctx(ui.clone()).await), None,
    ).await.unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("[image 1]"));
    assert_eq!(result.content.len(), 2);
    assert!(
        ui.seen
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("Maximum 4 images per answer"))
    );
}

#[test]
fn ask_questions_notification_uses_explicit_sdk_session() {
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    executable_script::write_executable_script(
        &bin.join("notify-send"),
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$PI_ASK_NOTIFY_LOG\"\nprintf '42\\n'\n",
    );
    executable_script::write_executable_script(&bin.join("setsid"), "#!/bin/sh\nexec \"$@\"\n");
    executable_script::write_executable_script(&bin.join("busctl"), "#!/bin/sh\nexit 0\n");
    let log = directory.path().join("notify.log");
    let env = [
        ("XDG_CONFIG_HOME", directory.path().as_os_str().to_owned()),
        (
            "CARGO_MANIFEST_DIR",
            std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"),
        ),
        ("PATH", std::ffi::OsString::from(bin.to_string_lossy().into_owned())),
        (
            "PI_ASK_NOTIFY_LOG",
            std::ffi::OsString::from(log.to_string_lossy().into_owned()),
        ),
    ];
    env_probe::run_probe("ask_questions_tool::ask_questions_notification_probe_child", &env);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let sent = loop {
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        if sent.lines().count() >= 4 || std::time::Instant::now() >= deadline {
            break sent;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut hints = sent
        .lines()
        .map(|line| {
            assert!(line.contains("SDK Session: Pi question needs input"), "{line}");
            line.split_whitespace().find(|arg| arg.starts_with("--hint="))
        })
        .collect::<Vec<_>>();
    hints.sort();
    assert_eq!(
        hints,
        [
            None,
            Some("--hint=boolean:suppress-sound:true"),
            Some("--hint=string:sound-name:message-new-instant"),
            Some("--hint=string:sound-name:message-new-instant")
        ]
    );
}

#[tokio::test]
async fn explicit_boolean_is_required_before_ui_or_question_validation() {
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .build()
        .await
        .1;
    for blocking in [None, Some(Value::Null), Some(json!("true")), Some(json!(0))] {
        let mut params = json!({"questions":[]});
        if let Some(blocking) = blocking {
            params["blocking"] = blocking;
        }
        let error = AskQuestionsTool::new()
            .execute("id".into(), json!(params), None, None, Some(context.clone()), None)
            .await
            .unwrap_err();
        assert_eq!(error.message, "ask_questions requires explicit blocking: true or false");
    }
}

#[tokio::test]
async fn nonblocking_answers_and_cancellation_arrive_via_correlated_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let mut ui = Ui::new(vec![keys(&["answer", "\x16", "\r"]), keys(&["\u{1b}"])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let controller = AbortController::new();
    controller.abort(None);
    let signal = controller.signal();
    let context = tool_context::TestContextBuilder::new(root, tool_context::persisted_session(root, root, "session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(&db)
        .build()
        .await
        .1;
    for id in ["one", "two"] {
        let result = AskQuestionsTool::new()
            .execute(
                id.into(),
                json!({"blocking":false,"questions":[{"question":"Free?"}]}),
                Some(signal.clone()),
                None,
                Some(context.clone()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.details.as_ref().unwrap()["queued"], json!(true));
        assert_eq!(result.details.as_ref().unwrap()["requestId"], json!(id));
    }
    for _ in 0..100 {
        if list_runtime_mailbox_messages(&db).unwrap().len() == 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let messages = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].store_ref.message_id, "ask_questions:one");
    assert_eq!(
        messages[0].body,
        "User answered questions (request one):\n- Free? → answer [image 1]\nAttachment 1: Free?"
    );
    assert_eq!(messages[0].images[0].data, "aW1hZ2U=");
    assert_eq!(messages[0].images[0].question, "Free?");
    assert!(messages[1].images.is_empty());
    assert_eq!(messages[1].body, "Questions cancelled (request two)\n");
    let session = JsString::from("session");
    assert_eq!(
        read_queued_question_request_id(&messages[0], &session),
        Some("one".into())
    );
    assert_eq!(
        read_queued_question_answers(&messages[0], &session),
        Some(messages[0].body.clone())
    );
    assert_eq!(
        read_queued_question_request_id(&messages[1], &session),
        Some("two".into())
    );
    assert_eq!(read_queued_question_answers(&messages[1], &session), None);
}

// The sandbox temp directory can be inside the enclosing checkout.
fn isolated_question_repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success()
    );
    dir
}

fn first_text(content: &[pi_ai::types::TextOrImageContent]) -> String {
    match &content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.to_utf8().unwrap(),
        other => panic!("expected text, got {other:?}"),
    }
}

#[tokio::test]
async fn supervisor_answer_wins_the_open_panel_and_keeps_answer_metadata() {
    let dir = isolated_question_repository();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let params = json!({
        "blocking":true,
        "questions":[{"question":"Question?","options":[{"label":"One","preview":"first preview"},{"label":"Two"}]}],
        "metadata":{"origin":"question-test"}
    });
    let running_context = context.clone();
    let task = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "supervisor-answer".into(),
                params,
                None,
                None,
                Some(running_context),
                None,
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("local panel opened");

    let request = wait_for_question_request(&db).await;
    assert_eq!(request.sender_session_id, session);
    assert_eq!(
        request.project_id,
        std::path::Path::new(root).file_name().unwrap().to_str().unwrap()
    );
    let route = supervisor_question_route(&request);
    assert_eq!(route.session_id, session);
    assert!(route.agent_id.is_none());
    assert_eq!(route.request_id, "supervisor-answer");
    assert!(route.host.is_none());
    assert_eq!(request.kind, SupervisorRequestKind::Question);
    assert_eq!(request.status, SupervisorRequestStatus::Claimed);
    assert_eq!(request.deadline_at, "9999-12-31T23:59:59.999Z");
    assert_eq!(request.payload["blocking"], json!(true));
    assert_eq!(
        request.payload["questions"][0]["options"][0]["preview"],
        json!("first preview")
    );
    assert!(request.payload.get("metadata").is_none());
    let escalation = json!({"kind":"escalate","reason":"Please choose locally"});
    send_supervisor_question_reply(&db, &request, &escalation);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.notification_received.notified())
        .await
        .expect("Supervisor escalation notified the user");
    assert_eq!(
        ui.notifications.lock().unwrap().as_slice(),
        &[(
            JsString::from("The Supervisor asked the user to answer: Please choose locally"),
            Some(NotifyType::Info),
        )]
    );
    let response = json!({"kind":"answer","answers":{"Question?":{"answer":"blue","reason":"evidence","images":[{"question":"Question?","data":"aW1hZ2U=","mimeType":"image/png"}]}}});
    answer_supervisor_question(&db, &request, &response);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.dismissed.notified())
        .await
        .expect("Supervisor reply dismissed the panel");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("question tool completed")
        .unwrap()
        .unwrap();
    let text = first_text(&result.content);
    assert!(
        text.contains("The Supervisor answers for the user. Act on this answer"),
        "{text}"
    );
    let details = result.details.unwrap();
    assert_eq!(details["answers"]["Question?"], json!("blue (Supervisor: evidence)"));
    assert_eq!(details["answeredBy"], json!("supervisor"));
    assert_eq!(details["metadata"]["origin"], json!("question-test"));
    assert!(
        result
            .content
            .iter()
            .any(|block| matches!(block, pi_ai::types::TextOrImageContent::Image(image) if &*image.data == "aW1hZ2U="))
    );
    assert_eq!(
        read_supervisor_request(&db, request.id).unwrap().unwrap().status,
        SupervisorRequestStatus::Completed
    );
}

#[tokio::test]
async fn escalated_user_screenshot_reaches_asking_tool() {
    use pi_coding_agent::core::question_answers::answer_question_as_user;
    use pi_coding_agent::core::session_control_db::QuestionAnswerImage;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    let kb = directory.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&kb.to_str().unwrap().into()).await;
    let db = get_control_db_path(root);
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let task = tokio::spawn(AskQuestionsTool::new().execute(
        "escalated-image".into(),
        json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
        None,
        None,
        Some(context),
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .unwrap();
    let request = wait_for_question_request(&db).await;
    answer_supervisor_question(&db, &request, &json!({"kind":"escalate","reason":"Ask user"}));
    let image = QuestionAnswerImage {
        question: "Screenshot?".into(),
        mime_type: "image/png".into(),
        data: "aW1hZ2U=".into(),
    };
    let answers = json!({"Screenshot?":"[image 1]"});
    let stored = answer_question_as_user(
        &db,
        &"supervisor-session".into(),
        request.id,
        answers.as_object().unwrap(),
        std::slice::from_ref(&image),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        stored.response.unwrap()["answers"]["Screenshot?"]["images"],
        json!([image])
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.details.unwrap()["answeredBy"], json!("user"));
    assert!(
        result
            .content
            .contains(&pi_ai::types::TextOrImageContent::Image(image.content()))
    );
}

#[tokio::test]
async fn queued_supervisor_answer_settles_before_an_earlier_panel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let first_context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .build()
        .await
        .1;
    let second_context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let first_params = json!({"blocking":true,"questions":[{"question":"First?"}]});
    let first = tokio::spawn(AskQuestionsTool::new().execute(
        "first-panel".into(),
        first_params,
        None,
        None,
        Some(first_context),
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("earlier panel opened");

    let second_params = json!({"blocking":true,"questions":[{"question":"Queued?"}]});
    let second = tokio::spawn(AskQuestionsTool::new().execute(
        "queued-supervisor-answer".into(),
        second_params,
        None,
        None,
        Some(second_context),
        None,
    ));
    let request = wait_for_question_request(&db).await;
    answer_supervisor_question(
        &db,
        &request,
        &json!({"kind":"answer","answers":{"Queued?":{"answer":"blue","reason":"evidence"}}}),
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .expect("queued Supervisor answer must not wait for the earlier panel")
        .unwrap()
        .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["answeredBy"], json!("supervisor"));
    assert_eq!(
        result.details.unwrap()["answers"]["Queued?"],
        json!("blue (Supervisor: evidence)")
    );
    assert_eq!(ui.panels.lock().unwrap().len(), 1);

    ui.settle();
    tokio::time::timeout(std::time::Duration::from_secs(5), first)
        .await
        .expect("earlier panel completed")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn local_answer_withdraws_the_supervisor_question_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let ui = Ui::new(vec![keys(&["\r"])]);
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, "main-session"))
        .mode(ExtensionMode::Tui)
        .ui(ui)
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let params = json!({
        "blocking":true,
        "questions":[{"question":"Question?","options":[{"label":"One","preview":"first preview"},{"label":"Two"}]}],
        "metadata":{"origin":"question-test"}
    });
    let result = AskQuestionsTool::new()
        .execute("local-answer".into(), params, None, None, Some(context), None)
        .await
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(details["answers"]["Question?"], json!("One"));
    assert_eq!(details["metadata"]["origin"], json!("question-test"));

    let request = read_supervisor_request(&db, 1)
        .unwrap()
        .expect("posted Supervisor question");
    assert_eq!(request.kind, SupervisorRequestKind::Question);
    assert_eq!(request.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(request.deadline_at, "9999-12-31T23:59:59.999Z");
    assert_eq!(
        request.payload["questions"][0]["options"][0]["preview"],
        json!("first preview")
    );
    assert_eq!(request.payload["inbox"], json!(true));
    let response = request.response.expect("withdrawal response");
    assert_eq!(
        response,
        json!({
            "kind":"answer",
            "answers":{"Question?":{"answer":"One","reason":""}},
            "answeredBy":"local"
        })
    );
}

#[tokio::test]
async fn blocking_abort_withdraws_the_supervisor_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, "main-session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let controller = AbortController::new();
    let signal = controller.signal();
    let params = json!({"blocking":true,"questions":[{"question":"Question?"}]});
    let task = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "aborted-question".into(),
                params,
                Some(signal),
                None,
                Some(context),
                None,
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("local panel opened");
    let request = wait_for_question_request(&db).await;
    controller.abort(None);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.dismissed.notified())
        .await
        .expect("abort dismissed the panel");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("aborted question tool completed")
        .unwrap()
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(details["cancelled"], json!(true));
    assert_eq!(details["answers"], json!({}));
    let request = read_supervisor_request(&db, request.id).unwrap().unwrap();
    assert_eq!(request.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        request.response.unwrap()["reason"],
        json!("The question was closed without an answer")
    );
}

#[tokio::test]
async fn nonblocking_supervisor_setup_failure_notifies_and_reaches_the_inbox() {
    const FAILURE: &str = "Questions failed (request bad-project): Expected double-quoted property name in JSON at position 14 (line 1 column 15)";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let kb = dir.path().join("private-kb");
    let config = kb.join("memory/supervisor/projects.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, r#"{"project":{},}"#).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().unwrap())).await;
    let db = get_control_db_path(root);
    let session = JsString::from("main-session");
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::persisted_session(root, root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let result = AskQuestionsTool::new()
        .execute(
            "bad-project".into(),
            json!({"blocking":false,"questions":[{"question":"Which day?"}]}),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("Supervisor setup failure must not reject the queued call");
    assert_eq!(
        js_json::to_value(&result.content).unwrap(),
        json!([{"type":"text","text":"Questions queued (request bad-project). Continue independent work; answers will arrive in your inbox."}])
    );
    let details = result.details.unwrap();
    assert_eq!(details["queued"], json!(true));
    assert_eq!(details["requestId"], json!("bad-project"));

    let message = wait_for_queued_reply(&db, "ask_questions:bad-project").await;
    assert_eq!(message.body, FAILURE);
    assert_eq!(
        read_queued_question_request_id(&message, &session),
        Some("bad-project".into())
    );
    assert_eq!(
        ui.notifications.lock().unwrap().as_slice(),
        &[(FAILURE.into(), Some(NotifyType::Error))]
    );
    assert!(
        ui.panels.lock().unwrap().is_empty(),
        "setup failed before opening the panel"
    );
}
