//! Aggregate provider cooldowns must not consume autonomous coordination work.
use super::*;
use pi_ai::types::{AssistantMessage, StopReason};
use pi_coding_agent::core::event_bus::EventBusController;
use pi_coding_agent::core::extensions::types::{
    ExtensionContext, HandlerError, LoadExtensionsResult, RuntimeMailboxEvent, RuntimeMailboxEventResult,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, PostSharedChannelMessageInput, enqueue_stored_runtime_mailbox_message,
    initialize_shared_channel_cursor_at_tail, post_shared_channel_message, read_shared_channel_cursor,
};
use std::sync::Mutex;

const COOLING_MODEL: &str = "claude-opus-5-5";
const RECOVERY_MODEL: &str = "claude-sonnet-fixture";
const RETRY_AFTER_MS: i64 = 2_792_000;

fn cooldown_provider() -> FauxProviderHandle {
    faux_provider(RegisterFauxProviderOptions {
        api: Some("anthropic-messages".into()),
        provider: Some("claude".into()),
        models: Some(
            [COOLING_MODEL, RECOVERY_MODEL]
                .into_iter()
                .map(|id| FauxModelDefinition {
                    id: id.into(),
                    name: Some(id.into()),
                    reasoning: Some(true),
                    input: None,
                    cost: None,
                    context_window: Some(100_000.0),
                    max_tokens: Some(4096.0),
                })
                .collect(),
        ),
        ..Default::default()
    })
}

fn provider_calls(env: &TestEnv) -> u64 {
    env.faux.state().lock().unwrap().call_count
}

fn transcript(env: &TestEnv) -> Vec<serde_json::Value> {
    std::fs::read_to_string(pi_js_compat::js_json::encode_node_utf8(&session_path(env)))
        .expect("persisted session transcript")
        .lines()
        .map(|line| serde_json::from_str(line).expect("session record"))
        .collect()
}

fn transcript_errors(env: &TestEnv) -> Vec<serde_json::Value> {
    transcript(env)
        .into_iter()
        .filter(|entry| entry["type"] == "message" && entry["message"]["role"] == "assistant")
        .map(|entry| entry["message"].clone())
        .filter(|message| message["stopReason"] == "error")
        .collect()
}

async fn cooling_session() -> TestEnv {
    cooling_session_with_elapsed_ms(0).await
}

async fn cooling_session_with_elapsed_ms(elapsed_ms: i64) -> TestEnv {
    cooling_session_with_extensions(elapsed_ms, None).await
}

async fn cooling_session_with_extensions(elapsed_ms: i64, extensions: Option<LoadExtensionsResult>) -> TestEnv {
    let env = test_env_with_provider(false, Vec::new(), extensions, cooldown_provider).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind coordination listener");
    let failure_time = pi_js_compat::date::js_now_millis() as i64 - elapsed_ms;
    // The form that CLIProxyAPI returns, saved unchanged.
    let error = format!(
        r#"429 {{"type":"error","error":{{"type":"rate_limit_error","message":"All credentials for model {COOLING_MODEL} are cooling down (last error: rate_limit_error: Please try again later.) (reset after 46m32s) [credential errors: claude-a: rate_limit_error (cooling down, 3h37m5s left)]"}}}}"#
    );
    let mut failure = AssistantMessage::empty(env.faux.api.clone(), "claude", COOLING_MODEL, failure_time as f64);
    failure.stop_reason = StopReason::Error;
    failure.error_message = Some(error.clone().into());
    failure.retry_after_ms = Some(RETRY_AFTER_MS as f64);
    // If autonomous drains incorrectly make further calls, reproduce the same
    // provider failure instead of letting the fixture run out of responses.
    env.faux.set_responses(vec![failure.into(); 5]);
    env.session
        .prompt("Initial request", PromptOptions::default())
        .await
        .expect("initial failed turn settles");
    assert_eq!(provider_calls(&env), 1);
    let errors = transcript_errors(&env);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["api"], "anthropic-messages");
    assert_eq!(errors[0]["provider"], "claude");
    assert_eq!(errors[0]["model"], COOLING_MODEL);
    assert_eq!(errors[0]["errorMessage"], error);
    assert_eq!(errors[0]["retryAfterMs"].as_f64(), Some(RETRY_AFTER_MS as f64));
    env
}

