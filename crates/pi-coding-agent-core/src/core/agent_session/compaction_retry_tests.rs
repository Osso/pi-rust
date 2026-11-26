use super::*;
use crate::core::auth_storage::AuthStorage;
use crate::core::compaction_retry::MAX_CONSECUTIVE_COMPACTION_FAILURES;
use crate::core::resource_loader::StaticResourceLoader;
use crate::core::sdk::{CreateAgentSessionOptions, NoTools, create_agent_session};
use crate::core::settings_manager::SettingsManagerCreateOptions;
use pi_agent_core::agent::types::{AgentError, StreamFn};
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, FauxResponseStep,
    RegisterFauxProviderOptions, faux_assistant_message, faux_provider,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const RETRY_EXPIRY_WAIT: Duration = Duration::from_millis(1_100);

fn response_step_with_context_trace(
    label: &'static str,
    response: pi_ai::AssistantMessage,
    trace: Arc<Mutex<Vec<(u64, &'static str, String)>>>,
) -> FauxResponseStep {
    FauxResponseStep::Factory(Arc::new(move |context, _, state, _| {
        let response = response.clone();
        let trace = Arc::clone(&trace);
        let has_system_prompt = context.system_prompt.is_some();
        let message_count = context.messages.len();
        let last_message = context
            .messages
            .last()
            .map(|message| {
                serde_json::to_value(message)
                    .expect("serialize provider request message")
                    .to_string()
            })
            .unwrap_or_default();
        let last_message_preview = last_message.chars().take(240).collect::<String>();
        let context = format!(
            "has_system_prompt={has_system_prompt}; message_count={message_count}; last_message={last_message_preview:?}"
        );
        let call_count = state.call_count;
        Box::pin(async move {
            trace
                .lock()
                .expect("provider request trace")
                .push((call_count, label, context));
            Ok(response)
        })
    }))
}

mod scripted_registry {
    use crate as pi_coding_agent;
    include!(concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
        "/tests/support/scripted_registry.rs"
    ));
}

async fn create_compaction_retry_session() -> (AgentSession, tempfile::TempDir) {
    let (session, _, directory) = create_session_with_compaction_settings(
        serde_json::json!({
            "enabled": true,
            "keepRecentMessages": 1,
            "reserveTokens": 5_000
        }),
        true,
    )
    .await;
    (session, directory)
}

async fn create_session_with_compaction_settings(
    compaction_settings: serde_json::Value,
    seed_history: bool,
) -> (AgentSession, FauxProviderHandle, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("temporary session directory");
    let cwd = JsString::from(directory.path().to_string_lossy().to_string());
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".to_owned(),
            name: Some("Faux Model".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(100_000.0),
            max_tokens: Some(4096.0),
        }]),
        ..Default::default()
    });
    let mut auth_data = serde_json::Map::new();
    auth_data.insert(
        "faux".to_owned(),
        serde_json::json!({"type": "api_key", "key": "faux-key"}),
    );
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(auth_data)).expect("model registry");
    scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));

    let mut manager = SessionManager::in_memory(Some(&cwd), None).expect("session manager");
    if seed_history {
        seed_compactable_session(&mut manager);
    }
    let mut settings = JsObject::new();
    settings.insert(JsString::from("compaction"), JsValue::from(compaction_settings));
    let settings_manager = SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default());
    let control_db_path = JsString::from(directory.path().join("control.db").to_string_lossy().to_string());
    let session = create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(model_registry),
        model: Some(faux.get_model(None).expect("faux model")),
        thinking_level: Some(ThinkingLevel::Off),
        no_tools: Some(NoTools::All),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(manager),
        settings_manager: Some(Arc::new(Mutex::new(settings_manager))),
        control_db_path: Some(control_db_path),
        ..Default::default()
    })
    .await
    .expect("agent session")
    .session;
    (session, faux, directory)
}

