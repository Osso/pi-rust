//! Messages the user or a parent sends to a running child: wake, storage order and grouping.

use super::detach::{RecordingDetachHandle, bind_target_listener, register_mailbox_listener, reserve_running_agent};
use super::*;
use pi_ai::types::InputSource;
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{
    BeforeAgentStartEvent, BeforeAgentStartEventResult, CustomMessageContent, CustomMessagePayload, ExtensionContext,
    HandlerError, LoadExtensionsResult,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

/// Shorter than the 30 s mailbox poll, so only a wake signal can satisfy it.
const WAKE_LIMIT: Duration = Duration::from_secs(10);

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    tokio::time::timeout(WAKE_LIMIT, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

fn steer(env: &TestEnv, store: &Arc<MultiAgentStore>, text: &str, from_user: Option<bool>) {
    register_mailbox_listener(env, None);
    let result = request_agent_steering(
        store,
        &AgentSteeringRequest {
            agent_id: "agent_1".into(),
            message: text.into(),
            file_refs: None,
            from_user,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(env),
        },
        None,
    )
    .expect("steering request");
    assert!(matches!(result, AgentSteeringRequestResult::Ok { .. }), "{result:?}");
}

fn stored_transcript(env: &TestEnv) -> String {
    std::fs::read_to_string(js_json::encode_node_utf8(&session_path(env))).unwrap_or_default()
}

fn replies(count: usize) -> Vec<pi_ai::providers::faux::FauxResponseStep> {
    (0..count)
        .map(|_| faux_assistant_message("reply", FauxAssistantMessageOptions::default()).into())
        .collect()
}

#[tokio::test]
async fn steering_wakes_an_idle_child_before_its_next_poll() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let store = reserve_running_agent(&env);
    env.faux.set_responses(replies(1));

    steer(&env, &store, "Look at this", Some(true));

    wait_until("the child read the message", || {
        user_texts(&env.session) == [JsString::from("Look at this")]
    })
    .await;
    env.session.agent().wait_for_idle().await;
}

/// An extension whose start hook waits for the returned signal, then adds a hidden note.
async fn slow_start_hook() -> (LoadExtensionsResult, Arc<Notify>) {
    let release = Arc::new(Notify::new());
    let hook_release = Arc::clone(&release);
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let release = Arc::clone(&hook_release);
        api.on_before_agent_start(move |_event: BeforeAgentStartEvent, _context: ExtensionContext| {
            let release = Arc::clone(&release);
            Box::pin(async move {
                release.notified().await;
                Ok(Some(BeforeAgentStartEventResult {
                    message: Some(CustomMessagePayload {
                        custom_type: "memory".into(),
                        content: CustomMessageContent::Text("remembered fact".into()),
                        display: false,
                        details: None,
                    }),
                    system_prompt: None,
                }))
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
        })
        .expect("register start hook");
        Box::pin(async { Ok(()) })
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        bus,
        runtime.clone(),
        &"/fixture/slow-start.rs".into(),
    )
    .await
    .expect("load slow start hook");
    let extensions = LoadExtensionsResult {
        extensions: vec![extension],
        errors: Vec::new(),
        runtime,
    };
    (extensions, release)
}

#[tokio::test]
async fn user_message_is_shown_and_stored_while_a_start_hook_still_runs() {
    let (extensions, release) = slow_start_hook().await;
    let env = test_env_with_resources(true, Vec::new(), Some(extensions)).await;
    env.session.agent().set_convert_to_llm(Arc::new(|messages| {
        Box::pin(async move { pi_agent_core::harness::messages::convert_to_llm(&messages) })
    }));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    env.faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |context, _, _, _| {
                let messages = serde_json::to_string(&context.messages).expect("serialize request");
                captured.lock().unwrap().push(messages);
                Box::pin(async { Ok(faux_assistant_message("reply", FauxAssistantMessageOptions::default())) })
            },
        ))]);
    let session = env.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("Typed text", PromptOptions::default()).await });

    wait_until("the message is in the session", || {
        user_texts(&env.session) == [JsString::from("Typed text")]
    })
    .await;
    assert!(env.session.is_streaming(), "the run is active while the hook works");
    assert!(requests.lock().unwrap().is_empty(), "the model waits for the hook");

    release.notify_one();
    prompt.await.expect("prompt task").expect("prompt completes");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let typed = requests[0].find("Typed text").expect("request has the message");
    let note = requests[0].find("remembered fact").expect("request has the hook note");
    assert!(typed < note, "the hook note follows the message");
    let transcript = stored_transcript(&env);
    assert!(transcript.find("Typed text").unwrap() < transcript.find("remembered fact").unwrap());
}

