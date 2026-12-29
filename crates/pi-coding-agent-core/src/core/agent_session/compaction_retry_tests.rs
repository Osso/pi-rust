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
const DEFAULT_PROMPT_CACHE_TTL_MS: f64 = 5.0 * 60_000.0;
const NEAR_EXPIRY_MARGIN_MS: f64 = 10_000.0;

mod cached_summary;
#[cfg(target_os = "linux")]
mod memory;
mod ordering;
mod threshold;

mod scripted_registry {
    use crate as pi_coding_agent;
    include!(concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
        "/tests/support/scripted_registry.rs"
    ));

    pub fn register_scripted_provider_with_request_trace(
        registry: &pi_coding_agent::core::model_registry::ModelRegistry,
        provider: Arc<dyn pi_ai::models::Provider>,
        request_trace: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        use pi_coding_agent::core::model_registry::ProviderConfigInput;
        let models = provider.get_models().expect("scripted provider models");
        let first = models.first().expect("scripted provider model");
        let id = provider.id().to_owned();
        let config = ProviderConfigInput {
            name: Some(provider.name().into()),
            api: Some(first.api.clone()),
            base_url: Some(first.base_url.clone()),
            api_key: Some("fixture".into()),
            models: Some(models.into_iter().map(Into::into).collect()),
            stream_simple: Some(Arc::new(move |model, context, options| {
                request_trace
                    .lock()
                    .expect("provider request trace")
                    .push(serde_json::to_value(&context.messages).expect("serialize provider request messages"));
                provider.stream_simple(model, context, options.unwrap_or_default())
            })),
            ..Default::default()
        };
        registry
            .register_provider(&id, config)
            .expect("scripted provider registration");
    }
}

async fn create_compaction_retry_session() -> (AgentSession, tempfile::TempDir) {
    let (session, _, directory) = create_session_with_compaction_settings(
        serde_json::json!({
            "enabled": true,
            "keepRecentMessages": 1,
            "reserveTokens": 5_000
        }),
        true,
        4096.0,
        None,
    )
    .await;
    (session, directory)
}

async fn create_session_with_compaction_settings(
    compaction_settings: serde_json::Value,
    seed_history: bool,
    max_tokens: f64,
    request_trace: Option<Arc<Mutex<Vec<serde_json::Value>>>>,
) -> (AgentSession, FauxProviderHandle, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("temporary session directory");
    let (mut options, faux) =
        compaction_session_options(directory.path(), compaction_settings, max_tokens, request_trace);
    let mut manager = SessionManager::in_memory(options.cwd.as_ref(), None).expect("session manager");
    if seed_history {
        seed_compactable_session(&mut manager);
    }
    options.session_manager = Some(manager);
    let session = create_agent_session(options).await.expect("agent session").session;
    (session, faux, directory)
}

fn compaction_session_options(
    directory: &std::path::Path,
    compaction_settings: serde_json::Value,
    max_tokens: f64,
    request_trace: Option<Arc<Mutex<Vec<serde_json::Value>>>>,
) -> (CreateAgentSessionOptions, FauxProviderHandle) {
    let cwd = JsString::from(directory.to_string_lossy().into_owned());
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".to_owned(),
            name: Some("Faux Model".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(100_000.0),
            max_tokens: Some(max_tokens),
        }]),
        ..Default::default()
    });
    let mut auth_data = serde_json::Map::new();
    auth_data.insert(
        "faux".to_owned(),
        serde_json::json!({"type": "api_key", "key": "faux-key"}),
    );
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(auth_data)).expect("model registry");
    if let Some(request_trace) = request_trace {
        scripted_registry::register_scripted_provider_with_request_trace(
            &model_registry,
            Arc::clone(&faux.provider),
            request_trace,
        );
    } else {
        scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    }

    let mut settings = JsObject::new();
    settings.insert(JsString::from("compaction"), JsValue::from(compaction_settings));
    let settings_manager = SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default());
    let control_db_path = JsString::from(directory.join("control.db").to_string_lossy().into_owned());
    let options = CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(model_registry),
        model: Some(faux.get_model(None).expect("faux model")),
        thinking_level: Some(ThinkingLevel::Off),
        no_tools: Some(NoTools::All),
        resource_loader: Some(StaticResourceLoader::new()),
        settings_manager: Some(Arc::new(Mutex::new(settings_manager))),
        control_db_path: Some(control_db_path),
        ..Default::default()
    };
    (options, faux)
}

