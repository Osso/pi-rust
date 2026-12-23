//! The live context keeps the order that the transcript stores. A restart reads the transcript, and
//! a different order invalidates the provider's prompt cache.

use super::*;
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{BeforeAgentStartEventResult, HandlerError, LoadExtensionsResult};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};

/// An environment whose start hook adds one custom message to each run, as a goal does.
async fn env_with_start_message() -> TestEnv {
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        api.on_before_agent_start(|_event, _context| {
            Box::pin(async {
                Ok(Some(BeforeAgentStartEventResult {
                    message: Some(
                        serde_json::from_value(serde_json::json!({
                            "customType": "goal_context", "content": "the goal", "display": false,
                        }))
                        .unwrap(),
                    ),
                    system_prompt: None,
                }))
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
        })
        .expect("register before_agent_start");
        Box::pin(async { Ok(()) })
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        bus,
        runtime.clone(),
        &"/fixture/start-message.rs".into(),
    )
    .await
    .expect("load extension");
    let extensions = LoadExtensionsResult {
        extensions: vec![extension],
        errors: Vec::new(),
        runtime,
    };
    let env = test_env_with_resources(false, Vec::new(), Some(extensions)).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    detach::register_mailbox_listener(&env, None);
    env
}

fn enqueue_typed_message(env: &TestEnv, text: &str) {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, enqueue_stored_runtime_mailbox_message,
    };
    let address = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(env),
    };
    enqueue_stored_runtime_mailbox_message(
        &env.control_db,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: address.clone(),
            sender: address,
            kind: RuntimeMailboxMessageKind::Steer,
            store_ref: mailbox_store_ref(env, text),
            message: json!({
                "id": text, "fromAgentId": "main", "toAgentId": "main", "kind": "steer",
                "status": "pending", "body": text, "fromUser": true,
            }),
            updated_at: None,
        },
    )
    .expect("enqueue typed message");
}

fn summary(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .map(|message| {
            let value = serde_json::to_value(message).unwrap();
            let content = &value["content"];
            let text = content
                .as_str()
                .or_else(|| content[0]["text"].as_str())
                .unwrap_or_default();
            text.lines().last().unwrap_or_default().to_owned()
        })
        .collect()
}

fn assert_restart_keeps_the_order(env: &TestEnv, expected: &[&str]) {
    let stored = lock_session_manager(&env.session_manager)
        .build_session_context()
        .messages;
    let live = env.session.messages();
    assert_eq!(
        summary(&live),
        summary(&stored),
        "live order differs from the transcript"
    );
    assert_eq!(summary(&live), expected);
}

#[tokio::test(start_paused = true)]
async fn mail_waiting_at_a_resumed_run_keeps_its_transcript_order() {
    let env = env_with_start_message().await;
    env.faux
        .set_responses(vec![faux_assistant_message("first", Default::default()).into()]);
    env.session.prompt("start", PromptOptions::default()).await.unwrap();
    env.faux
        .set_responses(vec![faux_assistant_message("second", Default::default()).into()]);
    // The restart interrupted this tool call; the resumed run finishes it and then reads its mail.
    let mut interrupted = faux_assistant_message("interrupted", Default::default());
    interrupted.stop_reason = pi_ai::types::StopReason::ToolUse;
    interrupted.content.push(pi_ai::providers::faux::faux_tool_call(
        "missing_tool",
        Default::default(),
        Default::default(),
    ));
    let interrupted = AgentMessage::from(interrupted);
    env.session.agent().append_message(interrupted.clone());
    lock_session_manager(&env.session_manager)
        .append_message(interrupted)
        .unwrap();
    enqueue_stored_message(&env, "waiting mail", "waiting", None);

    env.session.continue_run().await.unwrap();

    assert_restart_keeps_the_order(
        &env,
        &[
            "start",
            "the goal",
            "first",
            "interrupted",
            "Tool missing_tool not found",
            "waiting mail",
            "the goal",
            "second",
        ],
    );
}

#[tokio::test(start_paused = true)]
async fn mail_groups_that_wake_an_idle_session_keep_their_transcript_order() {
    let env = env_with_start_message().await;
    env.faux.set_responses(
        (0..3)
            .map(|_| faux_assistant_message("reply", Default::default()).into())
            .collect(),
    );
    enqueue_typed_message(&env, "typed one");
    enqueue_typed_message(&env, "typed two");

    env.session.drain_runtime_coordination().await.unwrap();
    env.session.agent().wait_for_idle().await;

    assert_restart_keeps_the_order(&env, &["typed one", "typed two", "the goal", "reply"]);
}
