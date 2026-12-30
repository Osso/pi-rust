use crate::shared_tool_context as tool_context;

use pi_coding_agent::bundled_extensions::agents_core::runtime::{MultiAgentExtensionOptions, multi_agent_extension};
use pi_coding_agent::core::extensions::{
    ExtensionContext, ToolDefinition, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions, SessionPersistence};
use pi_coding_agent::core::session_control_db::{get_control_db_path, list_runtime_mailbox_messages};
use pi_coding_agent::core::session_manager::lock_session_manager;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use pi_js_compat::{js_json, js_json as json};
use std::sync::Arc;

struct Persistence {
    db: String,
    path: JsString,
}
impl SessionPersistence for Persistence {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.db.as_str().into())
    }
    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.path.clone())
    }
}
struct Fixture {
    _dir: tempfile::TempDir,
    store: Arc<MultiAgentStore>,
    db: String,
    session: pi_coding_agent::core::session_manager::SharedSessionManager,
    ask: ToolDefinition,
    answer: ToolDefinition,
    send: ToolDefinition,
    parent: ToolDefinition,
}
impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().expect("utf-8 test path");
        let session = tool_context::persisted_session(root, root, "parent-session");
        let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
            .to_utf8()
            .expect("fixture control path is scalar");
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        store.set_persistence_session_manager(Some(&Persistence {
            db: db.clone(),
            path: lock_session_manager(&session).get_session_file().unwrap().to_owned(),
        }));
        for (id, parent) in [("child", "main"), ("sibling", "main"), ("grandchild", "child")] {
            let mut agent = pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent(id);
            agent.parent_id = Some(parent.into());
            agent.display_name = id.into();
            agent.lifecycle = pi_coding_agent::core::multi_agent_store::AgentLifecycle::Running;
            agent.transcript = Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                session_id: format!("session-{id}").into(),
                path: None,
                host: None,
            });
            pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
                &db,
                lock_session_manager(&session).get_session_file().unwrap(),
                &JsString::from(id),
                &js_json::to_value(&agent).unwrap(),
            )
            .unwrap();
            store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
        }
        let options = MultiAgentExtensionOptions {
            store: Some(store.clone()),
            ..Default::default()
        };
        let extension = load_extension_from_factory(
            Arc::new(move |pi| {
                let result = multi_agent_extension(pi, &options);
                Box::pin(async move { result })
            }),
            &JsString::from(root),
            Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
            create_extension_runtime(),
            &JsString::from("<questions>"),
        )
        .await
        .unwrap();
        let send = extension
            .read()
            .tools
            .get("send_agent_message")
            .unwrap()
            .definition
            .clone();
        let parent = extension
            .read()
            .tools
            .get("contact_parent")
            .expect("contact_parent registered")
            .definition
            .clone();
        let ask = extension
            .read()
            .tools
            .get("ask_questions")
            .expect("child-aware ask_questions registered")
            .definition
            .clone();
        let answer = extension
            .read()
            .tools
            .get("answer_question")
            .expect("answer_question registered")
            .definition
            .clone();
        Self {
            _dir: dir,
            store,
            db,
            session,
            ask,
            answer,
            send,
            parent,
        }
    }
    async fn context(&self, agent: Option<&str>, requires: bool) -> ExtensionContext {
        let session = if let Some(id) = agent {
            tool_context::in_memory_session("/repo", format!("session-{id}"))
        } else {
            self.session.clone()
        };
        let mut builder = tool_context::TestContextBuilder::new("/repo", session)
            .control_db_path(&self.db)
            .requires_agent_id(requires);
        if let Some(id) = agent {
            builder = builder.agent_id(id);
        }
        builder.build().await.1
    }
}
fn questions(blocking: bool) -> Value {
    json!({"blocking": blocking, "questions": [{"question":"Choose?", "header":"Path", "options":[{"label":"A","description":"first"},{"label":"B"}]}], "metadata":{"trace":1}})
}

