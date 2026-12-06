//! Behavioral tests for the compaction extension boundary in
//! `core/agent-session.ts`: the `session_before_compact` preflight, the
//! `compaction` provider event, and the background-cache `compaction` override.

#[path = "agent_session_compaction_events.rs"]
mod saved_events;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::sync::{Arc, Mutex};

use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider, faux_text, faux_tool_call,
};
use pi_coding_agent::core::agent_session::{AgentSession, AgentSessionEvent};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::compaction::{CompactionResult, CompactionSourceInfo, CompactionSourceType};
use pi_coding_agent::core::extensions::types::HandlerError;
use pi_coding_agent::core::extensions::types::{
    CompactionEvent, CompactionEventResult, CompactionReason, SessionBeforeCompactEvent, SessionBeforeCompactResult,
};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::resource_loader::InlineExtension;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, NoTools, create_agent_session};
use pi_coding_agent::core::session_manager::{SessionEntry, SessionManager, lock_session_manager};
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use serde_json::json;

const DISABLED_MESSAGE: &str = "Built-in compaction is disabled; enable compaction or configure a compaction extension";
const BACKGROUND_END_POLL_ATTEMPTS: usize = 100;
const BACKGROUND_END_POLL_INTERVAL_MS: u64 = 10;
const HIGH_CONTEXT_USAGE_TOKENS: f64 = 80_000.0;

fn faux_model() -> FauxModelDefinition {
    FauxModelDefinition {
        id: "faux-1".to_owned(),
        name: Some("Faux Model".into()),
        reasoning: Some(true),
        input: None,
        cost: None,
        context_window: Some(100_000.0),
        max_tokens: Some(4096.0),
    }
}

async fn model_registry(faux: &FauxProviderHandle) -> ModelRegistry {
    let mut data = serde_json::Map::new();
    data.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(data)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

fn settings(compaction: serde_json::Value) -> Settings {
    let mut map = serde_json::Map::new();
    map.insert("compaction".to_owned(), compaction);
    map.into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>()
}

struct Captured {
    before: Vec<SessionBeforeCompactEvent>,
    compaction: Vec<CompactionEvent>,
    compaction_started: Option<Arc<tokio::sync::Notify>>,
    compaction_release: Option<Arc<tokio::sync::Notify>>,
    background: Vec<&'static str>,
    background_start_gate: Option<Arc<tokio::sync::Notify>>,
    background_end_gate: Option<Arc<tokio::sync::Notify>>,
    saved: Vec<pi_coding_agent::core::extensions::types::SessionCompactEvent>,
    saved_order: Vec<&'static str>,
    saved_started: Option<Arc<tokio::sync::Notify>>,
    saved_release: Option<Arc<tokio::sync::Notify>>,
}

impl Captured {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            before: Vec::new(),
            compaction: Vec::new(),
            compaction_started: None,
            compaction_release: None,
            background: Vec::new(),
            background_start_gate: None,
            background_end_gate: None,
            saved: Vec::new(),
            saved_order: Vec::new(),
            saved_started: None,
            saved_release: None,
        }))
    }
}

fn extension_result(
    summary: &str,
    preparation: &pi_coding_agent::core::compaction::CompactionPreparation,
) -> CompactionResult {
    CompactionResult {
        summary: JsString::from(summary.to_owned()),
        first_kept_entry_id: preparation.first_kept_entry_id.clone(),
        tokens_before: preparation.tokens_before,
        duration_ms: None,
        estimated_tokens_after: None,
        kept_from_previous_context_tokens: None,
        compacted_result_tokens: None,
        compacted_result_bytes: None,
        source: Some(CompactionSourceInfo {
            r#type: CompactionSourceType::Local,
            provider: "faux".to_owned(),
            model: "faux-1".to_owned(),
        }),
        provider_native: None,
        details: Some(JsValue::from(json!({"origin": "extension"}))),
    }
}

struct Env {
    session: AgentSession,
    faux: FauxProviderHandle,
    captured: Arc<Mutex<Captured>>,
    events: Arc<Mutex<Vec<AgentSessionEvent>>>,
    _dir: tempfile::TempDir,
}

fn seed_compactable_session(manager: &mut SessionManager) {
    manager
        .append_message(pi_agent_core::agent::types::AgentMessage::User(
            pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text(JsString::from("older message to compact")),
                input_source: None,
                provider_native: None,
                timestamp: 0.0,
            },
        ))
        .expect("older user message");
    manager
        .append_message(pi_agent_core::agent::types::AgentMessage::Assistant(Box::new(
            faux_assistant_message("assistant response to compact", FauxAssistantMessageOptions::default()),
        )))
        .expect("older assistant message");
    for index in 0..4 {
        manager
            .append_message(pi_agent_core::agent::types::AgentMessage::User(pi_ai::UserMessage {
                role: pi_ai::UserRole::Tag,
                content: pi_ai::UserContent::Text(format!("newer request {index}").into()),
                input_source: None,
                provider_native: None,
                timestamp: f64::from(index + 1),
            }))
            .expect("newer user");
    }
    manager
        .append_message(pi_agent_core::agent::types::AgentMessage::Assistant(Box::new(
            faux_assistant_message("latest answer", Default::default()),
        )))
        .expect("latest answer");
}

