use crate::shared_bundled as bundled;

use pi_coding_agent::bundled_extensions::goal::goal_review_evidence::{
    ActiveAgentEvidenceReader, AppendUserMessage, GoalReviewEvidenceController, USER_MESSAGE_ENTRY,
    create_goal_review_evidence_controller,
};
use pi_coding_agent::bundled_extensions::goal::goal_state::{clear_goal, load_or_migrate_active_goal, save_goal};
use pi_coding_agent::bundled_extensions::goal::goal_types::{
    Goal, GoalReviewInput, GoalReviewKind, GoalSupervisorResponse,
};
use pi_coding_agent::core::extensions::types::RuntimeMailboxEvent;
use pi_coding_agent::core::session_manager::SharedSessionManager;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
#[tokio::test]
async fn rejected_steers_and_follow_up_leave_no_goal_evidence_after_disk_recovery() {
    use pi_ai::providers::faux::{FauxAssistantMessageOptions, faux_assistant_message, faux_provider};
    use pi_ai::request::BoxFuture;
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::bundled_extensions::goal::goal_types::GoalExtensionOptions;
    use pi_coding_agent::core::auth_storage::AuthStorage;
    use pi_coding_agent::core::extensions::types::{
        BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionContext, HandlerError, InputEvent,
        InputEventResult,
    };
    use pi_coding_agent::core::model_registry::ModelRegistry;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionManager};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::Duration;
    use tokio::sync::Notify;

    let dir = tempfile::tempdir().unwrap();
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let faux = faux_provider(Default::default());
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory([(
        "faux",
        serde_json::json!({"type": "api_key", "key": "test-key"}),
    )]))
    .unwrap();
    crate::shared_scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let inline = |factory| InlineExtension::Factory {
        extension_path: None,
        factory,
    };
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model: faux.get_model(None),
        model_registry: Some(registry),
        session_manager: Some(SessionManager::create(&cwd, Some(&cwd), None).unwrap()),
        no_supervisor: Some(true),
        extension_factories: vec![
            inline(goal_extension_factory(GoalExtensionOptions::default())),
            inline(Arc::new({
                let started = started.clone();
                let resume = resume.clone();
                move |api| {
                    let started = started.clone();
                    let resume = resume.clone();
                    api.on_before_agent_start(move |event: BeforeAgentStartEvent, _ctx: ExtensionContext| {
                        let started = started.clone();
                        let resume = resume.clone();
                        Box::pin(async move {
                            if event.prompt == "Start the run" {
                                started.notify_one();
                                resume.notified().await;
                            }
                            Ok(None)
                        })
                            as BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
                    })
                    .unwrap();
                    api.on_input(|event: InputEvent, _ctx: ExtensionContext| {
                        Box::pin(async move {
                            Ok((event.text == "Raw follow-up").then(|| InputEventResult::Transform {
                                text: "Transformed follow-up".into(),
                                images: None,
                            }))
                        }) as BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
                    })
                    .unwrap();
                    Box::pin(async { Ok(()) })
                }
            })),
        ],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.bind_extensions(Default::default()).await.unwrap();
    faux.set_responses(vec![
        faux_assistant_message("OK", FauxAssistantMessageOptions::default())
            .into();
        3
    ]);

    let transcript = session.session_file().unwrap();
    let path = dir.path().join(transcript.to_utf8().unwrap());
    let backup = dir.path().join("transcript.before-enospc");
    let probe = async {
        started.notified().await;
        assert!(session.is_streaming());
        fs::rename(&path, &backup).unwrap();
        symlink("/dev/full", &path).unwrap();
        for text in ["Rejected steer 1", "Rejected steer 2", "Rejected steer 3"] {
            let error = session.steer(text, None).await.unwrap_err();
            assert!(error.message().contains("ENOSPC"), "{error}");
        }
        let error = session.follow_up("Rejected follow-up", None).await.unwrap_err();
        assert!(error.message().contains("ENOSPC"), "{error}");
        assert_eq!(session.pending_message_count(), 0);
        fs::rename(&backup, &path).unwrap();

        session.steer("Accepted steer", None).await.unwrap();
        session.follow_up("Raw follow-up", None).await.unwrap();
        assert_eq!(session.get_follow_up_messages(), ["Transformed follow-up"]);
        resume.notify_one();
    };
    let (prompt, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(session.prompt("Start the run", Default::default()), probe)
    })
    .await
    .expect("the active run and the disk recovery probe finish");
    prompt.unwrap();
    session.dispose();

    let reopened = SessionManager::open_read_only(&transcript, None).unwrap();
    let evidence: Vec<_> = reopened
        .get_entries()
        .iter()
        .filter_map(|entry| {
            let known = entry.known();
            let Some(KnownSessionEntry::Custom(custom)) = known.as_deref() else {
                return None;
            };
            (custom.custom_type == USER_MESSAGE_ENTRY).then(|| custom.data.clone().unwrap())
        })
        .collect();
    assert_eq!(
        evidence,
        [json!("Start the run"), json!("Accepted steer"), json!("Raw follow-up")]
    );
}

