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
        let registered = (|| -> Result<(), String> {
            register_before_compact_capture(api, Arc::clone(&before_capture), before.clone())?;
            register_compaction_capture(api, Arc::clone(&compaction_capture), compaction_hook.clone())?;
            register_session_compact_capture(api, Arc::clone(&saved_capture))?;
            register_background_compaction_captures(
                api,
                Arc::clone(&background_capture),
                Arc::clone(&background_capture),
            )?;
            Ok(())
        })();
        Box::pin(async move { registered.map_err(HandlerError::new) })
            as pi_coding_agent::core::extensions::BoxFuture<'static, Result<(), HandlerError>>
    })
}

async fn signal_started_then_wait(
    started: Option<Arc<tokio::sync::Notify>>,
    release: Option<Arc<tokio::sync::Notify>>,
) {
    if let Some(started) = started {
        started.notify_one();
    }
    if let Some(release) = release {
        release.notified().await;
    }
}

fn register_before_compact_capture(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    before_capture: Arc<Mutex<Captured>>,
    before: Option<BeforeHook>,
) -> Result<(), String> {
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
    })
}

fn register_compaction_capture(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    compaction_capture: Arc<Mutex<Captured>>,
    compaction_hook: Option<CompactionHook>,
) -> Result<(), String> {
    api.on_compaction(move |event: CompactionEvent, _ctx| {
        let compaction_capture = Arc::clone(&compaction_capture);
        let compaction_hook = compaction_hook.clone();
        Box::pin(async move {
            let (started, release) = {
                let mut captured = compaction_capture.lock().expect("captured");
                captured.compaction.push(event.clone());
                (captured.compaction_started.clone(), captured.compaction_release.clone())
            };
            signal_started_then_wait(started, release).await;
            Ok(compaction_hook.as_ref().and_then(|hook| hook(&event)))
        })
            as pi_coding_agent::core::extensions::BoxFuture<
                'static,
                Result<Option<CompactionEventResult>, HandlerError>,
            >
    })
}

fn register_session_compact_capture(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    saved_capture: Arc<Mutex<Captured>>,
) -> Result<(), String> {
    api.on_session_compact(move |event, _ctx| {
        let captured = Arc::clone(&saved_capture);
        Box::pin(async move {
            let (started, release) = {
                let mut saved = captured.lock().unwrap();
                saved.saved.push(event);
                saved.saved_order.push("session_compact:start");
                (saved.saved_started.clone(), saved.saved_release.clone())
            };
            signal_started_then_wait(started, release).await;
            captured.lock().unwrap().saved_order.push("session_compact:end");
            Ok(None)
        }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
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

async fn wait_for_background_compaction_end(captured: &Arc<Mutex<Captured>>) {
    for _ in 0..BACKGROUND_END_POLL_ATTEMPTS {
        if captured.lock().unwrap().background.last() == Some(&"background_compaction_end") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(BACKGROUND_END_POLL_INTERVAL_MS)).await;
    }
}

use crate::shared_scripted_registry as scripted_registry;

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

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

#[path = "agent_session_compaction_extensions/part_1.rs"]
mod part_1;

#[path = "agent_session_compaction_extensions/part_2.rs"]
mod part_2;