async fn drain(env: &TestEnv) {
    env.session
        .drain_runtime_coordination()
        .await
        .expect("drain coordination");
    env.session.agent().wait_for_idle().await;
}

async fn switch_model(env: &TestEnv) {
    env.faux
        .set_responses(vec![faux_assistant_message("Recovered", Default::default()).into()]);
    env.session
        .set_model(env.faux.get_model(Some(RECOVERY_MODEL)).expect("recovery model"))
        .await
        .expect("explicitly select another model");
}

fn assert_successful_response(env: &TestEnv, response: &str) {
    let entry = transcript(env)
        .into_iter()
        .rev()
        .find(|entry| entry["type"] == "message" && entry["message"]["role"] == "assistant")
        .expect("persisted assistant response");
    let message = &entry["message"];
    assert_eq!(message["model"], COOLING_MODEL);
    assert_eq!(message["stopReason"], "stop");
    assert_eq!(message["content"][0]["text"], response);
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_delivers_pending_mailbox_after_absolute_reset_on_same_model() {
    // The original relative delay remains positive, but its absolute reset has passed.
    let env = cooling_session_with_elapsed_ms(RETRY_AFTER_MS * 2).await;
    let id = enqueue_stored_message(&env, "Update after reset", "after-reset", None);
    let row = read_runtime_mailbox_message(&env.control_db, id).unwrap().unwrap();
    assert_eq!(row.status, RuntimeMailboxMessageStatus::Pending);
    let expected = format_runtime_mailbox_prompt(&row, session_id(&env)).unwrap();
    let response = "Recovered after reset";
    env.faux
        .set_responses(vec![faux_assistant_message(response, Default::default()).into()]);

    drain(&env).await;
    drain(&env).await;

    assert_eq!(env.session.model().id, COOLING_MODEL);
    assert_eq!(provider_calls(&env), 2, "one recovery prompt, no duplicate delivery");
    assert_eq!(transcript_errors(&env).len(), 1);
    assert_eq!(user_texts(&env.session), vec!["Initial request".into(), expected]);
    assert_successful_response(&env, response);
    assert_receipts_accepted(&env, &[row.store_ref]);
    assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    env.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_allows_explicit_user_prompt_on_same_model() {
    let env = cooling_session().await;
    let response = "Explicit request succeeded";
    env.faux
        .set_responses(vec![faux_assistant_message(response, Default::default()).into()]);

    let prompt = "Retry my request now";
    env.session
        .prompt(prompt, PromptOptions::default())
        .await
        .expect("explicit prompt settles during cooldown");

    assert_eq!(env.session.model().id, COOLING_MODEL);
    assert_eq!(provider_calls(&env), 2, "explicit prompt must reach the cooling model");
    assert_eq!(transcript_errors(&env).len(), 1);
    assert_eq!(
        user_texts(&env.session),
        vec!["Initial request".into(), JsString::from(prompt)]
    );
    assert_successful_response(&env, response);
    env.session.dispose();
}

const CONTROL_REQUEST_ID: &str = "pyrun-request:pyrun_1:request_1";

async fn cooling_session_with_control_interceptor(handle_request: bool) -> (TestEnv, Arc<Mutex<Vec<JsString>>>) {
    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let recorded = dispatched.clone();
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let recorded = recorded.clone();
        api.on_runtime_mailbox(move |event: RuntimeMailboxEvent, _context: ExtensionContext| {
            let recorded = recorded.clone();
            Box::pin(async move {
                let request = event.message;
                let is_control = request.kind == RuntimeMailboxMessageKind::System
                    && request.store_ref.message_id == CONTROL_REQUEST_ID;
                if is_control {
                    recorded.lock().unwrap().push(request.store_ref.message_id);
                }
                Ok(Some(RuntimeMailboxEventResult {
                    handled: is_control && handle_request,
                }))
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<RuntimeMailboxEventResult>, HandlerError>>
        })
        .expect("register control interceptor");
        Box::pin(async { Ok(()) })
    });
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        Arc::new(EventBusController::new()),
        runtime.clone(),
        &"/fixture/control.rs".into(),
    )
    .await
    .expect("load control extension");
    let env = cooling_session_with_extensions(
        0,
        Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
    )
    .await;
    (env, dispatched)
}

fn enqueue_control_request(env: &TestEnv) -> i64 {
    enqueue_stored_runtime_mailbox_message(
        &env.control_db,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: RuntimeMailboxAddress {
                agent_id: None,
                session_id: session_id(env),
            },
            sender: RuntimeMailboxAddress {
                agent_id: Some("pyrun_1".into()),
                session_id: session_id(env),
            },
            kind: RuntimeMailboxMessageKind::System,
            store_ref: mailbox_store_ref(env, CONTROL_REQUEST_ID),
            message: json!({
                "id": CONTROL_REQUEST_ID,
                "kind": "system",
                "status": "pending",
                "fromAgentId": "pyrun_1",
                "toAgentId": "main",
                "body": "Pyrun bridge request",
            }),
            updated_at: None,
        },
    )
    .expect("enqueue system control request")
}