fn append_usage_anchor(session: &AgentSession, tokens: f64) -> pi_ai::AssistantMessage {
    let mut anchor = faux_assistant_message("anchor", Default::default());
    anchor.usage.input = tokens;
    anchor.usage.total_tokens = tokens;
    let message = pi_agent_core::agent::types::AgentMessage::Assistant(Box::new(anchor.clone()));
    let identity = session.agent().append_message(message.clone());
    let mut manager = session.session_manager();
    let id = manager.append_message(message).expect("anchor");
    manager.bind_message_identity(&id, identity).expect("anchor identity");
    anchor
}

fn background_tool_use_response() -> pi_ai::AssistantMessage {
    let mut response = faux_assistant_message(
        vec![
            faux_text("Done."),
            faux_tool_call(
                "end_turn",
                pi_js_compat::js_json!({"reason": "done"})
                    .as_object()
                    .expect("end-turn arguments")
                    .clone(),
                Some("background-compaction-trigger".to_owned()),
            ),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::ToolUse),
            ..Default::default()
        },
    );
    response.usage.input = 80_000.0;
    response.usage.total_tokens = 80_000.0;
    response
}

type BeforeHook = Arc<dyn Fn(&SessionBeforeCompactEvent) -> Option<SessionBeforeCompactResult> + Send + Sync>;
type CompactionHook = Arc<dyn Fn(&CompactionEvent) -> Option<CompactionEventResult> + Send + Sync>;

async fn env_with(
    compaction: serde_json::Value,
    before: Option<BeforeHook>,
    compaction_hook: Option<CompactionHook>,
) -> Env {
    env_with_pool(compaction, before, compaction_hook, None).await
}

async fn env_with_pool(
    compaction: serde_json::Value,
    before: Option<BeforeHook>,
    compaction_hook: Option<CompactionHook>,
    pools: Option<serde_json::Value>,
) -> Env {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").display().to_string();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let agent_dir = dir.path().join("agent").display().to_string();
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    let session_dir = dir.path().join("sessions").display().to_string();
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let runtime = create_pooled_compaction_registry(&dir, &faux, pools).await;
    let model = faux.get_model(None).expect("model");
    let mut manager = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
        .expect("session manager");
    seed_compactable_session(&mut manager);

    let captured = Captured::new();
    let before_capture = Arc::clone(&captured);
    let compaction_capture = Arc::clone(&captured);
    let background_capture = Arc::clone(&captured);
    let saved_capture = Arc::clone(&captured);
    let factory = compaction_capture_factory(
        before_capture,
        compaction_capture,
        background_capture,
        saved_capture,
        before,
        compaction_hook,
    );

    let settings_manager = SettingsManager::in_memory(settings(compaction), SettingsManagerCreateOptions::default());
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(cwd.clone())),
        agent_dir: Some(JsString::from(agent_dir)),
        model_registry: Some(runtime),
        model: Some(model),
        thinking_level: Some(ThinkingLevel::Off),
        no_tools: Some(NoTools::All),
        session_manager: Some(manager),
        settings_manager: Some(Arc::new(Mutex::new(settings_manager))),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: Some(JsString::from("<inline:compaction-test>")),
            factory,
        }],
        ..Default::default()
    })
    .await
    .expect("session");
    assert!(
        result.extensions_result.errors.is_empty(),
        "{:?}",
        result.extensions_result.errors
    );

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let saved_capture = Arc::clone(&captured);
    result.session.subscribe(Arc::new(move |event: &AgentSessionEvent| {
        sink.lock().expect("events").push(event.clone());
        if matches!(event, AgentSessionEvent::CompactionEnd(_)) {
            saved_capture.lock().unwrap().saved_order.push("compaction_end");
        }
    }));
    Env {
        session: result.session,
        faux,
        captured,
        events,
        _dir: dir,
    }
}

async fn create_pooled_compaction_registry(
    dir: &tempfile::TempDir,
    faux: &FauxProviderHandle,
    pools: Option<serde_json::Value>,
) -> ModelRegistry {
    match pools {
        Some(pools) => {
            let models_path = dir.path().join("models.json");
            std::fs::write(
                &models_path,
                serde_json::to_vec(&json!({"providers": {}, "pools": pools})).unwrap(),
            )
            .unwrap();
            let mut data = serde_json::Map::new();
            data.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
            let runtime = ModelRegistry::create(
                AuthStorage::in_memory(data),
                Some(models_path.display().to_string().into()),
            )
            .unwrap();
            scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
            runtime
        }
        None => model_registry(faux).await,
    }
}