fn append_message_to_session_and_agent(
    session: &AgentSession,
    mut message: AgentMessage,
) -> pi_agent_core::agent::AgentMessageIdentity {
    if let AgentMessage::Assistant(assistant) = &mut message {
        // A real turn records the prefix of its request.
        let request = futures_util::FutureExt::now_or_never(session.agent().next_request(None));
        let (context, options) = request.expect("no pending context hook").expect("next request");
        assistant.request_prefix_hash = Some(context.prefix_hash(options.reasoning));
    }
    let identity = session.agent().append_message(message.clone());
    let mut manager = session.session_manager();
    let entry_id = manager.append_message(message).expect("session message");
    manager
        .bind_message_identity(&entry_id, identity.clone())
        .expect("session message identity");
    drop(manager);
    identity
}

fn append_usage_anchor_at(session: &AgentSession, timestamp: f64, tokens: f64) {
    let mut anchor = faux_assistant_message(
        "usage anchor",
        FauxAssistantMessageOptions {
            timestamp: Some(timestamp),
            ..Default::default()
        },
    );
    anchor.usage.input = tokens;
    anchor.usage.total_tokens = tokens;
    append_message_to_session_and_agent(session, AgentMessage::Assistant(Box::new(anchor)));
}

fn response_stream(message: pi_ai::types::AssistantMessage) -> pi_ai::utils::event_stream::AssistantMessageEventStream {
    let reason = match message.stop_reason {
        pi_ai::types::StopReason::Error => pi_ai::types::DoneReason::Error,
        pi_ai::types::StopReason::Length => pi_ai::types::DoneReason::Length,
        pi_ai::types::StopReason::ToolUse => pi_ai::types::DoneReason::ToolUse,
        _ => pi_ai::types::DoneReason::Stop,
    };
    let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
    sender.push(pi_ai::types::AssistantMessageEvent::Start {
        partial: message.clone(),
    });
    sender.push(pi_ai::types::AssistantMessageEvent::Done { reason, message });
    stream
}

fn rate_limited_error_response(model: &Model) -> pi_ai::types::AssistantMessage {
    let mut response =
        pi_ai::types::AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    response.stop_reason = pi_ai::types::StopReason::Error;
    response.error_message = Some(JsString::from("429 Too Many Requests: rate limit reached for requests"));
    response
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
async fn background_rate_limit_allows_foreground_overflow_retry_request() {
    const BACKGROUND_START_TOKENS: f64 = 40.0;
    const FOREGROUND_THRESHOLD_TOKENS: f64 = 70_000.0;
    const FAILURE_WAIT_ATTEMPTS: usize = 100;
    const FAILURE_POLL_INTERVAL: Duration = Duration::from_millis(10);
    const TURN_PREFIX_SUMMARY_RESPONSE: &str = "answered after overflow recovery";

    let request_trace = Arc::new(Mutex::new(Vec::new()));
    let (session, faux, _directory) = create_session_with_compaction_settings(
        serde_json::json!({
            "enabled": true,
            "keepRecentMessages": 1,
            "backgroundStartTokens": BACKGROUND_START_TOKENS,
            "thresholdTokens": FOREGROUND_THRESHOLD_TOKENS
        }),
        false,
        100.0,
        Some(Arc::clone(&request_trace)),
    )
    .await;

    let (trigger, identity) = seed_background_retry_trigger(&session, BACKGROUND_START_TOKENS);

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
    let turn_prefix_summary_calls = script_background_retry_responses(&faux, TURN_PREFIX_SUMMARY_RESPONSE);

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
    assert_eq!(faux.get_pending_response_count(), 3);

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
    let requests = request_trace.lock().expect("provider request trace").clone();
    assert_eq!(provider_calls, 5);
    assert_eq!(pending_responses, 0);
    assert_eq!(requests.len(), 5);
    assert_eq!(turn_prefix_summary_calls.load(Ordering::SeqCst), 1);
    assert_background_retry_request_trace(&requests);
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

fn seed_background_retry_trigger(
    session: &AgentSession,
    background_start_tokens: f64,
) -> (AssistantMessage, pi_agent_core::agent::AgentMessageIdentity) {
    append_message_to_session_and_agent(
        session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("older question")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }),
    );
    append_message_to_session_and_agent(
        session,
        AgentMessage::Assistant(Box::new(faux_assistant_message("older answer", Default::default()))),
    );
    append_message_to_session_and_agent(
        session,
        AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from("background trigger")),
            input_source: None,
            provider_native: None,
            timestamp: 3.0,
        }),
    );
    let mut trigger = faux_assistant_message("triggered background compaction", Default::default());
    trigger.usage.input = background_start_tokens;
    trigger.usage.total_tokens = background_start_tokens;
    let identity = append_message_to_session_and_agent(session, AgentMessage::Assistant(Box::new(trigger.clone())));

    (trigger, identity)
}