fn append_message_to_session_and_agent(
    session: &AgentSession,
    message: AgentMessage,
) -> pi_agent_core::agent::AgentMessageIdentity {
    let identity = session.agent().append_message(message.clone());
    let mut manager = session.session_manager();
    let entry_id = manager.append_message(message).expect("session message");
    manager
        .bind_message_identity(&entry_id, identity.clone())
        .expect("session message identity");
    drop(manager);
    identity
}

fn seed_compactable_session(manager: &mut SessionManager) {
    manager
        .append_message(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("older message to compact")),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("older user message");
    manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "assistant response to compact",
            Default::default(),
        ))))
        .expect("older assistant message");
    for index in 0..4 {
        manager
            .append_message(AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text(format!("newer request {index}").into()),
                input_source: None,
                provider_native: None,
                timestamp: f64::from(index + 1),
            }))
            .expect("newer user message");
    }
    manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "latest answer",
            Default::default(),
        ))))
        .expect("latest assistant message");
}

#[tokio::test]
async fn background_rate_limit_does_not_block_foreground_overflow_recovery() {
    const BACKGROUND_START_TOKENS: f64 = 40.0;
    const FOREGROUND_THRESHOLD_TOKENS: f64 = 70_000.0;
    const FAILURE_WAIT_ATTEMPTS: usize = 100;
    const FAILURE_POLL_INTERVAL: Duration = Duration::from_millis(10);
    const RETRY_ANSWER: &str = "answered after overflow recovery";

    let (session, faux, _directory) = create_session_with_compaction_settings(
        serde_json::json!({
            "enabled": true,
            "keepRecentMessages": 1,
            "reserveTokens": 0,
            "backgroundStartTokens": BACKGROUND_START_TOKENS,
            "thresholdTokens": FOREGROUND_THRESHOLD_TOKENS
        }),
        false,
    )
    .await;
    session.set_auto_retry_enabled(false);

    append_message_to_session_and_agent(
        &session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("older question")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }),
    );
    append_message_to_session_and_agent(
        &session,
        AgentMessage::Assistant(Box::new(faux_assistant_message("older answer", Default::default()))),
    );
    append_message_to_session_and_agent(
        &session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("background trigger")),
            input_source: None,
            provider_native: None,
            timestamp: 3.0,
        }),
    );
    let mut trigger = faux_assistant_message("triggered background compaction", Default::default());
    trigger.usage.input = BACKGROUND_START_TOKENS;
    trigger.usage.total_tokens = BACKGROUND_START_TOKENS;
    let identity = append_message_to_session_and_agent(&session, AgentMessage::Assistant(Box::new(trigger.clone())));

    let message_trace = Arc::new(Mutex::new(Vec::new()));
    let captured_messages = Arc::clone(&message_trace);
    session.subscribe(Arc::new(move |event| {
        let AgentSessionEvent::Message(message_event) = event else {
            return;
        };
        let (phase, message) = match &message_event.event {
            pi_agent_core::agent::types::AgentEvent::MessageStart { message } => ("start", message),
            pi_agent_core::agent::types::AgentEvent::MessageEnd { message } => ("end", message),
            _ => return,
        };
        let message = serde_json::to_string(message).expect("serialize agent message");
        captured_messages
            .lock()
            .expect("agent message trace")
            .push(format!("{phase}: {message}"));
    }));
    let compaction_ends = Arc::new(Mutex::new(Vec::new()));
    let captured_ends = Arc::clone(&compaction_ends);
    session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            captured_ends.lock().expect("compaction end events").push((
                end.reason.clone(),
                end.will_retry,
                end.aborted,
            ));
        }
    }));
    let request_trace = Arc::new(Mutex::new(Vec::new()));
    faux.set_responses(vec![
        response_step_with_context_trace(
            "background rate limit",
            faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Error),
                    error_message: Some("429 Too Many Requests: rate limit reached for requests".into()),
                    ..Default::default()
                },
            ),
            Arc::clone(&request_trace),
        ),
        response_step_with_context_trace(
            "foreground overflow",
            faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Error),
                    error_message: Some("Error: exceeded request buffer limit while retrying upstream".into()),
                    ..Default::default()
                },
            ),
            Arc::clone(&request_trace),
        ),
        response_step_with_context_trace(
            "foreground summary",
            faux_assistant_message("foreground compaction summary", Default::default()),
            Arc::clone(&request_trace),
        ),
        response_step_with_context_trace(
            "overflow retry",
            faux_assistant_message(RETRY_ANSWER, Default::default()),
            Arc::clone(&request_trace),
        ),
        response_step_with_context_trace(
            "fifth request sentinel",
            faux_assistant_message("fifth provider request", Default::default()),
            Arc::clone(&request_trace),
        ),
        response_step_with_context_trace(
            "sixth request sentinel",
            faux_assistant_message("sixth provider request", Default::default()),
            Arc::clone(&request_trace),
        ),
    ]);

    let continued = session
        .check_compaction(&trigger, Some(&identity), false)
        .await
        .expect("start background compaction");
    assert!(!continued);
    for _ in 0..FAILURE_WAIT_ATTEMPTS {
        if session.background_compaction_retry_active(pi_js_compat::date::js_now_millis()) {
            break;
        }
        tokio::time::sleep(FAILURE_POLL_INTERVAL).await;
    }
    assert!(session.background_compaction_retry_active(pi_js_compat::date::js_now_millis()));
    assert!(!session.compaction_retry_cooldown_active());
    assert_eq!(faux.state().lock().expect("provider state").call_count, 1);
    assert_eq!(faux.get_pending_response_count(), 5);

    session
        .prompt("next question", Default::default())
        .await
        .expect("foreground overflow recovery");

    assert!(
        compaction_ends
            .lock()
            .expect("compaction end events")
            .iter()
            .any(|(reason, will_retry, aborted)| reason == "overflow" && *will_retry && !*aborted)
    );
    let provider_calls = faux.state().lock().expect("provider state").call_count;
    let pending_responses = faux.get_pending_response_count();
    let messages = session.messages();
    assert_eq!(
        provider_calls,
        4,
        "pending_responses={pending_responses}, requests={:#?}, messages={:#?}",
        *request_trace.lock().expect("provider request trace"),
        *message_trace.lock().expect("agent message trace")
    );
    assert_eq!(pending_responses, 0);
    assert!(
        messages.iter().any(|message| matches!(
            message,
            AgentMessage::Assistant(assistant)
                if assistant.content.iter().any(|content| matches!(
                    content,
                    pi_ai::types::AssistantContent::Text(text) if text.text == RETRY_ANSWER
                ))
        )),
        "provider_calls={provider_calls}, pending_responses={pending_responses}, messages={messages:?}"
    );
    assert_eq!(
        session
            .session_manager()
            .get_entries()
            .iter()
            .filter(|entry| entry.entry_type() == "compaction")
            .count(),
        1
    );
    session.dispose();
}