#[tokio::test]
async fn child_nonblocking_relays_formatted_request_and_correlates_answers() {
    let f = Fixture::new().await;
    let result = (f.ask.execute)(
        "call-1".into(),
        json!(questions(false)),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    )
    .await
    .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["requestId"], json!("call-1"));
    assert_eq!(result.details.as_ref().unwrap()["queued"], json!(true));
    let requests = f
        .store
        .list_pending_mailbox_messages_for_agent(&JsString::from("main"))
        .unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].thread_id.as_ref(),
        Some(&JsString::from("ask_questions:child:call-1"))
    );
    assert_eq!(
        requests[0].body.as_ref().unwrap(),
        "Child agent child asks (requestId: call-1). The child continues meanwhile.\nReply with answer_question using agentId \"child\" and requestId \"call-1\", answers keyed by exact question text. Ask the user with ask_questions first when you cannot answer.\n\n1. [Path] Choose?\n   Choose one, or give another answer:\n   - A — first\n   - B"
    );
    (f.answer.execute)(
        "answer".into(),
        json!({"agentId":"child", "requestId":"call-1", "answers":{"Choose?":"A"}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .unwrap();
    let messages = list_runtime_mailbox_messages(&f.db).unwrap();
    let answer = messages
        .iter()
        .find(|message| message.store_ref.message_id == "ask_questions:child:call-1")
        .unwrap();
    assert_eq!(
        js_json::parse_lossless(&answer.body).unwrap(),
        json!({"type":"ask_questions_answer", "requestId":"call-1", "answers":{"Choose?":"A"}, "cancelled":false})
    );
    assert_eq!(answer.recipient.session_id, "session-child");
}

#[tokio::test]
async fn child_blocking_cancellation_preserves_sent_request() {
    let f = Fixture::new().await;
    let controller_cancel = pi_js_compat::abort::AbortController::new();
    let cancel = controller_cancel.signal();
    controller_cancel.abort(None);
    let result = (f.ask.execute)(
        "cancelled".into(),
        json!(questions(true)),
        Some(cancel),
        None,
        Some(f.context(Some("child"), true).await),
    )
    .await
    .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["cancelled"], json!(true));
    assert_eq!(
        f.store
            .list_pending_mailbox_messages_for_agent(&JsString::from("main"))
            .unwrap()
            .len(),
        1
    );
    assert!(result.details.as_ref().unwrap().get("runtimeMailboxDelivery").is_none());
}

#[tokio::test]
async fn missing_identity_explicit_blocking_and_direct_child_route_are_enforced() {
    let f = Fixture::new().await;
    let missing = (f.ask.execute)(
        "bad".into(),
        json!({"questions":[{"question":"Free?"}]}),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    )
    .await
    .unwrap_err();
    assert_eq!(
        missing.message,
        "ask_questions requires explicit blocking: true or false"
    );
    let missing = (f.ask.execute)(
        "bad".into(),
        json!(questions(true)),
        None,
        None,
        Some(f.context(None, true).await),
    )
    .await
    .unwrap_err();
    assert_eq!(
        missing.message,
        "ask_questions in a child agent requires its agent identity and control database"
    );
    let denied = (f.answer.execute)(
        "bad".into(),
        json!({"agentId":"grandchild","requestId":"call","answers":{}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .unwrap_err();
    assert_eq!(
        denied.message,
        "Could not answer grandchild: not a direct child of this agent"
    );
}

#[tokio::test]
async fn blocking_reply_claims_only_child_and_request_and_returns_acceptance_descriptor() {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, register_runtime_mailbox_listener};
    let f = Fixture::new().await;
    register_runtime_mailbox_listener(
        &f.db,
        &RuntimeMailboxAddress {
            session_id: "session-child".into(),
            agent_id: Some("child".into()),
        },
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    for (asker, request) in [("sibling", "same"), ("child", "other")] {
        ask_nonblocking(&f, asker, request).await;
    }
    let waiting = tokio::spawn((f.ask.execute)(
        "same".into(),
        json!(questions(true)),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    ));
    wait_for_pending_requests(&f, 3).await;
    let parent = f.context(None, false).await;
    for (child, request, cancelled) in [
        ("sibling", "same", false),
        ("child", "other", false),
        ("child", "same", true),
    ] {
        (f.answer.execute)(
            "reply".into(),
            json!({"agentId":child,"requestId":request,"answers":{"Choose?":""},"cancelled":cancelled}),
            None,
            None,
            Some(parent.clone()),
        )
        .await
        .unwrap();
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["cancelled"], json!(true));
    assert_eq!(result.details.as_ref().unwrap()["answers"], json!({"Choose?":""}));
    let delivery = &result.details.as_ref().unwrap()["runtimeMailboxDelivery"];
    assert_eq!(delivery["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        delivery["messages"][0]["storeRef"]["messageId"],
        json!("ask_questions:child:same")
    );
    let messages = list_runtime_mailbox_messages(&f.db).unwrap();
    let claimed = messages
        .iter()
        .filter(|message| {
            message.status == pi_coding_agent::core::session_control_db::RuntimeMailboxMessageStatus::Claimed
        })
        .collect::<Vec<_>>();
    assert_eq!(claimed.len(), 1, "answer stays claimed until tool result receipt");
    assert_eq!(claimed[0].store_ref.message_id, "ask_questions:child:same");
}

async fn ask_nonblocking(f: &Fixture, asker: &str, request: &str) {
    (f.ask.execute)(
        request.into(),
        json!(questions(false)),
        None,
        None,
        Some(f.context(Some(asker), true).await),
    )
    .await
    .unwrap();
}

async fn wait_for_pending_requests(f: &Fixture, count: usize) {
    let main = JsString::from("main");
    while f.store.list_pending_mailbox_messages_for_agent(&main).unwrap().len() < count {
        tokio::task::yield_now().await;
    }
}

async fn answer(f: &Fixture, request: &str) -> Result<pi_agent_core::AgentToolResult, JsString> {
    (f.answer.execute)(
        "reply".into(),
        json!({"agentId":"child","requestId":request,"answers":{"Choose?":"A"}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .map_err(|error| error.message)
}

fn answer_message_ids(f: &Fixture) -> Vec<JsString> {
    list_runtime_mailbox_messages(&f.db)
        .unwrap()
        .into_iter()
        .map(|message| message.store_ref.message_id)
        .filter(|id| id.starts_with("ask_questions:"))
        .collect()
}

#[tokio::test]
async fn answer_question_rejects_a_request_the_child_never_asked() {
    let f = Fixture::new().await;
    ask_nonblocking(&f, "child", "real-req").await;

    let error = answer(&f, "bogus-req").await.unwrap_err();

    assert_eq!(
        error,
        "Could not answer child: no open question has requestId bogus-req; it is unknown or already answered"
    );
    assert!(answer_message_ids(&f).is_empty(), "the child receives nothing");
    answer(&f, "real-req").await.expect("the real request stays open");
}

#[tokio::test]
async fn answer_question_rejects_a_second_answer_without_internal_paths() {
    let f = Fixture::new().await;
    ask_nonblocking(&f, "child", "call-21").await;
    let first = answer(&f, "call-21").await.expect("first answer");
    assert_ne!(first.is_error, Some(true));

    let error = answer(&f, "call-21").await.unwrap_err();

    assert_eq!(
        error,
        "Could not answer child: no open question has requestId call-21; it is unknown or already answered"
    );
    assert!(!error.contains(".jsonl") && !error.contains("collision"), "{error:?}");
    assert_eq!(answer_message_ids(&f), [JsString::from("ask_questions:child:call-21")]);
}

#[tokio::test]
async fn a_failed_answer_write_leaves_the_original_questions_open_in_order() {
    let f = Fixture::new().await;
    ask_nonblocking(&f, "child", "first").await;
    ask_nonblocking(&f, "child", "second").await;
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_answer BEFORE INSERT ON multi_agent_mailbox_messages
        WHEN NEW.message_id = 'ask_questions:child:first'
        BEGIN SELECT RAISE(ABORT, 'answer write failed'); END;",
    )
    .unwrap();

    let error = answer(&f, "first").await.unwrap_err();
    assert!(error.contains("answer write failed"), "{error:?}");
    assert!(answer_message_ids(&f).is_empty());
    let questions = f.store.list_open_questions(&"child".into()).unwrap();
    assert_eq!(
        questions.iter().map(|q| q.request_id.clone()).collect::<Vec<_>>(),
        ["first", "second"]
    );

    db.execute_batch("DROP TRIGGER reject_answer").unwrap();
    answer(&f, "first").await.unwrap();
    assert_eq!(answer_message_ids(&f), [JsString::from("ask_questions:child:first")]);
}

#[tokio::test]
async fn mailbox_tools_reject_blank_body_in_the_handler() {
    let f = Fixture::new().await;
    let context = f.context(Some("child"), true).await;
    for body in ["", " \n\t"] {
        let send_error = (f.send.execute)(
            "blank-send".into(),
            json!({"body": body, "toAgentId": "main"}),
            None,
            None,
            Some(context.clone()),
        )
        .await
        .expect_err("blank send body must fail");
        assert_eq!(
            send_error.message.to_utf8().expect("error is scalar"),
            "Mailbox body must be nonblank."
        );
        let parent_error = (f.parent.execute)(
            "blank-parent".into(),
            json!({"body": body}),
            None,
            None,
            Some(context.clone()),
        )
        .await
        .expect_err("blank parent body must fail");
        assert_eq!(
            parent_error.message.to_utf8().expect("error is scalar"),
            "Mailbox body must be nonblank."
        );
    }
    assert!(list_runtime_mailbox_messages(&f.db).unwrap().is_empty());
}

#[tokio::test]
async fn mailbox_body_and_remote_host_are_literal_and_unknown_local_sessions_are_rejected() {
    let f = Fixture::new().await;
    let context = f.context(None, false).await;
    let remote=(f.send.execute)("remote".into(),json!({"body":"  exact body\n","toAgentId":"child-on-peer","toSessionId":"remote-session","toHost":"peer-host"}),None,None,Some(context.clone())).await.unwrap();
    assert_ne!(remote.is_error, Some(true));
    let messages = list_runtime_mailbox_messages(&f.db).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].body, "  exact body\n");
    let db = rusqlite::Connection::open(&f.db).unwrap();
    let data: String = db
        .query_row(
            "SELECT data FROM multi_agent_mailbox_messages WHERE message_id = ?",
            [&messages[0].store_ref.message_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap()["recipientHost"],
        json!("peer-host")
    );
    for (params, reason) in [
        (
            json!({"body":"x","toAgentId":"main","toHost":"   "}),
            "toHost must be non-empty.",
        ),
        (
            json!({"body":"x","toAgentId":"main","toHost":"peer-host"}),
            "toHost requires toSessionId.",
        ),
        (
            json!({"body":"x","toAgentId":"main","toSessionId":"unknown-local"}),
            "Unknown local session unknown-local; pass toHost for a session on another host.",
        ),
    ] {
        let result = (f.send.execute)("invalid".into(), json!(params), None, None, Some(context.clone()))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        let text = JsString::join(
            result.content.iter().filter_map(|content| match content {
                pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                pi_ai::types::TextOrImageContent::Image(_) => None,
            }),
            "\n",
        );
        assert!(text.contains(reason), "{text:?}");
    }
    assert_eq!(
        list_runtime_mailbox_messages(&f.db).unwrap().len(),
        1,
        "invalid routes never create messages"
    );
}

#[tokio::test(start_paused = true)]
async fn blocking_child_waits_for_a_later_answer_on_the_500ms_poll() {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, register_runtime_mailbox_listener};
    let f = Fixture::new().await;
    register_runtime_mailbox_listener(
        &f.db,
        &RuntimeMailboxAddress {
            agent_id: Some("child".into()),
            session_id: "session-child".into(),
        },
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    let waiting = tokio::spawn((f.ask.execute)(
        "later".into(),
        json!(questions(true)),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    ));
    tokio::task::yield_now().await;
    assert_eq!(
        f.store
            .list_pending_mailbox_messages_for_agent(&JsString::from("main"))
            .unwrap()
            .len(),
        1
    );
    assert!(!waiting.is_finished(), "child must block before a parent answer exists");
    (f.answer.execute)(
        "reply".into(),
        json!({"agentId":"child","requestId":"later","answers":{"Choose?":"B"}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .unwrap();
    tokio::time::advance(std::time::Duration::from_millis(499)).await;
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished(), "poll must not run early");
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    let result = waiting.await.unwrap().unwrap();
    assert_eq!(result.details.as_ref().unwrap()["answers"], json!({"Choose?":"B"}));
    assert_eq!(result.details.as_ref().unwrap()["cancelled"], json!(false));
}

#[tokio::test]
async fn inactive_child_unavailable_mailbox_and_failed_parent_transport_are_explicit() {
    let f = Fixture::new().await;
    let mut child = f.store.get_agent(&JsString::from("child")).unwrap();
    child.lifecycle = pi_coding_agent::core::multi_agent_store::AgentLifecycle::Completed;
    f.store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let error = (f.answer.execute)(
        "reply".into(),
        json!({"agentId":"child","requestId":"call","answers":{}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "Could not answer child: inactive (completed)");
    child.lifecycle = pi_coding_agent::core::multi_agent_store::AgentLifecycle::Running;
    child.transcript = None;
    f.store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let error = (f.answer.execute)(
        "reply".into(),
        json!({"agentId":"child","requestId":"call","answers":{}}),
        None,
        None,
        Some(f.context(None, false).await),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "Could not answer child: runtime mailbox is unavailable");
    f.store.set_persistence_session_manager(None);
    let error = (f.ask.execute)(
        "call".into(),
        json!(questions(false)),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.message,
        "Could not send questions to parent: Could not contact parent: runtime mailbox transport is unavailable."
    );
}

#[tokio::test]
async fn gap_ask_questions_child_registration_metadata() {
    let f = Fixture::new().await;
    assert_eq!(f.ask.name, "ask_questions");
    assert_eq!(f.ask.label, "ask_questions");
    assert_eq!(
        f.ask.description,
        "Ask the user questions with choices or free-text answers. Explicitly choose blocking to wait, or nonblocking to queue questions and receive answers through your inbox while work continues."
    );
    assert_eq!(
        f.ask.prompt_snippet.unwrap(),
        "Ask all user questions through this tool; explicitly choose blocking or nonblocking"
    );
    assert_eq!(f.ask.prompt_guidelines.unwrap(), ["Use ask_questions only in interactive sessions when you need user preferences, requirement clarification, or a decision between approaches.","Always use ask_questions for questions to the user; never ask for user input in chat. Omit options for free-text questions.","Always specify blocking explicitly. Use true when progress depends on the answer; use false to queue questions and continue independent authorized work. Nonblocking answers and cancellation arrive as inbox messages correlated by requestId.","For multiple-choice questions, provide 2-4 distinct options. Do not include an Other option; Pi adds it automatically.","If you recommend an option, make it first and add '(Recommended)' to its label.","In a child agent, ask_questions sends the questions to your parent agent, which answers or asks the user."].map(JsString::from));
    assert_eq!(f.ask.execution_mode, Some(pi_agent_core::ToolExecutionMode::Sequential));
    assert_eq!(f.answer.name, "answer_question");
    assert_eq!(f.answer.label, "Answer Question");
    assert_eq!(
        f.answer.description,
        "Answer questions a direct child agent sent with ask_questions. A blocking child resumes with these answers as its ask_questions result."
    );
    assert_eq!(f.answer.approval_required, Some(false));
    assert_eq!(f.answer.execution_mode, None);
    assert_eq!(
        f.answer.parameters["required"],
        serde_json::json!(["agentId", "requestId", "answers"])
    );
    assert_eq!(
        f.answer.parameters["properties"]["answers"]["patternProperties"]["^.*$"]["type"],
        "string"
    );
}

#[tokio::test]
async fn gap_ask_questions_malformed_and_unchecked_answer_payloads() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message, register_runtime_mailbox_listener,
    };
    for (body, expected_error, expected_text, answers, cancelled) in [
        (
            "not json",
            Some("Unexpected token 'o', \"not json\" is not valid JSON"),
            None,
            Value::Null,
            None,
        ),
        (
            "null",
            Some("Malformed question answer ask_questions:child:call"),
            None,
            Value::Null,
            None,
        ),
        (
            r#"{"type":"other"}"#,
            Some("Malformed question answer ask_questions:child:call"),
            None,
            Value::Null,
            None,
        ),
        (
            r#"{"type":"ask_questions_answer","answers":null,"cancelled":false}"#,
            Some("Cannot convert undefined or null to object"),
            None,
            Value::Null,
            None,
        ),
        (
            r#"{"type":"ask_questions_answer","answers":{"Choose?":"A"}}"#,
            None,
            Some("Parent answered questions:\n- Choose? → A"),
            json!({"Choose?":"A"}),
            None,
        ),
        (
            r#"{"type":"ask_questions_answer","answers":{"Choose?":""},"cancelled":"declined"}"#,
            None,
            Some("Parent cancelled questions:\n- Choose? → (no selection)"),
            json!({"Choose?":""}),
            Some(json!("declined")),
        ),
        (
            r#"{"type":"ask_questions_answer","answers":[12,false],"cancelled":false}"#,
            None,
            Some("Parent answered questions:\n- 0 → 12\n- 1 → (no selection)"),
            json!([12, false]),
            Some(json!(false)),
        ),
    ] {
        let f = Fixture::new().await;
        let recipient = RuntimeMailboxAddress {
            agent_id: Some("child".into()),
            session_id: "session-child".into(),
        };
        register_runtime_mailbox_listener(&f.db, &recipient, std::process::id(), None, Default::default()).unwrap();
        enqueue_stored_runtime_mailbox_message(&f.db,&EnqueueStoredRuntimeMailboxMessageInput{recipient_host:None,recipient,sender:RuntimeMailboxAddress{agent_id:None,session_id:"parent".into()},kind:RuntimeMailboxMessageKind::Reply,store_ref:RuntimeMailboxStoreRef{session_path:lock_session_manager(&f.session).get_session_file().unwrap().into(),message_id:"ask_questions:child:call".into()},message:json!({"body":body,"id":"ask_questions:child:call","kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"child"}),updated_at:None}).unwrap();
        let result = (f.ask.execute)(
            "call".into(),
            json!(questions(true)),
            None,
            None,
            Some(f.context(Some("child"), true).await),
        )
        .await;
        if let Some(error) = expected_error {
            assert_eq!(result.unwrap_err().message, error, "{body}");
        } else {
            let result = result.unwrap();
            let pi_ai::types::TextOrImageContent::Text(text) = &result.content[0] else {
                panic!("text result expected")
            };
            assert_eq!(text.text, expected_text.unwrap(), "{body}");
            let details = result.details.unwrap();
            assert_eq!(details["answers"], answers);
            assert_eq!(details.get("cancelled"), cancelled.as_ref());
        }
    }
}

#[tokio::test]
async fn a_child_question_names_its_pictures_to_the_parent() {
    let f = Fixture::new().await;
    let picture = f._dir.path().join("dark.gif");
    std::fs::write(&picture, b"GIF89a").unwrap();
    let picture = picture.to_str().unwrap();
    (f.ask.execute)(
        "call-1".into(),
        json!({"blocking":false,"questions":[{"question":"Which page?","image":picture,
            "options":[{"label":"Dark","image":picture},{"label":"Light"}]}]}),
        None,
        None,
        Some(f.context(Some("child"), true).await),
    )
    .await
    .unwrap();
    let requests = f
        .store
        .list_pending_mailbox_messages_for_agent(&JsString::from("main"))
        .unwrap();
    let body = js_json::encode_node_utf8(requests[0].body.as_ref().unwrap());
    assert!(body.contains(&format!("Which page? [image: {picture}]")), "{body}");
    assert!(body.contains(&format!("- Dark [image: {picture}]")), "{body}");
}