/// A controller as a new Pi process creates it: it knows only what the session has stored.
fn start_controller(manager: &SharedSessionManager, payloads: &Arc<Mutex<Vec<Value>>>) -> GoalReviewEvidenceController {
    let recorded = payloads.clone();
    let entries = manager.clone();
    let append_user_message: AppendUserMessage = Arc::new(move |text| {
        pi_coding_agent::core::session_manager::lock_session_manager(&entries)
            .append_custom_entry(&USER_MESSAGE_ENTRY.into(), Some(Value::String(text)))
            .unwrap();
        Ok(())
    });
    let list_active_agents: ActiveAgentEvidenceReader = Arc::new(|| Box::pin(async { Ok(Vec::new()) }));
    create_goal_review_evidence_controller(
        Arc::new(move |input| {
            recorded.lock().unwrap().push(Value::Object(input.payload));
            Box::pin(async {
                Ok(GoalSupervisorResponse::Error {
                    display_id: None,
                    reason: "fixture".into(),
                })
            })
        }),
        list_active_agents,
        append_user_message,
    )
}

async fn run_case(steps: &Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let options = bundled::HarnessOptions::new(cwd);
    let shared_manager = options.session_manager.clone();
    let harness = bundled::Harness::new(
        Vec::new(),
        pi_coding_agent::core::extensions::create_extension_runtime(),
        options,
    )
    .await;
    let ctx = harness.context();
    let manager = ctx.session_manager().unwrap();
    let payloads = Arc::new(Mutex::new(Vec::<Value>::new()));
    let start_controller = || start_controller(&shared_manager, &payloads);
    let mut controller = start_controller();
    let mut snapshots = Vec::new();
    let mut reviewed_goal: Option<Goal> = None;
    let mut count = 0;
    for step in steps.as_array().unwrap() {
        let mut review = Value::Null;
        match step["op"].as_string().unwrap().to_utf8().unwrap().as_str() {
            "goal" => {
                let goal: Option<Goal> = pi_js_compat::js_json::from_value(&step["goal"]).unwrap();
                match goal {
                    Some(goal) => save_goal(&manager, &goal).unwrap(),
                    None => {
                        clear_goal(&JsString::from(cwd), &manager).unwrap();
                    }
                }
            }
            "session" => {
                use pi_coding_agent::core::session_manager::{NewSessionOptions, lock_session_manager};
                lock_session_manager(&shared_manager)
                    .new_session(Some(NewSessionOptions {
                        id: step["id"].as_string().cloned(),
                        ..Default::default()
                    }))
                    .unwrap();
            }
            "restart" => controller = start_controller(),
            "input" => controller
                .append_input(&pi_js_compat::js_json::from_value(&step["event"]).unwrap(), &ctx)
                .unwrap(),
            "tool" => controller
                .append_tool_result(&pi_js_compat::js_json::from_value(&step["event"]).unwrap(), &ctx)
                .unwrap(),
            "mailbox" => {
                let mut event: RuntimeMailboxEvent = pi_js_compat::js_json::from_value(&step["event"]).unwrap();
                let session_id = manager.get_session_id();
                event.message.sender.session_id = session_id.clone();
                event.message.recipient.session_id = session_id;
                controller.append_mailbox_message(&event, &ctx).unwrap();
            }
            "review" => {
                reviewed_goal = load_or_migrate_active_goal(&cwd.into(), &manager).unwrap();
                let reviewed = (controller.review)(GoalReviewInput {
                    kind: GoalReviewKind::GoalIdleReview,
                    ctx: ctx.clone(),
                    payload: step["payload"].as_object().cloned().unwrap_or_default(),
                })
                .await
                .unwrap();
                count = reviewed.evidence_count;
                review = json!({"decision": reviewed.decision, "evidenceCount": reviewed.evidence_count});
            }
            "consume" => controller
                .consume(
                    &ctx,
                    reviewed_goal.as_ref().unwrap(),
                    step["count"].as_f64().map_or(count, |count| count as usize),
                )
                .unwrap(),
            _ => panic!("unknown op"),
        }
        let goal = load_or_migrate_active_goal(&cwd.into(), &manager).unwrap();
        snapshots.push(json!({"goal": goal, "review": review, "payloads": payloads.lock().unwrap().clone()}));
    }
    json!(snapshots)
}