fn compaction_capture_factory(
    before_capture: Arc<Mutex<Captured>>,
    compaction_capture: Arc<Mutex<Captured>>,
    background_capture: Arc<Mutex<Captured>>,
    saved_capture: Arc<Mutex<Captured>>,
    before: Option<BeforeHook>,
    compaction_hook: Option<CompactionHook>,
) -> pi_coding_agent::core::extensions::ExtensionFactory {
    Arc::new(move |api: &pi_coding_agent::core::extensions::ExtensionApi| {
        let before_capture = Arc::clone(&before_capture);
        let compaction_capture = Arc::clone(&compaction_capture);
        let background_start_capture = Arc::clone(&background_capture);
        let background_end_capture = Arc::clone(&background_capture);
        let saved_capture = Arc::clone(&saved_capture);
        let before = before.clone();
        let compaction_hook = compaction_hook.clone();
        let registered = (|| -> Result<(), String> {
            api.on_session_before_compact(move |event: SessionBeforeCompactEvent, _ctx| {
                let before_capture = Arc::clone(&before_capture);
                let before = before.clone();
                Box::pin(async move {
                    before_capture.lock().expect("captured").before.push(event.clone());
                    Ok(before.as_ref().and_then(|before| before(&event)))
                })
                    as pi_coding_agent::core::extensions::BoxFuture<
                        'static,
                        Result<Option<SessionBeforeCompactResult>, HandlerError>,
                    >
            })?;
            api.on_compaction(move |event: CompactionEvent, _ctx| {
                let compaction_capture = Arc::clone(&compaction_capture);
                let compaction_hook = compaction_hook.clone();
                Box::pin(async move {
                    let (started, release) = {
                        let mut captured = compaction_capture.lock().expect("captured");
                        captured.compaction.push(event.clone());
                        (captured.compaction_started.clone(), captured.compaction_release.clone())
                    };
                    if let Some(started) = started {
                        started.notify_one();
                    }
                    if let Some(release) = release {
                        release.notified().await;
                    }
                    Ok(compaction_hook.as_ref().and_then(|hook| hook(&event)))
                })
                    as pi_coding_agent::core::extensions::BoxFuture<
                        'static,
                        Result<Option<CompactionEventResult>, HandlerError>,
                    >
            })?;
            api.on_session_compact(move |event, _ctx| {
                let captured = Arc::clone(&saved_capture);
                Box::pin(async move {
                    let (started, release) = {
                        let mut saved = captured.lock().unwrap();
                        saved.saved.push(event);
                        saved.saved_order.push("session_compact:start");
                        (saved.saved_started.clone(), saved.saved_release.clone())
                    };
                    if let Some(started) = started {
                        started.notify_one();
                    }
                    if let Some(release) = release {
                        release.notified().await;
                    }
                    captured.lock().unwrap().saved_order.push("session_compact:end");
                    Ok(None)
                }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
            })?;
            register_background_compaction_captures(api, background_start_capture, background_end_capture)?;
            Ok(())
        })();
        Box::pin(async move { registered.map_err(HandlerError::new) })
            as pi_coding_agent::core::extensions::BoxFuture<'static, Result<(), HandlerError>>
    })
}

fn register_background_compaction_captures(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    background_start_capture: Arc<Mutex<Captured>>,
    background_end_capture: Arc<Mutex<Captured>>,
) -> Result<(), String> {
    api.on_background_compaction_start(move |_event, _ctx| {
        let captured = Arc::clone(&background_start_capture);
        Box::pin(async move {
            let gate = {
                let mut captured = captured.lock().unwrap();
                captured.background.push("background_compaction_start");
                captured.background_start_gate.clone()
            };
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok(None)
        }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    api.on_background_compaction_end(move |_event, _ctx| {
        let captured = Arc::clone(&background_end_capture);
        Box::pin(async move {
            let gate = {
                let mut captured = captured.lock().unwrap();
                captured.background.push("background_compaction_end");
                captured.background_end_gate.clone()
            };
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok(None)
        }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    Ok(())
}

fn compaction_entry(session: &AgentSession) -> SessionEntry {
    lock_session_manager(&session.session_manager_handle())
        .get_entries()
        .into_iter()
        .find(|entry| entry.entry_type() == "compaction")
        .expect("compaction entry")
}

mod compact_callback_tests {
    use super::*;
    use pi_coding_agent::core::extensions::types::CompactOptions;
    use pi_js_compat::{
        abort::AbortReason,
        callback_error::CallbackError,
        js_json as lossless_json,
        node_error::{NativeErrorClass, NativeNodeError},
    };

    type History = Arc<Mutex<Vec<JsValue>>>;
    const SUMMARY: &str = "callback summary";
    const INSTRUCTIONS: &str = "callback instructions";

    fn completion_error() -> CallbackError {
        NativeNodeError::from_constructor(NativeErrorClass::TypeError, JsString::from_utf16(vec![0xd800]))
            .with_property("code", lossless_json!("E_COMPLETE"))
            .into()
    }

    fn handler_error() -> CallbackError {
        NativeNodeError::from_constructor(NativeErrorClass::RangeError, JsString::from_utf16(vec![0xdfff]))
            .with_property("code", lossless_json!("E_HANDLER"))
            .into()
    }

    fn snapshot(error: &CallbackError) -> JsValue {
        let reason = error.thrown_value();
        let kind = match &reason {
            AbortReason::Error(error) => error.constructor_class().name(),
            AbortReason::DomException(_) => "DOMException",
            AbortReason::Value(_) => "value",
        };
        lossless_json!({"kind":kind,"value":reason.value()})
    }

    async fn callback_env(history: &History) -> Env {
        let producer = Arc::clone(history);
        env_with(
            json!({"keepRecentMessages":1}),
            None,
            Some(Arc::new(move |event| {
                producer
                    .lock()
                    .unwrap()
                    .push(lossless_json!(["produce", event.custom_instructions]));
                Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(extension_result(SUMMARY, &event.preparation)),
                })
            })),
        )
        .await
    }

    async fn run_callbacks(
        env: &Env,
        history: &History,
        completion: Result<(), CallbackError>,
        rejection: Result<(), CallbackError>,
    ) -> Vec<JsValue> {
        let completed = Arc::clone(history);
        let failed = Arc::clone(history);
        let done = Arc::new(tokio::sync::Notify::new());
        let complete_done = Arc::clone(&done);
        let error_done = Arc::clone(&done);
        env.session
            .extension_runner()
            .create_context()
            .compact(Some(CompactOptions {
                custom_instructions: Some(INSTRUCTIONS.into()),
                on_complete: Some(Arc::new(move |result| {
                    completed
                        .lock()
                        .unwrap()
                        .push(lossless_json!(["complete", result.summary, result.details]));
                    if completion.is_ok() {
                        complete_done.notify_one();
                    }
                    completion.clone()
                })),
                on_error: Some(Arc::new(move |error| {
                    failed.lock().unwrap().push(lossless_json!(["error", snapshot(error)]));
                    if rejection.is_ok() {
                        error_done.notify_one();
                    }
                    rejection.clone()
                })),
            }))
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), done.notified())
            .await
            .expect("callback boundary did not finish");
        history.lock().unwrap().clone()
    }

    fn expected_success() -> Vec<JsValue> {
        vec![
            lossless_json!(["produce", INSTRUCTIONS]),
            lossless_json!(["complete",SUMMARY,{"origin":"extension"}]),
        ]
    }

    #[tokio::test]
    async fn extension_compact_forwards_instructions_and_result() {
        let history = History::default();
        let env = callback_env(&history).await;
        assert_eq!(run_callbacks(&env, &history, Ok(()), Ok(())).await, expected_success());
    }

    #[tokio::test]
    async fn extension_compact_routes_completion_rejections_to_on_error() {
        let raw = CallbackError::from_rejection(AbortReason::Value(lossless_json!({"reason":"raw rejection"})));
        let cases = [
            (
                completion_error(),
                lossless_json!({"kind":"TypeError","value":{"name":"TypeError","message":JsString::from_utf16(vec![0xd800]),"code":"E_COMPLETE"}}),
            ),
            (
                raw,
                lossless_json!({"kind":"Error","value":{"name":"Error","message":"[object Object]"}}),
            ),
        ];
        for (rejection, expected_error) in cases {
            let history = History::default();
            let env = callback_env(&history).await;
            let mut expected = expected_success();
            expected.push(lossless_json!(["error", expected_error]));
            assert_eq!(run_callbacks(&env, &history, Err(rejection), Ok(())).await, expected);
        }
    }

    #[tokio::test]
    async fn extension_compact_routes_compaction_rejection_to_on_error() {
        let history = History::default();
        let env = env_with(json!({"enabled":false,"keepRecentMessages":1}), None, None).await;
        let expected =
            vec![lossless_json!(["error",{"kind":"Error","value":{"name":"Error","message":DISABLED_MESSAGE}}])];
        assert_eq!(run_callbacks(&env, &history, Ok(()), Ok(())).await, expected);
    }

    #[test]
    fn extension_compact_on_error_throw_escapes_to_uncaught_boundary() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "compact_callback_tests::compact_callback_escape_probe",
                "--ignored",
                "--nocapture",
            ])
            .env("PI_COMPACT_CALLBACK_ESCAPE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let text = String::from_utf8(output.stdout).unwrap();
        let record = text
            .lines()
            .find_map(|line| line.strip_prefix("COMPACT_EVENTS="))
            .expect("uncaught callback record");
        let actual = lossless_json::parse_lossless(record).unwrap();
        let mut expected = expected_success();
        expected.extend([
            lossless_json!(["error",{"kind":"TypeError","value":{"name":"TypeError","message":JsString::from_utf16(vec![0xd800]),"code":"E_COMPLETE"}}]),
            lossless_json!(["unhandled",{"kind":"RangeError","value":{"name":"RangeError","message":JsString::from_utf16(vec![0xdfff]),"code":"E_HANDLER"}}]),
        ]);
        assert_eq!(actual, lossless_json!(expected));
    }

    #[tokio::test]
    #[ignore = "private child probe for process-global uncaught callback observer"]
    async fn compact_callback_escape_probe() {
        assert!(std::env::var_os("PI_COMPACT_CALLBACK_ESCAPE").is_some());
        let history = History::default();
        let captured = Arc::clone(&history);
        pi_coding_agent::utils::uncaught::install_uncaught_handler();
        pi_coding_agent::utils::uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
            if let Some(error) = payload.downcast_ref::<CallbackError>() {
                captured
                    .lock()
                    .unwrap()
                    .push(lossless_json!(["unhandled", snapshot(error)]));
                println!(
                    "COMPACT_EVENTS={}",
                    lossless_json::stringify_lossless(&lossless_json!(captured.lock().unwrap().clone()))
                );
                std::process::exit(0);
            }
        })));
        let env = callback_env(&history).await;
        run_callbacks(&env, &history, Err(completion_error()), Err(handler_error())).await;
        panic!("error callback did not escape");
    }
}