fn script_background_retry_responses(faux: &FauxProviderHandle, turn_prefix_summary_text: &str) -> Arc<AtomicUsize> {
    let mut turn_prefix_summary_response = faux_assistant_message(turn_prefix_summary_text, Default::default());
    turn_prefix_summary_response.usage.input = 1.0;
    turn_prefix_summary_response.usage.total_tokens = 1.0;
    let turn_prefix_summary_calls = Arc::new(AtomicUsize::new(0));
    let captured_turn_prefix_summary_calls = Arc::clone(&turn_prefix_summary_calls);
    let turn_prefix_summary_step = FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let calls = Arc::clone(&captured_turn_prefix_summary_calls);
        let response = turn_prefix_summary_response.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(response)
        })
    }));
    // The script contains four replies; the fifth request gets Faux's default error.
    faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Error),
                error_message: Some("429 Too Many Requests: rate limit reached for requests".into()),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Error),
                error_message: Some("Error: exceeded request buffer limit while retrying upstream".into()),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("foreground compaction summary", Default::default()).into(),
        turn_prefix_summary_step,
    ]);

    turn_prefix_summary_calls
}

fn assert_background_retry_request_trace(requests: &[serde_json::Value]) {
    let request_roles = requests
        .iter()
        .map(|messages| {
            messages
                .as_array()
                .expect("provider request messages")
                .iter()
                .map(|message| message["role"].as_str().expect("provider message role").to_owned())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        request_roles,
        [
            // The speculative summary continues the conversation; the overflow summary sends it as text.
            vec!["user", "assistant", "user", "assistant", "user"],
            vec!["user", "assistant", "user", "assistant", "user"],
            vec!["user"],
            vec!["user"],
            vec!["user"]
        ]
    );
    let request_text = requests.iter().map(serde_json::Value::to_string).collect::<Vec<_>>();
    assert!(request_text[0].contains("Create a structured context checkpoint summary"));
    assert!(request_text[1].contains("next question"));
    assert!(request_text[2].contains("background trigger"));
    assert!(request_text[2].contains("Create a structured context checkpoint summary"));
    assert!(request_text[3].contains("This is the PREFIX of a turn"));
    assert!(
        request_text[4].contains("conversation history before this point was compacted into the following summary")
    );
    assert!(request_text[4].contains("foreground compaction summary"));
    assert!(request_text[4].contains("answered after overflow recovery"));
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
    append_usage_anchor_at(&session, pi_js_compat::date::js_now_millis(), 100_000.0);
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

#[tokio::test]
async fn threshold_compaction_is_skipped_when_disabled_without_a_compaction_extension() {
    let (session, faux, _directory) = create_session_with_compaction_settings(
        serde_json::json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 99_000}),
        true,
        4096.0,
        None,
    )
    .await;
    faux.set_responses(vec![faux_assistant_message("done", Default::default()).into()]);
    let compaction_events = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::clone(&compaction_events);
    session.subscribe(Arc::new(move |event| match event {
        AgentSessionEvent::CompactionStart(start) => events.lock().unwrap().push(start.reason.clone()),
        AgentSessionEvent::CompactionEnd(end) => events.lock().unwrap().push(end.reason.clone()),
        _ => {}
    }));

    session.prompt("go", PromptOptions::default()).await.expect("prompt");

    assert!(compaction_events.lock().unwrap().is_empty(), "{compaction_events:?}");
    session.dispose();
}