fn input(source: &str, text: impl Into<JsString>) -> Value {
    json!({"op": "input", "event": {"source": source, "text": text.into()}})
}

fn tool(name: &str, content: Value, details: Value, is_error: bool, arguments: Value) -> Value {
    json!({"op": "tool", "event": {"toolName": name, "toolCallId": "tool", "content": content, "details": details, "isError": is_error, "input": arguments}})
}

fn mailbox(message_id: &str, body: &str) -> Value {
    json!({
        "op": "mailbox",
        "event": {"message": {
            "id": 1,
            "recipient": {"agentId": null, "sessionId": "session-one"},
            "sender": {"agentId": null, "sessionId": "session-one"},
            "kind": "reply",
            "body": body,
            "storeRef": {"messageId": message_id, "sessionPath": "/sessions/session-one.jsonl"},
            "status": "pending",
            "createdAt": "2026-11-24T00:00:00.000Z",
            "updatedAt": "2026-11-24T00:00:00.000Z"
        }}
    })
}

#[tokio::test]
async fn native_review_records_answers_and_consumes_only_reviewed_prefix() {
    let goal = json!({"objective": "Fix login", "branch": "main", "createdAt": "2026-10-25T00:00:00.000Z"});
    let queued = tool(
        "ask_questions",
        json!([{"type": "text", "text": "questions queued"}]),
        json!({"queued": true, "requestId": "yes", "questions": [{"question": "Which route?"}]}),
        false,
        json!({}),
    );
    let answer = "User answered questions (request yes):\n- Which route? → /login";
    let text = json!([{"type": "text", "text": "blocking answer"}]);
    let snapshots = run_case(&json!([
        {"op": "goal", "goal": goal}, input("interactive", "initial"),
        input("extension", "ignore"), input("interactive", ""),
        queued,
        {"op": "review", "payload": {"objective": "Fix login"}},
        mailbox("ask_questions:yes", answer),
        mailbox("ask_questions:cancel", "Questions cancelled (request cancel)"),
        mailbox("ask_questions:failed", "Questions failed (request failed): error"),
        mailbox("ask_questions:supervisor", "Supervisor answered questions (request supervisor): answer"),
        tool("ask_questions", text.clone(), json!({"answeredBy": "supervisor"}), false, json!({})),
        tool("ask_questions", text.clone(), json!({"cancelled": true}), false, json!({})),
        tool("ask_questions", text.clone(), json!({}), true, json!({})),
        tool("ask_questions", text, json!({}), false, json!({})),
        {"op": "review", "payload": {"openQuestions": ["caller"], "newField": 12}},
        input("interactive", "late evidence"), {"op": "consume"},
        {"op": "review", "payload": {}}, {"op": "consume"},
        {"op": "review", "payload": {"conversationEvents": ["caller"]}}
    ]))
    .await;
    let first = &snapshots[5]["payloads"][0];
    assert_eq!(first["userMessages"], json!(["initial"]));
    assert!(first.get("openQuestions").is_none());
    let second = &snapshots[14]["payloads"][1];
    assert_eq!(second["userMessages"], json!(["initial", answer, "blocking answer"]));
    assert_eq!(second["openQuestions"], json!(["caller"]));
    assert_eq!(second["newField"], json!(12));
    assert_eq!(
        second["conversationEvents"],
        json!([
            {"kind":"user", "text":"initial"}, {"kind":"user", "text":answer}, {"kind":"user", "text":"blocking answer"}
        ])
    );
    assert_eq!(snapshots[14]["review"]["evidenceCount"], json!(3));
    assert_eq!(
        snapshots[16]["goal"]["reviewEvidence"],
        json!([{"kind":"user", "text":"late evidence"}])
    );
    assert_eq!(snapshots[17]["review"]["evidenceCount"], json!(1));
    assert!(snapshots[18]["goal"].get("reviewEvidence").is_none());
    assert_eq!(snapshots[19]["payloads"][3]["conversationEvents"], json!(["caller"]));
}