#[tokio::test]
async fn repeated_rate_limited_auto_compaction_stops_after_three_failures() {
    let (session, _directory) = create_compaction_retry_session().await;
    let summary_requests = Arc::new(AtomicUsize::new(0));
    let request_count = Arc::clone(&summary_requests);
    let stream_fn: StreamFn = Arc::new(move |_, _, _| {
        let request_count = Arc::clone(&request_count);
        Box::pin(async move {
            request_count.fetch_add(1, Ordering::SeqCst);
            Err(AgentError::new(
                "Summarization failed: 429 Too Many Requests; try again in 0.001s",
            ))
        })
    });
    session.agent().set_stream_fn(stream_fn);
    let compaction_errors = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::clone(&compaction_errors);
    session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event
            && let Some(message) = &end.error_message
        {
            errors.lock().expect("compaction errors").push(message.clone());
        }
    }));

    for attempt in 0..MAX_CONSECUTIVE_COMPACTION_FAILURES {
        let continued = session
            .run_auto_compaction("threshold", false, false)
            .await
            .expect("automatic compaction");
        assert!(!continued);
        if attempt + 1 < MAX_CONSECUTIVE_COMPACTION_FAILURES {
            tokio::time::sleep(RETRY_EXPIRY_WAIT).await;
        }
    }
    let continued = session
        .run_auto_compaction("threshold", false, false)
        .await
        .expect("automatic compaction after failure limit");
    assert!(!continued);

    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("background compaction after failure limit");
    for _ in 0..20 {
        if summary_requests.load(Ordering::SeqCst) > 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(summary_requests.load(Ordering::SeqCst), 3);

    let manual_error = session
        .compact(None)
        .await
        .expect_err("manual compaction remains available during the cooldown");
    assert!(manual_error.message().contains("429 Too Many Requests"));
    assert_eq!(summary_requests.load(Ordering::SeqCst), 4);

    session
        .set_model(session.model())
        .await
        .expect("model selection clears the cooldown");
    let continued = session
        .run_auto_compaction("threshold", false, false)
        .await
        .expect("automatic compaction after model selection");
    assert!(!continued);
    assert_eq!(summary_requests.load(Ordering::SeqCst), 5);

    let errors = compaction_errors.lock().expect("compaction errors").clone();
    assert_eq!(errors.len(), MAX_CONSECUTIVE_COMPACTION_FAILURES as usize + 2);
    assert!(
        errors
            .last()
            .expect("model-selected failure")
            .contains("429 Too Many Requests")
    );
    session.dispose();
}