#[tokio::test(start_paused = true)]
async fn proactive_idle_summary_stops_retries_at_cache_expiry_and_disables_provider_retries() {
    const CONNECTION_RESET: &str = "ECONNRESET: The socket connection was closed unexpectedly";
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    append_usage_anchor_at(
        &session,
        now - DEFAULT_PROMPT_CACHE_TTL_MS + NEAR_EXPIRY_MARGIN_MS,
        150_000.0,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let retries = Arc::new(Mutex::new(Vec::new()));
    let calls_for_stream = Arc::clone(&calls);
    let retries_for_stream = Arc::clone(&retries);
    let stream_fn: StreamFn = Arc::new(move |model, _context, options| {
        calls_for_stream.fetch_add(1, Ordering::SeqCst);
        retries_for_stream
            .lock()
            .expect("provider retry settings")
            .push(options.stream.request.max_retries);
        let mut response =
            pi_ai::types::AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
        response.stop_reason = pi_ai::types::StopReason::Error;
        response.error_message = Some(JsString::from(CONNECTION_RESET));
        response.retry_after_ms = Some(15_000.0);
        Box::pin(async move { Ok(response_stream(response)) })
    });
    session.agent().set_stream_fn(stream_fn);

    let continued = session
        .run_auto_compaction("idle", false, false)
        .await
        .expect("idle compaction attempt");

    assert!(!continued);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(retries.lock().expect("provider retry settings").as_slice(), [Some(0.0)]);
    session.dispose();
}

#[tokio::test(start_paused = true)]
async fn proactive_background_summary_stops_retries_at_cache_expiry_and_disables_provider_retries() {
    const CONNECTION_RESET: &str = "ECONNRESET: The socket connection was closed unexpectedly";
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    append_usage_anchor_at(
        &session,
        now - DEFAULT_PROMPT_CACHE_TTL_MS + NEAR_EXPIRY_MARGIN_MS,
        100_000.0,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let retries = Arc::new(Mutex::new(Vec::new()));
    let first_call = Arc::new(tokio::sync::Semaphore::new(0));
    let calls_for_stream = Arc::clone(&calls);
    let retries_for_stream = Arc::clone(&retries);
    let first_call_for_stream = Arc::clone(&first_call);
    let stream_fn: StreamFn = Arc::new(move |model, _context, options| {
        let call_index = calls_for_stream.fetch_add(1, Ordering::SeqCst);
        retries_for_stream
            .lock()
            .expect("provider retry settings")
            .push(options.stream.request.max_retries);
        let mut response =
            pi_ai::types::AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
        response.stop_reason = pi_ai::types::StopReason::Error;
        response.error_message = Some(JsString::from(CONNECTION_RESET));
        response.retry_after_ms = Some(15_000.0);
        let first_call = Arc::clone(&first_call_for_stream);
        Box::pin(async move {
            if call_index == 0 {
                first_call
                    .acquire()
                    .await
                    .expect("release first background request")
                    .forget();
            }
            Ok(response_stream(response))
        })
    });
    session.agent().set_stream_fn(stream_fn);

    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("start background compaction");
    let generation = lock(&session.inner.background_compaction_cache)
        .as_ref()
        .expect("background cache")
        .generation
        .clone();
    first_call.add_permits(1);
    generation.await;

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(retries.lock().expect("provider retry settings").as_slice(), [Some(0.0)]);
    session.dispose();
}

#[tokio::test]
async fn cold_idle_summary_cancels_before_request_without_failure_cooldown() {
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    append_usage_anchor_at(&session, now - DEFAULT_PROMPT_CACHE_TTL_MS - 1_000.0, 150_000.0);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_stream = Arc::clone(&calls);
    let stream_fn: StreamFn = Arc::new(move |model, _context, _options| {
        calls_for_stream.fetch_add(1, Ordering::SeqCst);
        let response = rate_limited_error_response(&model);
        Box::pin(async move { Ok(response_stream(response)) })
    });
    session.agent().set_stream_fn(stream_fn);
    let ends = Arc::new(Mutex::new(Vec::new()));
    let ends_for_listener = Arc::clone(&ends);
    session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            ends_for_listener.lock().expect("compaction ends").push((
                end.reason.clone(),
                end.aborted,
                end.error_message.clone(),
            ));
        }
    }));

    let continued = session
        .run_auto_compaction("idle", false, false)
        .await
        .expect("cold idle compaction");

    assert!(!continued);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        ends.lock().expect("compaction ends").as_slice(),
        [("idle".to_owned(), true, None)]
    );
    assert!(!session.compaction_retry_cooldown_active_at(pi_js_compat::date::js_now_millis()));
    session.dispose();
}