#[tokio::test]
async fn manual_compaction_uses_the_compaction_hook_and_marks_from_hook() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("summary from extension", &event.preparation)),
            })
        })),
    )
    .await;

    let result = env.session.compact(None).await.expect("compact");
    assert_eq!(result.summary, "summary from extension");
    assert_eq!(
        result.source,
        Some(CompactionSourceInfo {
            r#type: CompactionSourceType::Local,
            provider: "faux".to_owned(),
            model: "faux-1".to_owned(),
        })
    );
    assert_eq!(
        result.details,
        (Some(json!({"origin": "extension"}))).map(JsValue::from)
    );

    let entry = compaction_entry(&env.session);
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) = entry
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "summary from extension");
    assert_eq!(entry.from_hook, Some(true));
    assert_eq!(
        entry.details.as_deref(),
        Some(&JsValue::from(json!({"origin": "extension"})))
    );

    let captured = env.captured.lock().expect("captured");
    assert_eq!(captured.before.len(), 1);
    assert_eq!(captured.before[0].reason, CompactionReason::Manual);
    assert!(!captured.before[0].will_retry);
    assert_eq!(captured.compaction.len(), 1);
    assert_eq!(captured.compaction[0].reason, CompactionReason::Manual);
    assert!(!captured.compaction[0].branch_entries.is_empty());
}