#[tokio::test]
async fn native_review_retains_latest_twenty_user_messages() {
    let mut steps = Vec::new();
    for index in 0..22 {
        steps.push(input("interactive", format!("request-{index}")));
    }
    steps.push(input("extension", "ignored"));
    steps.push(input("interactive", ""));
    steps.push(tool(
        "ask_questions",
        json!([{"type":"text", "text":"answer"}]),
        json!({}),
        false,
        json!({}),
    ));
    steps.push(json!({"op": "review", "payload": {"conversationEvents": ["caller"]}}));
    let snapshots = run_case(&json!(steps)).await;
    let payload = &snapshots[25]["payloads"][0];
    assert_eq!(
        payload["userMessages"],
        json!([
            "request-3",
            "request-4",
            "request-5",
            "request-6",
            "request-7",
            "request-8",
            "request-9",
            "request-10",
            "request-11",
            "request-12",
            "request-13",
            "request-14",
            "request-15",
            "request-16",
            "request-17",
            "request-18",
            "request-19",
            "request-20",
            "request-21",
            "answer"
        ])
    );
    assert_eq!(payload["conversationEvents"], json!(["caller"]));
}

#[tokio::test]
async fn native_review_keeps_sessions_separate_and_does_not_consume_replaced_goal() {
    let first = json!({"objective":"original", "branch":"main", "createdAt":"2026-10-25T00:00:00.000Z"});
    let replacement = json!({"objective":"replacement", "branch":"main", "createdAt":"2026-10-25T01:00:00.000Z"});
    let snapshots = run_case(&json!([
        {"op":"session", "id":"00000000-0000-4000-8000-000000000001"},
        {"op":"goal", "goal":first}, input("interactive", "one"), {"op":"review", "payload":{}},
        {"op":"goal", "goal":replacement}, input("interactive", "retained"), {"op":"consume"},
        {"op":"session", "id":"00000000-0000-4000-8000-000000000002"},
        input("interactive", "two"), {"op":"review", "payload":{}}
    ]))
    .await;
    assert_eq!(snapshots[3]["payloads"][0]["userMessages"], json!(["one"]));
    assert_eq!(
        snapshots[6]["goal"]["reviewEvidence"],
        json!([{"kind":"user", "text":"retained"}])
    );
    assert_eq!(snapshots[9]["payloads"][1]["userMessages"], json!(["two"]));
}

#[tokio::test]
async fn native_review_keeps_user_messages_after_a_restart() {
    let answer = "User answered questions (request yes):\n- Which route? → /login";
    let mut steps = vec![
        input("interactive", "oldest"),
        input("interactive", "finish everything"),
    ];
    steps.push(mailbox("ask_questions:yes", answer));
    steps.push(input("extension", "another session"));
    steps.push(json!({"op": "restart"}));
    steps.push(json!({"op": "review", "payload": {}}));
    steps.push(json!({"op": "restart"}));
    steps.extend((0..18).map(|index| input("interactive", format!("later-{index}"))));
    steps.push(json!({"op": "review", "payload": {}}));
    let snapshots = run_case(&json!(steps)).await;
    let payloads = &snapshots.as_array().unwrap().last().unwrap()["payloads"];
    assert_eq!(
        payloads[0]["userMessages"],
        json!(["oldest", "finish everything", answer])
    );
    let latest = payloads[1]["userMessages"].as_array().unwrap();
    assert_eq!(latest.len(), 20);
    assert_eq!(latest[0], json!("finish everything"));
    assert_eq!(latest[1], json!(answer));
    assert_eq!(latest[19], json!("later-17"));
}