#[tokio::test]
async fn compaction_start_listener_can_cancel_auto_compaction_before_provider_request() {
    let (session, _directory) = create_compaction_retry_session().await;
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_for_stream = Arc::clone(&request_count);
    session.agent().set_stream_fn(Arc::new(move |_, _, _| {
        let request_count = Arc::clone(&request_count_for_stream);
        Box::pin(async move {
            request_count.fetch_add(1, Ordering::SeqCst);
            Err(AgentError::new("unexpected provider request"))
        })
    }));

    let compacting_at_start = Arc::new(Mutex::new(Vec::new()));
    let compacting_capture = Arc::clone(&compacting_at_start);
    let end_events = Arc::new(Mutex::new(Vec::new()));
    let end_capture = Arc::clone(&end_events);
    let abort_session = session.clone();
    session.subscribe(Arc::new(move |event| match event {
        AgentSessionEvent::CompactionStart(start) if start.reason == "threshold" => {
            compacting_capture
                .lock()
                .expect("compaction start states")
                .push(abort_session.is_compacting());
            abort_session.abort_compaction();
        }
        AgentSessionEvent::CompactionEnd(end) if end.reason == "threshold" => end_capture
            .lock()
            .expect("compaction end events")
            .push((end.aborted, end.error_message.clone())),
        _ => {}
    }));

    let continued = session
        .run_auto_compaction("threshold", false, false)
        .await
        .expect("automatic compaction cancellation");

    assert!(!continued);
    assert_eq!(*compacting_at_start.lock().expect("start states"), [true]);
    assert_eq!(request_count.load(Ordering::SeqCst), 0);
    assert_eq!(*end_events.lock().expect("end events"), [(true, None)]);
    assert!(
        !lock(&session.inner.session_manager)
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
    session.dispose();
}

#[tokio::test]
async fn aborted_auto_compaction_does_not_count_toward_rate_limit_cap() {
    let (session, _directory) = create_compaction_retry_session().await;
    let request_count = Arc::new(AtomicUsize::new(0));
    let stream_started = Arc::new(tokio::sync::Notify::new());
    let release_stream = Arc::new(tokio::sync::Semaphore::new(0));
    let request_count_for_stream = Arc::clone(&request_count);
    let stream_started_for_stream = Arc::clone(&stream_started);
    let release_stream_for_stream = Arc::clone(&release_stream);
    let stream_fn: StreamFn = Arc::new(move |_, _, _| {
        let request_count = Arc::clone(&request_count_for_stream);
        let stream_started = Arc::clone(&stream_started_for_stream);
        let release_stream = Arc::clone(&release_stream_for_stream);
        Box::pin(async move {
            let attempt = request_count.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                stream_started.notify_one();
                release_stream
                    .acquire()
                    .await
                    .expect("release aborted compaction stream")
                    .forget();
            }
            Err(AgentError::new(
                "Summarization failed: 429 Too Many Requests; try again in 0.001s",
            ))
        })
    });
    session.agent().set_stream_fn(stream_fn);
    let aborted_results = Arc::new(Mutex::new(Vec::new()));
    let results = Arc::clone(&aborted_results);
    let aborted_error_message = Arc::new(Mutex::new(None));
    let error_capture = Arc::clone(&aborted_error_message);
    session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event
            && end.reason == "threshold"
        {
            results.lock().expect("compaction results").push(end.aborted);
            if end.aborted {
                *error_capture.lock().expect("aborted compaction error") = end.error_message.clone();
            }
        }
    }));

    let first_session = session.clone();
    let first_attempt = tokio::spawn(async move { first_session.run_auto_compaction("threshold", false, false).await });
    stream_started.notified().await;
    session.abort_compaction();
    release_stream.add_permits(1);
    assert!(
        !first_attempt
            .await
            .expect("aborted compaction task")
            .expect("aborted automatic compaction")
    );
    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(*aborted_results.lock().expect("compaction results"), [true]);
    assert!(aborted_error_message.lock().expect("aborted error").is_none());

    tokio::time::sleep(RETRY_EXPIRY_WAIT).await;
    for expected_requests in 2_usize..=4 {
        assert!(
            !session
                .run_auto_compaction("threshold", false, false)
                .await
                .expect("rate-limited automatic compaction")
        );
        assert_eq!(request_count.load(Ordering::SeqCst), expected_requests);
        if expected_requests < 4 {
            tokio::time::sleep(RETRY_EXPIRY_WAIT).await;
        }
    }
    assert_eq!(
        *aborted_results.lock().expect("compaction results"),
        [true, false, false, false]
    );
    session.dispose();
}