#[tokio::test]
async fn reopened_history_supplies_the_first_matching_compaction_to_extensions() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("Repeated summary", &event.preparation)),
            })
        })),
    )
    .await;
    env.session.compact(None).await.expect("first compaction");
    let first_id = {
        let mut manager = env.session.session_manager();
        let id = manager.get_leaf_id().expect("first compaction ID").clone();
        seed_compactable_session(&mut manager);
        let path = manager.get_session_file().expect("saved session").clone();
        manager.set_session_file(&path).expect("reopen session");
        id
    };

    env.session.compact(None).await.expect("second compaction");
    let saved = &env.captured.lock().unwrap().saved;
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1].compaction_entry.id, first_id);
}

#[tokio::test]
async fn pool_member_context_overflow_compacts_and_retries_once() {
    let env = env_with_pool(
        json!({"enabled": true, "keepRecentMessages": 1, "reserveTokens": 5_000}),
        None,
        Some(Arc::new(|event| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("pool overflow summary", &event.preparation)),
            })
        })),
        Some(json!({"overflow": ["faux/faux-1"]})),
    )
    .await;
    let pool = env
        .session
        .model_registry()
        .find("pool", "overflow")
        .expect("configured pool");
    env.session.set_model(pool).await.expect("set pool model");
    env.session.set_auto_retry_enabled(false);
    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("Error: exceeded request buffer limit while retrying upstream".into()),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("recovered after pool overflow"),
                faux_tool_call(
                    "end_turn",
                    pi_js_compat::js_json!({"reason": "recovered after pool overflow"})
                        .as_object()
                        .expect("end-turn arguments")
                        .clone(),
                    Some("pool-overflow-end-turn".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
    ]);

    env.session
        .prompt("trigger pool overflow recovery", Default::default())
        .await
        .expect("pool overflow recovery");

    assert_eq!(env.captured.lock().unwrap().compaction.len(), 1);
    let events = env.events.lock().unwrap();
    let last_compaction = events
        .iter()
        .filter_map(|event| match event {
            AgentSessionEvent::CompactionEnd(event) => Some(event),
            _ => None,
        })
        .next_back()
        .expect("compaction end");
    assert_eq!(last_compaction.reason, "overflow");
    assert!(!last_compaction.aborted);
    assert!(last_compaction.will_retry);
    assert_eq!(
        env.faux.state().lock().unwrap().call_count,
        2,
        "compactions={} events={:?}",
        env.captured.lock().unwrap().compaction.len(),
        events
    );
    let messages = env.session.messages();
    let last_assistant = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            pi_agent_core::agent::types::AgentMessage::Assistant(message) => Some(message.as_ref()),
            _ => None,
        })
        .expect("recovered assistant");
    assert_eq!(last_assistant.provider, "faux");
    assert_eq!(last_assistant.model, "faux-1");
    assert!(last_assistant.content.iter().any(|content| matches!(
        content,
        pi_ai::types::AssistantContent::Text(text) if text.text == "recovered after pool overflow"
    )));
}