#[tokio::test(start_paused = true)]
async fn user_messages_stay_separate_from_each_other_and_from_other_mail() {
    let env = test_env(true).await;
    // Reserve and send before binding, so all mail waits when the child first reads it.
    register_mailbox_listener(&env, Some("agent_1".into()));
    let store = reserve_running_agent(&env);
    steer(&env, &store, "from the parent", None);
    steer(&env, &store, "typed one", Some(true));
    steer(&env, &store, "typed two", Some(true));
    bind_target_listener(&env).await;
    env.faux.set_responses(replies(4));

    env.session.drain_runtime_coordination().await.expect("deliver mail");

    let received = env
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => Some(user.input_source),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        received,
        [
            Some(InputSource::Extension),
            Some(InputSource::Interactive),
            Some(InputSource::Interactive)
        ]
    );
    let texts = user_texts(&env.session);
    assert!(texts[0].to_utf8().unwrap().ends_with("from the parent"), "{texts:?}");
    assert_eq!(texts[1..], [JsString::from("typed one"), JsString::from("typed two")]);
    assert_eq!(stored_transcript(&env).matches("typed one").count(), 1);
}

#[tokio::test]
async fn message_reaches_a_turn_that_another_message_started() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let store = reserve_running_agent(&env);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (stream_entered, stream_release) = (Arc::clone(&entered), Arc::clone(&release));
    let mut responses = vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |_, _, _, _| {
            let (entered, release) = (Arc::clone(&stream_entered), Arc::clone(&stream_release));
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(faux_assistant_message("reply", FauxAssistantMessageOptions::default()))
            })
        },
    ))];
    responses.extend(replies(1));
    env.faux.set_responses(responses);
    let registry = env
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .expect("registry lookup")
        .expect("session tool-detach registry");
    let detached = Arc::new(AtomicUsize::new(0));
    let _tool = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&detached))));
    steer(&env, &store, "first", Some(true));
    tokio::time::timeout(WAKE_LIMIT, entered.notified())
        .await
        .expect("the first message starts a turn");

    let before = detached.load(Ordering::SeqCst);
    steer(&env, &store, "second", Some(true));

    wait_until("the running tool is detached", || {
        detached.load(Ordering::SeqCst) > before
    })
    .await;
    release.notify_one();
    wait_until("the child read both messages", || user_texts(&env.session).len() == 2).await;
    env.session.agent().wait_for_idle().await;
}

/// Live 2026-12-24: a parent steered a child whose failed request waited for its retry. The steer
/// joined the retried run, but the child was marked completed at once and the run went on.
#[tokio::test]
async fn steering_during_a_retry_delay_completes_the_child_only_when_its_run_ends() {
    use pi_ai::providers::faux::FauxResponseStep;
    use pi_coding_agent::core::agent_session::AgentSessionEvent;

    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let store = reserve_running_agent(&env);
    let short_delay = pi_js_compat::js_json!({"retry": {"baseDelayMs": 1000, "maxBackoffMs": 1000}});
    env.session
        .settings_manager()
        .apply_overrides(short_delay.as_object().expect("settings object"));
    let retry_started = Arc::new(Notify::new());
    let retry_notification = Arc::clone(&retry_started);
    env.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry_notification.notify_one();
        }
    }));
    let release = Arc::new(Notify::new());
    let held_release = Arc::clone(&release);
    let held_report = FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
        let release = Arc::clone(&held_release);
        Box::pin(async move {
            let signal = options
                .and_then(|options| options.stream.request.signal)
                .expect("request abort signal");
            let (text, stop_reason) = tokio::select! {
                () = release.notified() => ("final report", None),
                _ = signal.wait() => ("", Some(pi_ai::types::StopReason::Aborted)),
            };
            Ok(faux_assistant_message(
                text,
                FauxAssistantMessageOptions {
                    stop_reason,
                    ..Default::default()
                },
            ))
        })
    }));
    let overloaded = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("overloaded_error".into()),
            ..Default::default()
        },
    );
    // The steer stops the retried request, and the same run sends the next one.
    env.faux
        .set_responses(vec![overloaded.into(), held_report.clone(), held_report]);

    let session = env.session.clone();
    let run = tokio::spawn(async move { session.prompt("task", PromptOptions::default()).await });
    tokio::time::timeout(WAKE_LIMIT, retry_started.notified())
        .await
        .expect("the failed request is retried");
    steer(&env, &store, "status?", None);
    wait_until("the retried run got the steer", || user_texts(&env.session).len() == 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let agent = store.get_agent(&"agent_1".into()).expect("agent");
    assert!(env.session.is_streaming(), "the retried run is still alive");
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);

    release.notify_one();
    tokio::time::timeout(WAKE_LIMIT, run)
        .await
        .expect("the run ends")
        .expect("prompt task")
        .expect("prompt");
    let agent = store.get_agent(&"agent_1".into()).expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    let result = agent.result.expect("the completed child has a result");
    assert_eq!(result.summary, Some("final report".into()));
}
