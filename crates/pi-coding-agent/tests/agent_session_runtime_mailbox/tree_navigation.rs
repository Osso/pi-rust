//! Tree navigation and the fork list around a coordination notice turn (QA r139 F1, F4).
use super::*;
use pi_ai::providers::faux::{FauxResponseFactory, FauxResponseStep};
use pi_ai::types::{Message, UserContent};
use pi_coding_agent::core::agent_session::NavigateTreeOptions;
use tokio::sync::Notify;

const NOTICE_BODY: &str = "Background job bash_1 finished (completed).";

fn user_content_text(content: &UserContent) -> JsString {
    match content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                pi_ai::types::TextOrImageContent::Image(_) => None,
            }),
            "\n",
        ),
    }
}

/// A model turn that waits until the caller aborts it and then reports an empty aborted reply.
fn held_until_abort(started: Arc<Notify>) -> FauxResponseStep {
    let factory: FauxResponseFactory = Arc::new(move |_, options, _, _| {
        let started = Arc::clone(&started);
        Box::pin(async move {
            let signal = options
                .and_then(|options| options.stream.request.signal)
                .expect("request abort signal");
            started.notify_one();
            signal.wait().await;
            Ok(faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Aborted),
                    ..Default::default()
                },
            ))
        })
    });
    FauxResponseStep::Factory(factory)
}

/// A model turn that records the user texts of its request.
fn capturing_reply(requests: Arc<std::sync::Mutex<Vec<Vec<JsString>>>>, answered: Arc<Notify>) -> FauxResponseStep {
    let factory: FauxResponseFactory = Arc::new(move |context, _, _, _| {
        let user_texts = context
            .messages
            .iter()
            .filter_map(|message| match message {
                Message::User(user) => Some(user_content_text(&user.content)),
                _ => None,
            })
            .collect();
        requests.lock().unwrap().push(user_texts);
        let answered = Arc::clone(&answered);
        Box::pin(async move {
            answered.notify_one();
            Ok(faux_assistant_message(
                "notice handled",
                FauxAssistantMessageOptions::default(),
            ))
        })
    });
    FauxResponseStep::Factory(factory)
}

/// Binds the mailbox, answers "first prompt", and returns the leaf id of that answer.
async fn start_with_first_prompt(env: &TestEnv, notice_turn: FauxResponseStep) -> JsString {
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind mailbox");
    env.faux.set_responses(vec![
        faux_assistant_message("first reply", FauxAssistantMessageOptions::default()).into(),
        notice_turn,
    ]);
    env.session
        .prompt("first prompt", PromptOptions::default())
        .await
        .expect("first prompt");
    lock_session_manager(&env.session_manager)
        .get_leaf_id()
        .cloned()
        .expect("first reply leaf")
}

/// The prompt the mailbox formats for [`NOTICE_BODY`] from `agent_1` in `child-session`.
fn notice_text() -> JsString {
    JsString::from("From:\n- session: child-session\n- agent: agent_1\n\nMessage:\n") + NOTICE_BODY
}

/// Delivers the notice, waits until its turn holds the model, and returns the running drain.
async fn hold_notice_turn(
    env: &TestEnv,
    started: &Notify,
) -> tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>> {
    enqueue_stored_message(env, NOTICE_BODY, "job-notice", None);
    let session = env.session.clone();
    let notice_turn = tokio::spawn(async move { session.drain_runtime_coordination().await });
    started.notified().await;
    notice_turn
}

#[tokio::test(start_paused = true)]
async fn tree_navigation_redelivers_notice_whose_turn_it_aborted() {
    let env = test_env(false).await;
    let started = Arc::new(Notify::new());
    let first_reply = start_with_first_prompt(&env, held_until_abort(Arc::clone(&started))).await;
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let answered = Arc::new(Notify::new());
    env.faux
        .append_responses(vec![capturing_reply(Arc::clone(&requests), Arc::clone(&answered))]);
    let notice_turn = hold_notice_turn(&env, &started).await;

    // As RPC `navigate_tree` and the TUI `/tree` do: end the running turn, then navigate.
    env.session.abort().await.expect("abort notice turn");
    notice_turn.await.unwrap().expect("aborted notice turn");
    env.session
        .navigate_tree(&first_reply, NavigateTreeOptions::default())
        .await
        .expect("navigate to the first reply");
    tokio::time::timeout(Duration::from_secs(5), answered.notified())
        .await
        .expect("the notice is delivered again on the new leaf");
    env.session.agent().wait_for_idle().await;

    let notice = notice_text();
    assert_eq!(
        user_texts(&env.session),
        vec![JsString::from("first prompt"), notice.clone()]
    );
    assert_eq!(
        *requests.lock().unwrap(),
        vec![vec![JsString::from("first prompt"), notice]],
        "the model request after navigation holds the notice once"
    );
}

#[tokio::test(start_paused = true)]
async fn tree_navigation_keeping_the_notice_on_the_path_does_not_resend_it() {
    let env = test_env(false).await;
    let started = Arc::new(Notify::new());
    start_with_first_prompt(&env, held_until_abort(Arc::clone(&started))).await;
    let notice_turn = hold_notice_turn(&env, &started).await;
    let marker = lock_session_manager(&env.session_manager)
        .append_custom_entry(&JsString::from("test_marker"), None)
        .expect("entry between the notice and its reply");
    env.session.abort().await.expect("abort notice turn");
    notice_turn.await.unwrap().expect("aborted notice turn");

    env.session
        .navigate_tree(&marker, NavigateTreeOptions::default())
        .await
        .expect("navigate to the entry after the notice");
    advance(1_000).await;

    assert!(!env.session.is_streaming());
    assert_eq!(
        user_texts(&env.session),
        vec![JsString::from("first prompt"), notice_text()]
    );
}

#[tokio::test(start_paused = true)]
async fn tree_navigation_does_not_resend_an_answered_notice() {
    let env = test_env(false).await;
    let first_reply = start_with_first_prompt(
        &env,
        faux_assistant_message("notice handled", FauxAssistantMessageOptions::default()).into(),
    )
    .await;
    enqueue_stored_message(&env, NOTICE_BODY, "job-notice", None);
    env.session
        .drain_runtime_coordination()
        .await
        .expect("answered notice turn");
    assert_eq!(
        user_texts(&env.session),
        vec![JsString::from("first prompt"), notice_text()]
    );

    env.session
        .navigate_tree(&first_reply, NavigateTreeOptions::default())
        .await
        .expect("navigate to the first reply");
    advance(1_000).await;

    assert!(!env.session.is_streaming());
    assert_eq!(user_texts(&env.session), vec![JsString::from("first prompt")]);
}

#[tokio::test(start_paused = true)]
async fn fork_list_omits_job_notices() {
    let env = test_env(false).await;
    start_with_first_prompt(
        &env,
        faux_assistant_message("notice handled", FauxAssistantMessageOptions::default()).into(),
    )
    .await;
    enqueue_stored_message(&env, NOTICE_BODY, "job-notice", None);
    env.session
        .drain_runtime_coordination()
        .await
        .expect("answered notice turn");
    assert_eq!(user_texts(&env.session).len(), 2, "the notice is on the session path");

    let fork_texts: Vec<_> = env
        .session
        .get_user_messages_for_forking()
        .into_iter()
        .map(|message| message.text)
        .collect();
    assert_eq!(fork_texts, vec![JsString::from("first prompt")]);
}