#[tokio::test]
async fn zero_output_length_response_does_not_repeat_overflow_compaction() {
    let env = env_with(
        json!({"enabled":true,"keepRecentMessages":1,"reserveTokens":5000}),
        None,
        Some(Arc::new(|event| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("overflow summary", &event.preparation)),
            })
        })),
    )
    .await;
    use pi_ai::types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason, TextContent,
    };

    env.session.set_auto_retry_enabled(false);
    let model = env.session.model();
    let mut overflow_response =
        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    overflow_response.stop_reason = StopReason::Error;
    overflow_response.error_message = Some("Your input exceeds the context window of this model".into());
    let mut length_response = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    length_response.stop_reason = StopReason::Length;
    length_response.usage.input = 200_000.0;
    length_response.usage.total_tokens = 200_000.0;
    let mut unexpected_response =
        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    unexpected_response.content = vec![AssistantContent::Text(TextContent::new("unexpected completion"))];
    let responses = Arc::new(vec![overflow_response, length_response, unexpected_response]);
    let provider_calls = Arc::new(Mutex::new(0_usize));
    let observed_calls = Arc::clone(&provider_calls);
    let observed_responses = Arc::clone(&responses);
    env.session
        .agent()
        .set_stream_fn(Arc::new(move |_model, _context, _options| {
            let index = {
                let mut calls = observed_calls.lock().expect("provider call count");
                let index = *calls;
                *calls += 1;
                index
            };
            let message = observed_responses
                .get(index)
                .or_else(|| observed_responses.last())
                .expect("scripted provider response")
                .clone();
            let reason = match message.stop_reason {
                StopReason::Length => DoneReason::Length,
                StopReason::ToolUse => DoneReason::ToolUse,
                StopReason::Error => DoneReason::Error,
                StopReason::Stop | StopReason::Aborted => DoneReason::Stop,
            };
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: message.clone(),
            });
            sender.push(AssistantMessageEvent::Done { reason, message });
            Box::pin(async move { Ok(stream) })
        }));

    env.session
        .prompt("continue the work", Default::default())
        .await
        .expect("bounded overflow recovery completes");

    let provider_calls = *provider_calls.lock().unwrap();
    let compaction_calls = env.captured.lock().unwrap().compaction.len();
    assert_eq!(provider_calls, 2);
    assert_eq!(compaction_calls, 1);
    let events = env.events.lock().unwrap();
    let compaction_ends = events
        .iter()
        .filter(|event| matches!(event, AgentSessionEvent::CompactionEnd(_)))
        .collect::<Vec<_>>();
    assert_eq!(compaction_ends.len(), 2);
    assert!(matches!(
        compaction_ends[0],
        AgentSessionEvent::CompactionEnd(event)
            if event.reason == "overflow" && event.will_retry && !event.aborted
    ));
    assert!(matches!(
        compaction_ends[1],
        AgentSessionEvent::CompactionEnd(event)
            if event.reason == "overflow" && !event.will_retry && !event.aborted && event.error_message.is_some()
    ));
    env.session.dispose();
}

#[test]
fn agent_settled_extension_event_matches_frozen_wire_shape() {
    use pi_coding_agent::core::extensions::types::ExtensionEvent;
    let wire = json!({"type": "agent_settled"});
    let event: ExtensionEvent = serde_json::from_value(wire.clone()).expect("frozen event must be representable");
    assert_eq!(event.event_type(), "agent_settled");
    assert_eq!(serde_json::to_value(event).expect("event serialization"), wire);
}

#[tokio::test]
async fn background_compaction_handler_registration_and_dispatch_preserve_order() {
    let env = env_with(json!({"enabled": false}), None, None).await;
    let runner = env.session.extension_runner();
    for name in ["background_compaction_start", "background_compaction_end"] {
        assert!(runner.has_handlers(name));
        let mut event = serde_json::from_value(json!({"type": name})).expect("background event");
        runner.emit(&mut event).await;
    }
    assert_eq!(
        env.captured.lock().unwrap().background,
        ["background_compaction_start", "background_compaction_end"]
    );
}

