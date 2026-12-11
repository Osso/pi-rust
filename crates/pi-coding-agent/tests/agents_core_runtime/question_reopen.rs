//! QA r145 EEC O3 (user decision 2026-12-11): a child blocked on `ask_questions` keeps waiting
//! across a parent close and reopen. The reopened parent receives the question again and answers
//! it, and the child resumes with that answer once.

use super::*;
use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};
use pi_coding_agent::core::extensions::ToolDefinition;

const QUESTION_ID: &str = "ask_questions:asker:call-7";
const CRASH_RECOVERY_PROMPT: &str = "Continue the conversation from where it left off without asking the user any further questions. Resume directly from the saved session context.";

async fn question_tools(test: &TestDir, store: &Arc<MultiAgentStore>) -> (ToolDefinition, ToolDefinition) {
    let options = MultiAgentExtensionOptions {
        store: Some(store.clone()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &test.cwd.as_str().into(),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:agents-core>".into(),
    )
    .await
    .unwrap();
    let tool = |name: &str| extension.read().tools.get(name).unwrap().definition.clone();
    (tool("ask_questions"), tool("answer_question"))
}

async fn answer(tool: &ToolDefinition, ctx: &ExtensionContext) -> Result<AgentToolResult, JsString> {
    (tool.execute)(
        "reply".into(),
        json!({"agentId":"asker","requestId":"call-7","answers":{"Pick a colour?":"blue"}}),
        None,
        None,
        Some(ctx.clone()),
    )
    .await
    .map_err(|error| error.message)
}

/// The child asks; the parent receives the request (and answers it when `answer_first`); then the
/// parent closes, which aborts the child's run and leaves no live owner. Returns the request text.
async fn ask_then_close_parent(test: &TestDir, answer_first: bool) -> JsString {
    let store = store_with_persistence(test);
    seed_child_named(&store, test, "asker", "asker-session", "Asker");
    let (ask, answer_tool) = question_tools(test, &store).await;
    let (_child_runner, child_ctx) = test_context(test, None, Some("asker".into()), true).await;
    let close = pi_js_compat::abort::AbortController::new();
    let questions = json!({"blocking":true,"questions":[{"question":"Pick a colour?","options":[{"label":"blue"},{"label":"red"}]}]});
    let asking = tokio::spawn((ask.execute)(
        "call-7".into(),
        questions,
        Some(close.signal()),
        None,
        Some(child_ctx),
    ));
    let request = loop {
        let pending = store.list_pending_mailbox_messages_for_agent(&"main".into()).unwrap();
        if let Some(request) = pending.into_iter().next() {
            break request;
        }
        tokio::task::yield_now().await;
    };
    store.mark_mailbox_message_delivered(&request.id).unwrap();
    if answer_first {
        let (_parent_runner, parent_ctx) = test_context(test, None, None, false).await;
        answer(&answer_tool, &parent_ctx)
            .await
            .expect("answer before the close");
    }
    close.abort(None);
    let cancelled = asking.await.unwrap().unwrap();
    assert_eq!(cancelled.details.unwrap()["cancelled"], json!(true));
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute("UPDATE multi_agent_runtime_owners SET process_identity = NULL", [])
        .unwrap();
    request.body.unwrap()
}

type SessionMessages = Arc<Mutex<Vec<Arc<AgentMessage>>>>;

struct Reopened {
    store: Arc<MultiAgentStore>,
    ctx: ExtensionContext,
    _runner: ExtensionRunner,
    answer: ToolDefinition,
    handles: pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    /// Messages of the child session that recovery creates; empty until it exists.
    child_messages: Arc<Mutex<Option<SessionMessages>>>,
}

/// The reopened parent's runtime mailbox, which owns the recovered child runtimes.
pub(super) fn register_parent_listener(test: &TestDir, ctx: &ExtensionContext) {
    use pi_coding_agent::core::session_control_db as dbops;
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    dbops::register_runtime_mailbox_listener(
        &test.control_db_path,
        &dbops::RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        dbops::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(dbops::serialize_process_identity(identity)),
            ..Default::default()
        },
    )
    .unwrap();
}