fn assert_pending_without_receipt(env: &TestEnv, id: i64) {
    let row = read_runtime_mailbox_message(&env.control_db, id)
        .unwrap()
        .expect("unaccepted mailbox row remains");
    assert_eq!(row.status, RuntimeMailboxMessageStatus::Pending);
    let entries = lock_session_manager(&env.session_manager).get_entries();
    assert!(!is_mailbox_store_ref_accepted(&entries, &row.store_ref).unwrap());
}

fn assert_no_additional_model_turn(env: &TestEnv) {
    assert_eq!(provider_calls(env), 1, "control drain must not call the cooling model");
    assert_eq!(transcript_errors(env).len(), 1);
    assert_eq!(user_texts(&env.session), vec![JsString::from("Initial request")]);
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_dispatches_handled_control_request_once_without_model_turn() {
    let (env, dispatched) = cooling_session_with_control_interceptor(true).await;
    let regular_id = enqueue_stored_message(&env, "Regular agent update", "regular", None);
    let control_id = enqueue_control_request(&env);

    drain(&env).await;
    drain(&env).await;

    assert_no_additional_model_turn(&env);
    assert_pending_without_receipt(&env, regular_id);
    assert_eq!(
        *dispatched.lock().unwrap(),
        vec![JsString::from(CONTROL_REQUEST_ID)],
        "control request must reach the extension exactly once during cooldown"
    );
    assert_receipts_accepted(&env, &[mailbox_store_ref(&env, CONTROL_REQUEST_ID)]);
    assert!(
        read_runtime_mailbox_message(&env.control_db, control_id)
            .unwrap()
            .is_none()
    );
    env.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_leaves_unhandled_control_request_pending_without_model_turn() {
    let (env, dispatched) = cooling_session_with_control_interceptor(false).await;
    let regular_id = enqueue_stored_message(&env, "Regular agent update", "regular", None);
    let control_id = enqueue_control_request(&env);

    drain(&env).await;

    assert_no_additional_model_turn(&env);
    assert_pending_without_receipt(&env, regular_id);
    assert_pending_without_receipt(&env, control_id);
    assert!(
        dispatched.lock().unwrap().contains(&JsString::from(CONTROL_REQUEST_ID)),
        "extension must have declined the control request"
    );
    env.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_defers_incoming_agent_messages_until_model_switch() {
    let env = cooling_session().await;
    let mut ids = Vec::new();
    let mut expected = Vec::new();
    let mut refs = Vec::new();
    for (id, body) in [
        ("first", "First agent update"),
        ("second", "Second agent update"),
        ("third", "Third agent update"),
    ] {
        let transport_id = enqueue_stored_message(&env, body, id, None);
        let row = read_runtime_mailbox_message(&env.control_db, transport_id)
            .unwrap()
            .unwrap();
        expected.push(format_runtime_mailbox_prompt(&row, session_id(&env)).unwrap());
        refs.push(row.store_ref);
        ids.push(transport_id);
        drain(&env).await;
    }

    assert_eq!(
        provider_calls(&env),
        1,
        "autonomous mailbox work called a cooling model"
    );
    assert_eq!(transcript_errors(&env).len(), 1, "additional error transcript cards");
    assert_eq!(user_texts(&env.session), vec![JsString::from("Initial request")]);
    let entries = lock_session_manager(&env.session_manager).get_entries();
    for (id, reference) in ids.iter().zip(&refs) {
        let pending = read_runtime_mailbox_message(&env.control_db, *id)
            .unwrap()
            .expect("unaccepted row remains");
        assert_eq!(pending.status, RuntimeMailboxMessageStatus::Pending);
        assert!(!is_mailbox_store_ref_accepted(&entries, reference).unwrap());
    }

    switch_model(&env).await;
    drain(&env).await;
    drain(&env).await;
    assert_eq!(provider_calls(&env), 2, "one recovery prompt, no duplicate delivery");
    assert_eq!(transcript_errors(&env).len(), 1);
    assert_eq!(
        user_texts(&env.session),
        vec!["Initial request".into(), JsString::join(expected, "\n\n")]
    );
    assert_receipts_accepted(&env, &refs);
    for id in ids {
        assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    }
    env.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn aggregate_cooldown_defers_shared_channel_posts_until_model_switch() {
    use pi_coding_agent::core::runtime_coordination_format::format_shared_channel_prompt;
    use pi_coding_agent::core::session_control_db::list_shared_channel_messages_after;

    let env = cooling_session().await;
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    let initial_cursor = initialize_shared_channel_cursor_at_tail(&env.control_db, &recipient).unwrap();
    let mut last_id = initial_cursor;
    for body in ["First shared update", "Second shared update"] {
        last_id = post_shared_channel_message(
            &env.control_db,
            &PostSharedChannelMessageInput {
                sender: RuntimeMailboxAddress {
                    agent_id: None,
                    session_id: "sender-session".into(),
                },
                body: body.into(),
            },
        )
        .unwrap();
        drain(&env).await;
    }

    assert_eq!(provider_calls(&env), 1, "shared channel called a cooling model");
    assert_eq!(transcript_errors(&env).len(), 1);
    assert_eq!(
        read_shared_channel_cursor(&env.control_db, &recipient).unwrap(),
        Some(initial_cursor)
    );
    let posts = list_shared_channel_messages_after(&env.control_db, initial_cursor, i64::MAX, last_id).unwrap();
    assert_eq!(posts.len(), 2);
    let expected = format_shared_channel_prompt(&posts, recipient.session_id.clone());

    switch_model(&env).await;
    drain(&env).await;
    drain(&env).await;
    assert_eq!(provider_calls(&env), 2);
    assert_eq!(transcript_errors(&env).len(), 1);
    let delivered = env
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::Custom(custom)
                if custom.get("customType").and_then(js_json::JsValue::as_string) == Some(&"shared_channel".into()) =>
            {
                custom.get("content").and_then(js_json::JsValue::as_string).cloned()
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(delivered, vec![expected]);
    assert_eq!(
        read_shared_channel_cursor(&env.control_db, &recipient).unwrap(),
        Some(last_id)
    );
    env.session.dispose();
}