#[tokio::test]
async fn manual_compaction_preflight_cancel_reports_cancelled() {
    let env = env_with(
        json!({"keepRecentMessages": 1}),
        Some(Arc::new(|_: &SessionBeforeCompactEvent| {
            Some(SessionBeforeCompactResult { cancel: Some(true) })
        })),
        None,
    )
    .await;

    let error = env.session.compact(None).await.expect_err("cancelled");
    assert_eq!(error.message(), "Compaction cancelled");
    let events = env.events.lock().expect("events");
    assert!(events.iter().any(|event| matches!(
        event,
        AgentSessionEvent::CompactionEnd(end) if end.aborted && end.result.is_none() && end.error_message.is_none()
    )));
    assert!(
        !lock_session_manager(&env.session.session_manager_handle())
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
}

#[tokio::test]
async fn disabled_builtin_compaction_uses_an_extension_result() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result(
                    "disabled local compaction summary",
                    &event.preparation,
                )),
            })
        })),
    )
    .await;

    let result = env.session.compact(None).await.expect("compact");
    assert_eq!(result.summary, "disabled local compaction summary");
}

#[tokio::test]
async fn disabled_builtin_compaction_without_extension_result_fails_explicitly() {
    let env = env_with(json!({"enabled": false, "keepRecentMessages": 1}), None, None).await;

    let error = env.session.compact(None).await.expect_err("disabled");
    assert_eq!(error.message(), DISABLED_MESSAGE);
}

#[tokio::test]
async fn local_compaction_marks_the_entry_as_not_from_a_hook() {
    let env = env_with(json!({"keepRecentMessages": 1}), None, None).await;
    env.faux.set_responses(vec![
        faux_assistant_message("local summary", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("local summary", FauxAssistantMessageOptions::default()).into(),
    ]);

    let result = env.session.compact(None).await.expect("compact");
    assert!(
        result.summary.ends_with("local summary"),
        "unexpected summary: {:?}",
        result.summary
    );
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) =
        compaction_entry(&env.session)
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.from_hook, Some(false));
}

#[tokio::test]
async fn auto_compaction_runs_extension_handlers_when_builtin_is_disabled() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 99_000}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("auto extension summary", &event.preparation)),
            })
        })),
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("go", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(env.captured.lock().expect("captured").compaction.len(), 1);
    let entry = compaction_entry(&env.session);
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) = entry
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "auto extension summary");
    assert_eq!(entry.from_hook, Some(true));
}

#[tokio::test]
async fn auto_compaction_reports_the_disabled_message_when_no_extension_result_exists() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 99_000}),
        None,
        None,
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("go", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("prompt");

    let events = env.events.lock().expect("events");
    let end = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AgentSessionEvent::CompactionEnd(end) if end.reason == "threshold" => Some(end),
            _ => None,
        })
        .expect("compaction_end");
    let expected = format!("Auto-compaction failed: {DISABLED_MESSAGE}");
    assert_eq!(
        end.error_message.as_ref(),
        Some(JsString::from(expected.as_str())).as_ref()
    );
}

#[tokio::test]
async fn background_compaction_cache_uses_the_compaction_hook() {
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            assert_eq!(event.reason, CompactionReason::Threshold);
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("background extension summary", &event.preparation)),
            })
        })),
    )
    .await;

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 80000.0);
    env.session
        .prompt("first", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("first prompt");

    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(env.captured.lock().expect("captured").compaction.len(), 1);

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    env.session
        .prompt("second", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("second prompt");

    let captured = env.captured.lock().expect("captured");
    assert_eq!(captured.compaction.len(), 1, "the cache must not regenerate");
    assert_eq!(
        captured.before.len(),
        1,
        "ready-cache installation runs foreground preflight once"
    );
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    let SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Compaction(entry)) =
        compaction_entry(&env.session)
    else {
        panic!("expected a compaction entry");
    };
    assert_eq!(entry.summary, "background extension summary");
    assert_eq!(entry.from_hook, Some(true));
}

#[tokio::test]
async fn editing_summary_during_background_generation_prevents_stale_installation() {
    let signal_aborted = Arc::new(Mutex::new(Vec::new()));
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some({
            let signal_aborted = Arc::clone(&signal_aborted);
            Arc::new(move |event: &CompactionEvent| {
                signal_aborted.lock().expect("signals").push(
                    event
                        .signal
                        .as_ref()
                        .is_some_and(pi_js_compat::abort::AbortSignal::aborted),
                );
                Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(extension_result("Merged: Destination is Paris.", &event.preparation)),
                })
            })
        }),
    )
    .await;
    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_release = Arc::new(tokio::sync::Notify::new());
    {
        let mut captured = env.captured.lock().expect("captured");
        captured.compaction_started = Some(Arc::clone(&compaction_started));
        captured.compaction_release = Some(Arc::clone(&compaction_release));
    }
    let compaction_id = {
        let mut manager = env.session.session_manager();
        let first_kept_entry_id = manager.get_leaf_id().cloned().expect("session leaf");
        manager
            .append_compaction(
                &JsString::from("Destination is Paris."),
                &first_kept_entry_id,
                12_345.0,
                Default::default(),
            )
            .expect("original compaction")
    };

    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 80_000.0);
    env.session
        .prompt("first", pi_coding_agent::core::agent_session::PromptOptions::default())
        .await
        .expect("first prompt");
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("background summary generation started");

    env.session
        .update_compaction_summary(&compaction_id, &JsString::from("Destination is Oslo."))
        .expect("edit compaction summary");
    let expected_messages = lock_session_manager(&env.session.session_manager_handle())
        .build_session_context()
        .messages;
    assert_eq!(env.session.messages(), expected_messages);
    compaction_release.notify_one();
    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    assert_eq!(*signal_aborted.lock().expect("signals"), vec![true]);
    let compaction = compaction_entry(&env.session)
        .as_compaction()
        .map(std::borrow::Cow::into_owned)
        .expect("edited compaction");
    assert_eq!(compaction.summary, "Destination is Oslo.");
    let branch = env.session.session_manager().get_branch(None);
    let summaries = branch
        .iter()
        .filter_map(|entry| entry.as_compaction().map(|entry| entry.summary.clone()))
        .collect::<Vec<_>>();
    assert_eq!(summaries, ["Destination is Oslo."]);
    let active_messages = serde_json::to_value(env.session.messages()).expect("active session messages");
    assert!(active_messages.to_string().contains("Destination is Oslo."));
    assert!(!active_messages.to_string().contains("Paris"));
    env.session.dispose();
}