/// A new parent process: a store read back from the control database, then agent recovery.
async fn reopen_parent(test: &TestDir) -> Reopened {
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    let store =
        Arc::new(MultiAgentStore::from_session_manager(&persistence, MultiAgentStoreOptions::default()).unwrap());
    let (_, answer) = question_tools(test, &store).await;
    let (runner, ctx) = test_context(test, None, None, false).await;
    register_parent_listener(test, &ctx);
    let handles = create_multi_agent_runtime_handles();
    let child_messages = Arc::new(Mutex::new(None));
    let created = Arc::clone(&child_messages);
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(AttachedSessionFactory::new(move |_input| {
            let session = FakeSession::new("child-final", None);
            *created.lock().unwrap() = Some(Arc::clone(&session.messages));
            Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
        })),
        ctx: ctx.clone(),
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();
    Reopened {
        store,
        ctx,
        _runner: runner,
        answer,
        handles,
        child_messages,
    }
}

impl Reopened {
    async fn settled_child(&self) -> AgentSnapshot {
        let dispatch = self
            .handles
            .dispatches
            .lock()
            .unwrap()
            .get(&JsString::from("asker"))
            .cloned();
        let dispatch = dispatch.expect("recovery dispatches the child");
        tokio::time::timeout(std::time::Duration::from_secs(5), dispatch)
            .await
            .expect("the child settles")
            .unwrap()
    }

    fn child_user_texts(&self) -> Vec<JsString> {
        let messages = self.child_messages.lock().unwrap().clone().expect("child session");
        let messages = messages.lock().unwrap();
        messages
            .iter()
            .map(|message| json::to_value(message.as_ref()).unwrap())
            .filter(|message| message["role"] == json!("user"))
            .map(|message| message["content"].as_string().cloned().expect("text prompt"))
            .collect()
    }

    fn pending_parent_requests(&self) -> Vec<pi_coding_agent::core::multi_agent_store::AgentMailboxMessage> {
        self.store
            .list_pending_mailbox_messages_for_agent(&"main".into())
            .unwrap()
    }
}

fn answer_rows(test: &TestDir) -> usize {
    list_runtime_mailbox_messages(&test.control_db_path)
        .unwrap()
        .iter()
        .filter(|message| message.store_ref.message_id == QUESTION_ID)
        .count()
}

#[tokio::test]
async fn reopened_parent_receives_the_open_question_again_and_its_answer_resumes_the_child_once() {
    let test = test_dir();
    let request_text = ask_then_close_parent(&test, false).await;

    let reopened = reopen_parent(&test).await;

    let requests = reopened.pending_parent_requests();
    assert_eq!(requests.len(), 1, "the reopened parent receives the question again");
    assert_eq!(requests[0].thread_id.as_ref(), Some(&JsString::from(QUESTION_ID)));
    assert_eq!(requests[0].body.as_ref(), Some(&request_text));
    let parent_session = reopened.ctx.session_manager().unwrap().get_session_id();
    let routed = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert!(
        routed
            .iter()
            .any(|row| row.store_ref.message_id == requests[0].id && row.recipient.session_id == parent_session)
    );
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert!(
        reopened.child_messages.lock().unwrap().is_none(),
        "the child keeps waiting"
    );
    let waiting = reopened.store.get_agent(&"asker".into()).unwrap();
    assert_eq!(waiting.lifecycle, AgentLifecycle::Running);

    let answered = answer(&reopened.answer, &reopened.ctx)
        .await
        .expect("the reopened parent answers");
    assert_eq!(text(&answered), "Answered Asker (request call-7).");

    assert_eq!(reopened.settled_child().await.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        reopened.child_user_texts(),
        [JsString::from("Parent answered questions:\n- Pick a colour? → blue")]
    );
    assert_eq!(answer_rows(&test), 0, "no mailbox drain can deliver the answer again");
    assert!(reopened.store.list_open_questions(&"asker".into()).unwrap().is_empty());
}

#[tokio::test]
async fn a_question_answered_before_the_close_is_not_delivered_again() {
    let test = test_dir();
    ask_then_close_parent(&test, true).await;

    let reopened = reopen_parent(&test).await;

    assert!(reopened.pending_parent_requests().is_empty());
    assert_eq!(reopened.settled_child().await.lifecycle, AgentLifecycle::Completed);
    assert_eq!(reopened.child_user_texts(), [JsString::from(CRASH_RECOVERY_PROMPT)]);
}