#[tokio::test]
async fn cold_background_summary_cancels_before_request_without_failure_cooldown() {
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    append_usage_anchor_at(&session, now - DEFAULT_PROMPT_CACHE_TTL_MS - 1_000.0, 100_000.0);
    let calls = Arc::new(AtomicUsize::new(0));
    let release_request = Arc::new(tokio::sync::Semaphore::new(0));
    let calls_for_stream = Arc::clone(&calls);
    let release_for_stream = Arc::clone(&release_request);
    let stream_fn: StreamFn = Arc::new(move |model, _context, _options| {
        calls_for_stream.fetch_add(1, Ordering::SeqCst);
        let response = rate_limited_error_response(&model);
        let release = Arc::clone(&release_for_stream);
        Box::pin(async move {
            release
                .acquire()
                .await
                .expect("release cold background request")
                .forget();
            Ok(response_stream(response))
        })
    });
    session.agent().set_stream_fn(stream_fn);

    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("start cold background compaction");
    tokio::time::sleep(Duration::from_millis(20)).await;

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(lock(&session.inner.background_compaction_cache).is_none());
    assert!(!session.background_compaction_retry_active(pi_js_compat::date::js_now_millis()));
    assert!(!session.compaction_retry_cooldown_active_at(pi_js_compat::date::js_now_millis()));
    session.dispose();
}

#[tokio::test]
async fn expired_tool_turn_context_skips_background_compaction() {
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    let mut tool_turn = faux_assistant_message(
        "tool turn",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            timestamp: Some(now - DEFAULT_PROMPT_CACHE_TTL_MS - 1_000.0),
            ..Default::default()
        },
    );
    tool_turn.usage.input = 80_000.0;
    tool_turn.usage.total_tokens = 80_000.0;
    append_message_to_session_and_agent(&session, AgentMessage::Assistant(Box::new(tool_turn.clone())));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_stream = Arc::clone(&calls);
    let stream_fn: StreamFn = Arc::new(move |model, _context, _options| {
        calls_for_stream.fetch_add(1, Ordering::SeqCst);
        let response = rate_limited_error_response(&model);
        Box::pin(async move { Ok(response_stream(response)) })
    });
    session.agent().set_stream_fn(stream_fn);

    session
        .start_background_compaction_during_tool_turn(&tool_turn)
        .await
        .expect("tool turn background check");

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(lock(&session.inner.background_compaction_cache).is_none());
    assert!(!session.background_compaction_retry_active(pi_js_compat::date::js_now_millis()));
    assert!(!session.compaction_retry_cooldown_active_at(pi_js_compat::date::js_now_millis()));
    session.dispose();
}

#[tokio::test]
async fn switched_model_skips_background_compaction_spawn() {
    let (session, _directory) = create_compaction_retry_session().await;
    let now = pi_js_compat::date::js_now_millis();
    append_usage_anchor_at(&session, now, 80_000.0);
    let mut other_model = session.model();
    other_model.id = "faux-other".to_owned();
    session.set_model(other_model).await.expect("switch active model");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_stream = Arc::clone(&calls);
    let stream_fn: StreamFn = Arc::new(move |model, _context, _options| {
        calls_for_stream.fetch_add(1, Ordering::SeqCst);
        let response = rate_limited_error_response(&model);
        Box::pin(async move { Ok(response_stream(response)) })
    });
    session.agent().set_stream_fn(stream_fn);

    session
        .start_background_compaction(80_000.0, 100_000.0)
        .await
        .expect("background start gate");

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(lock(&session.inner.background_compaction_cache).is_none());
    assert!(!session.background_compaction_retry_active(pi_js_compat::date::js_now_millis()));
    assert!(!session.compaction_retry_cooldown_active_at(pi_js_compat::date::js_now_millis()));
    session.dispose();
}