#[tokio::test]
async fn transient_background_failure_waits_before_restarting() {
    let (session, _directory) = create_compaction_retry_session().await;
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_for_stream = Arc::clone(&request_count);
    let stream_started = Arc::new(tokio::sync::Notify::new());
    let release_stream = Arc::new(tokio::sync::Semaphore::new(0));
    let stream_started_for_stream = Arc::clone(&stream_started);
    let release_stream_for_stream = Arc::clone(&release_stream);
    let stream_fn: StreamFn = Arc::new(move |_, _, _| {
        let request_count = Arc::clone(&request_count_for_stream);
        let stream_started = Arc::clone(&stream_started_for_stream);
        let release_stream = Arc::clone(&release_stream_for_stream);
        Box::pin(async move {
            request_count.fetch_add(1, Ordering::SeqCst);
            stream_started.notify_one();
            release_stream
                .acquire()
                .await
                .expect("release background stream")
                .forget();
            Err(AgentError::new("Request timed out"))
        })
    });
    session.agent().set_stream_fn(stream_fn);

    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("start first background compaction");
    let first_generation = lock(&session.inner.background_compaction_cache)
        .as_ref()
        .expect("first background cache")
        .generation
        .clone();
    stream_started.notified().await;
    release_stream.add_permits(1);
    first_generation.await;
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    let taken = session
        .take_background_compaction()
        .await
        .expect("take failed background cache");
    assert!(taken.is_none());
    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("attempt a background retry before the local deadline");
    let retry_generation = lock(&session.inner.background_compaction_cache)
        .as_ref()
        .map(|cache| cache.generation.clone());
    if let Some(generation) = retry_generation {
        stream_started.notified().await;
        release_stream.add_permits(1);
        generation.await;
    }

    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "a retryable failure must block a new background request during its cooldown"
    );
    assert!(lock(&session.inner.background_compaction_cache).is_none());

    *lock(&session.inner.background_compaction_retry_at_ms) = pi_js_compat::date::js_now_millis() - 1.0;
    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("start background compaction after the local deadline");
    let retry_generation = lock(&session.inner.background_compaction_cache)
        .as_ref()
        .expect("background cache after the local deadline")
        .generation
        .clone();
    stream_started.notified().await;
    release_stream.add_permits(1);
    retry_generation.await;
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    session.dispose();
}