#[tokio::test]
async fn background_compaction_uses_configured_start_tokens() {
    let env = env_with(
        json!({"keepRecentMessages": 1, "reserveTokens": 0, "backgroundStartTokens": 50_000}),
        None,
        Some(Arc::new(|event: &CompactionEvent| {
            assert_eq!(event.reason, CompactionReason::Threshold);
            Some(CompactionEventResult {
                cancel: None,
                compaction: Some(extension_result("configured threshold summary", &event.preparation)),
            })
        })),
    )
    .await;
    env.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("fatal".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    append_usage_anchor(&env.session, 60_000.0);

    env.session
        .prompt(
            "configured threshold",
            pi_coding_agent::core::agent_session::PromptOptions::default(),
        )
        .await
        .expect("prompt");
    for _ in 0..100 {
        if env.captured.lock().expect("captured").background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let captured = env.captured.lock().expect("captured");
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    assert_eq!(captured.compaction.len(), 1);
}

async fn wait_for_background_compaction_end(captured: &Arc<Mutex<Captured>>) {
    for _ in 0..BACKGROUND_END_POLL_ATTEMPTS {
        if captured.lock().unwrap().background.last() == Some(&"background_compaction_end") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(BACKGROUND_END_POLL_INTERVAL_MS)).await;
    }
}

#[tokio::test]
async fn background_start_abort_skips_compaction_hook_and_still_emits_end() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_| {
            Some(CompactionEventResult {
                cancel: Some(true),
                compaction: None,
            })
        })),
    )
    .await;
    let gate = Arc::new(tokio::sync::Notify::new());
    env.captured.lock().unwrap().background_start_gate = Some(Arc::clone(&gate));
    append_usage_anchor(&env.session, HIGH_CONTEXT_USAGE_TOKENS);
    env.faux.set_responses(vec![background_tool_use_response().into()]);

    env.session.prompt("first", Default::default()).await.expect("prompt");
    assert_eq!(env.captured.lock().unwrap().background, ["background_compaction_start"]);
    env.session.abort_compaction();
    gate.notify_one();
    wait_for_background_compaction_end(&env.captured).await;

    let captured = env.captured.lock().unwrap();
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"]
    );
    assert!(
        captured.compaction.is_empty(),
        "aborted start must skip the compaction hook"
    );
}

#[tokio::test]
async fn cancelled_background_compaction_still_emits_the_final_end_event() {
    let env = env_with(
        json!({"enabled": false, "keepRecentMessages": 1, "reserveTokens": 0}),
        None,
        Some(Arc::new(|_| {
            Some(CompactionEventResult {
                cancel: Some(true),
                compaction: None,
            })
        })),
    )
    .await;
    append_usage_anchor(&env.session, 80000.0);
    env.faux.set_responses(vec![background_tool_use_response().into()]);
    env.session.prompt("first", Default::default()).await.expect("prompt");
    for _ in 0..100 {
        if env.captured.lock().unwrap().background.last() == Some(&"background_compaction_end") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let captured = env.captured.lock().unwrap();
    assert_eq!(captured.compaction.len(), 1, "one background compaction handler");
    assert!(
        captured.before.is_empty(),
        "background generation must skip foreground preflight"
    );
    assert_eq!(
        captured.background,
        ["background_compaction_start", "background_compaction_end"],
        "preflight count={}, reasons={:?}",
        captured.before.len(),
        captured.compaction.iter().map(|event| event.reason).collect::<Vec<_>>()
    );
    assert!(
        !env.session
            .session_manager()
            .get_entries()
            .iter()
            .any(|entry| entry.entry_type() == "compaction")
    );
}

use crate::shared_scripted_registry as scripted_registry;

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
