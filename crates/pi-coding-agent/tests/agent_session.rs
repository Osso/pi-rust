//! Behavioral tests for `core/agent-session.ts`.

#[path = "agent_session_bash_parity.rs"]
mod bash_parity;
#[path = "agent_session_before_agent_start.rs"]
mod before_agent_start;
#[path = "agent_session_effort_prefix.rs"]
mod effort_prefix;
#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "agent_session_extension_events.rs"]
mod extension_events;
#[path = "agent_session_extension_sends.rs"]
mod extension_sends;
#[path = "agent_session_headless_lifecycle.rs"]
mod headless_lifecycle;
#[path = "agent_session_html_renderers.rs"]
mod html_renderers;
#[path = "agent_session_interrupt.rs"]
mod interrupt;
use crate::shared_image_fixtures as image_fixtures;
#[path = "support/extensions.rs"]
mod extension_support;
#[path = "support/idle_compaction_restart.rs"]
mod idle_compaction_restart;
#[path = "agent_session_management_lifecycle.rs"]
mod management_lifecycle;
#[path = "agent_session_manual_compaction_queue.rs"]
mod manual_compaction_queue;
#[path = "agent_session_manual_tool_compaction.rs"]
mod manual_tool_compaction;
#[path = "agent_session_prompt_images.rs"]
mod prompt_images;
#[path = "agent_session_reload_models_json.rs"]
mod reload_models_json;
#[path = "agent_session_thinking_cycle.rs"]
mod thinking_cycle;
#[path = "agent_session_tool_call.rs"]
mod tool_call;
#[path = "agent_session_tool_relocation.rs"]
mod tool_relocation;
use crate::shared_oracle as tools_oracle;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use pi_js_compat::node_fs::exists_sync;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pi_agent_core::agent::AgentOptions;
use pi_agent_core::agent::types::AgentMessage;
use pi_agent_core::agent::{Agent, AgentInitialState};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Model};
use pi_coding_agent::core::agent_session::{
    AgentSession, AgentSessionConfig, AgentSessionEvent, CycleDirection, ExtensionBindings, MultiAgentRuntimeRole,
    NavigateTreeOptions, PromptOptions, StreamingBehavior, SupervisorDecisionRequester, ToolDefinition,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::types::{ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::session_control_db::write_session_name;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tool_detach_registry::ToolDetachHandle;
use serde_json::json;

// SIGUSR2 is process-wide; mailbox delivery can wake unrelated sessions in this parallel test binary.
static RUNTIME_MAILBOX_SIGNAL_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const WAIT_FOR_IDLE_RETRY_DELAY_MS: u64 = 1_000;
const WAIT_FOR_IDLE_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

async fn wait_for_idle_test_event(event: &tokio::sync::Notify) {
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, event.notified())
        .await
        .expect("timed out waiting for session test event");
}

struct Fixture {
    session: AgentSession,
    faux: FauxProviderHandle,
    _temp_dir: tempfile::TempDir,
}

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

fn auth_data() -> serde_json::Map<String, serde_json::Value> {
    let mut data = serde_json::Map::new();
    data.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    data
}

async fn model_registry(faux: &FauxProviderHandle) -> ModelRegistry {
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(auth_data())).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

fn model_registry_with_pool_config(faux: &FauxProviderHandle, models_path: JsString) -> ModelRegistry {
    let runtime = ModelRegistry::create(AuthStorage::in_memory(auth_data()), Some(models_path)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

fn stream_fn(faux: &FauxProviderHandle) -> pi_agent_core::agent::types::StreamFn {
    let provider = Arc::clone(&faux.provider);
    Arc::new(move |model: Model, context: Context, options: SimpleStreamOptions| {
        let stream = provider.stream_simple(model, context, options);
        Box::pin(async move { stream.map_err(pi_agent_core::agent::AgentError::from) })
    })
}

fn assert_restriction_context(entry: &pi_coding_agent::core::session_manager::SessionEntry, request: &str) {
    let known = entry.known().expect("known restriction entry");
    let pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(context) = known.as_ref() else {
        panic!("expected restriction-context entry");
    };
    assert_eq!(context.custom_type, "codex_restriction_context");
    let data = context.data.as_ref().expect("restriction context data");
    let request_id = data.get("requestId").and_then(JsValue::as_string).expect("request ID");
    assert!(!request_id.is_empty());
    assert_eq!(
        data,
        &pi_js_compat::js_json!({"requestId": request_id, "userRequest": request})
    );
}

#[tokio::test]
async fn jsonl_export_preserves_javascript_value_bytes() {
    let fixture = fixture().await;
    let value = serde_json::from_str(r#"{"2":2.0,"1":1.0,"x":9007199254740993}"#).unwrap();
    fixture
        .session
        .session_manager()
        .append_custom_entry(&JsString::from("numeric"), Some(value))
        .unwrap();
    let path = fixture._temp_dir.path().join("export.jsonl");
    fixture
        .session
        .export_to_jsonl(Some(&JsString::from(path.to_str().expect("utf-8 test path"))))
        .unwrap();
    let bytes = std::fs::read_to_string(path).unwrap();
    assert!(
        bytes.contains(r#""data":{"1":1,"2":2,"x":9007199254740992}"#),
        "{bytes}"
    );
}

#[tokio::test]
async fn jsonl_export_directory_target_preserves_frozen_native_error() {
    use std::error::Error;
    let fixture = fixture().await;
    let directory = fixture._temp_dir.path().join("directory-target");
    std::fs::create_dir(&directory).expect("target directory");
    let file = fixture._temp_dir.path().join("file-parent");
    std::fs::write(&file, "existing file").expect("file parent");
    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    for path in [directory, file.join("export.jsonl"), file.join("nested/export.jsonl")] {
        let output = JsString::from(path.display().to_string());
        let expected = oracle.request(&pi_js_compat::js_json!({
            "operation": "export-error", "outputPath": output,
            "dir": fixture._temp_dir.path().join("oracle").display().to_string()
        }));
        assert_eq!(expected.get("ok"), Some(&JsValue::Bool(true)));
        let failure = fixture
            .session
            .export_to_jsonl(Some(&output))
            .expect_err("invalid export target");
        let actual = failure
            .source()
            .and_then(|source| source.downcast_ref::<pi_js_compat::node_error::NativeNodeError>())
            .map(|source| source.value())
            .unwrap_or_else(|| pi_js_compat::js_json!({"name": "Error", "message": failure.message()}));
        assert_eq!(
            actual,
            expected.get("value").expect("oracle value").clone(),
            "path={path:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(file).expect("existing file"), "existing file");
}

async fn fixture() -> Fixture {
    fixture_with(Default::default(), Vec::new(), None, Some(Vec::new())).await
}

async fn fixture_with(
    settings: pi_coding_agent::core::settings_manager::Settings,
    base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
    initial_active_tool_names: Option<Vec<String>>,
    allowed_tool_names: Option<Vec<String>>,
) -> Fixture {
    fixture_with_multi_agent(
        settings,
        base_tools,
        initial_active_tool_names,
        allowed_tool_names,
        FixtureOverrides::default(),
    )
    .await
}

#[derive(Default)]
struct FixtureOverrides {
    multi_agent: Option<(Arc<pi_coding_agent::core::multi_agent_store::MultiAgentStore>, String)>,
    persist_session: bool,
    session_manager: Option<SessionManager>,
    cwd: Option<JsString>,
    control_db_path: Option<JsString>,
    supervisor_decision_requester: Option<pi_coding_agent::core::agent_session::SupervisorDecisionRequester>,
    thinking_phase_timeout_ms: Option<f64>,
    no_supervisor: Option<bool>,
    faux_api: Option<String>,
    faux_provider_id: Option<String>,
    context_window: Option<f64>,
    multi_agent_runtime_role: Option<pi_coding_agent::core::agent_session::MultiAgentRuntimeRole>,
    custom_tool_definitions: Vec<pi_coding_agent::core::extensions::types::ToolDefinition>,
    extensions: Option<pi_coding_agent::core::extensions::types::LoadExtensionsResult>,
}

async fn fixture_with_multi_agent(
    settings: pi_coding_agent::core::settings_manager::Settings,
    base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
    initial_active_tool_names: Option<Vec<String>>,
    allowed_tool_names: Option<Vec<String>>,
    overrides: FixtureOverrides,
) -> Fixture {
    let FixtureOverrides {
        multi_agent,
        persist_session,
        session_manager: session_manager_override,
        cwd: cwd_override,
        control_db_path: control_db_override,
        supervisor_decision_requester,
        thinking_phase_timeout_ms,
        no_supervisor,
        faux_api,
        faux_provider_id,
        context_window,
        multi_agent_runtime_role,
        custom_tool_definitions,
        extensions,
    } = overrides;
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let mut definition = faux_model();
    if let Some(context_window) = context_window {
        definition.context_window = Some(context_window);
    }
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(faux_provider_id.unwrap_or_else(|| "faux".to_owned())),
        api: faux_api,
        models: Some(vec![definition]),
        ..Default::default()
    });
    let runtime = model_registry(&faux).await;
    let model = faux.get_model(None).expect("faux model");
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .expect("agent");
    let cwd = cwd_override.unwrap_or_else(|| JsString::from(temp_dir.path().display().to_string()));
    let session_manager = session_manager_override.unwrap_or_else(|| {
        if persist_session {
            let session_dir = JsString::from(temp_dir.path().join("sessions").display().to_string());
            SessionManager::create(&cwd, Some(&session_dir), None).expect("persisted session")
        } else {
            SessionManager::in_memory(Some(&cwd), None).expect("in-memory session")
        }
    });
    let control_db_path =
        control_db_override.unwrap_or_else(|| JsString::from(temp_dir.path().join("control.db").display().to_string()));
    let settings_manager = SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(session_manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(settings_manager)),
        cwd: cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::new(pi_coding_agent::core::resource_loader::StaticResourceLoader {
            extensions,
            ..Default::default()
        }),
        model_registry: runtime,
        initial_active_tool_names,
        allowed_tool_names,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd.clone()),
        control_db_path: Some(control_db_path),
        base_tools,
        custom_tool_definitions,
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms,
        no_supervisor,
        supervisor_decision_requester,
        multi_agent_store: multi_agent.as_ref().map(|(store, _)| Arc::clone(store)),
        multi_agent_agent_id: (multi_agent.as_ref().map(|(_, agent_id)| agent_id.clone())).map(JsString::from),
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: multi_agent.is_some(),
        disable_runtime_coordination_inbound: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .expect("session");
    Fixture {
        session,
        faux,
        _temp_dir: temp_dir,
    }
}

#[tokio::test]
async fn default_session_registers_available_builtin_tools() {
    let fixture = fixture_with(Default::default(), Vec::new(), None, None).await;
    let mut oracle = tools_oracle::TsOracle::spawn(
        "coding-agent-tools-index-oracle.ts",
        "packages/coding-agent/src/core/tools/index.ts",
    );
    let expected = oracle.request(&json!({
        "id": 8,
        "operation": "availability",
        "cwd": fixture._temp_dir.path().to_str().unwrap(),
        "path": std::env::var("PATH").unwrap(),
        "injected": false,
    }));
    assert_eq!(expected["ok"], json!(true), "{expected}");
    let expected: Vec<String> = serde_json::from_value(expected["output"].clone()).unwrap();
    let mut names: Vec<String> = fixture
        .session
        .get_all_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    let mut expected_names = expected.clone();
    names.sort();
    expected_names.sort();
    assert_eq!(names, expected_names);
    assert!(names.contains(&"read".to_owned()));
    assert!(names.contains(&"end_turn".to_owned()));
    // Frozen `_refreshToolRegistry` keeps DEFAULT_ACTIVE_TOOL_NAMES order, filtered to registered tools.
    let defaults = oracle.request(&json!({
        "id": 9,
        "cwd": fixture._temp_dir.path().to_str().unwrap(),
    }));
    assert_eq!(defaults["ok"], json!(true), "{defaults}");
    let default_order: Vec<String> = serde_json::from_value(defaults["output"]["names"].clone()).unwrap();
    let expected_active: Vec<String> = default_order
        .into_iter()
        .filter(|name| expected.contains(name))
        .collect();
    assert_eq!(fixture.session.get_active_tool_names(), expected_active);
}

fn event_types(events: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
    events.lock().unwrap().clone()
}

fn record_events(session: &AgentSession) -> Arc<std::sync::Mutex<Vec<String>>> {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    session.subscribe(Arc::new(move |event| {
        let name = match event {
            AgentSessionEvent::Agent(agent_event) => agent_event_name(agent_event),
            AgentSessionEvent::Message(message_event) => agent_event_name(&message_event.event),
            AgentSessionEvent::AgentEnd(_) => "agent_end",
            AgentSessionEvent::AgentSettled(_) => "agent_settled",
            AgentSessionEvent::QueueUpdate(_) => "queue_update",
            AgentSessionEvent::SteeringMessageQueued(_) => "steering_message_queued",
            AgentSessionEvent::CompactionStart(_) => "compaction_start",
            AgentSessionEvent::CompactionEnd(_) => "compaction_end",
            AgentSessionEvent::EntryAppended(_) => "entry_appended",
            AgentSessionEvent::BashMessagesCommitted(_) => "bash_messages_committed",
            AgentSessionEvent::SessionInfoChanged(_) => "session_info_changed",
            AgentSessionEvent::ThinkingLevelChanged(_) => "thinking_level_changed",
            AgentSessionEvent::AutoRetryStart(_) => "auto_retry_start",
            AgentSessionEvent::AutoRetryEnd(_) => "auto_retry_end",
            AgentSessionEvent::ProviderStreamRetry(_) => "provider_stream_retry",
        };
        sink.lock().unwrap().push(name.to_owned());
    }));
    events
}

fn agent_event_name(event: &pi_agent_core::agent::types::AgentEvent) -> &'static str {
    match event {
        pi_agent_core::agent::types::AgentEvent::AgentStart => "agent_start",
        pi_agent_core::agent::types::AgentEvent::AgentEnd { .. } => "agent_end",
        pi_agent_core::agent::types::AgentEvent::TurnStart => "turn_start",
        pi_agent_core::agent::types::AgentEvent::TurnEnd { .. } => "turn_end",
        pi_agent_core::agent::types::AgentEvent::ModelRequestStart => "model_request_start",
        pi_agent_core::agent::types::AgentEvent::ModelRequestEnd => "model_request_end",
        pi_agent_core::agent::types::AgentEvent::MessageStart { .. } => "message_start",
        pi_agent_core::agent::types::AgentEvent::MessageUpdate { .. } => "message_update",
        pi_agent_core::agent::types::AgentEvent::MessageEnd { .. } => "message_end",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionStart { .. } => "tool_execution_start",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionUpdate { .. } => "tool_execution_update",
        pi_agent_core::agent::types::AgentEvent::ToolExecutionEnd { .. } => "tool_execution_end",
    }
}

fn retry_completion_response() -> pi_ai::types::AssistantMessage {
    faux_assistant_message(
        vec![pi_ai::providers::faux::faux_tool_call(
            "end_turn",
            serde_json::Map::from_iter([("reason".to_owned(), json!("done"))])
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            Some("retry-complete".to_owned()),
        )],
        FauxAssistantMessageOptions::default(),
    )
}

fn visible_retry_completion_response() -> pi_ai::types::AssistantMessage {
    let mut response = retry_completion_response();
    response.content.insert(
        0,
        pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new("Done.")),
    );
    response
}

fn signed_narration_block(text: &str) -> pi_ai::types::AssistantContent {
    let mut narration = pi_ai::types::ThinkingContent::new(text);
    narration.thinking_signature = Some("CAQSEwoRCBIYAjgBQgluYXJyYXRpb24=".to_owned());
    pi_ai::types::AssistantContent::Thinking(narration)
}

fn end_turn_tool_call(id: &str) -> pi_ai::types::AssistantContent {
    pi_ai::providers::faux::faux_tool_call(
        "end_turn",
        serde_json::Map::from_iter([("reason".to_owned(), json!("answered"))])
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
        Some(id.to_owned()),
    )
}

struct LargeBackgroundResultTool;

impl pi_agent_core::agent::types::AgentTool for LargeBackgroundResultTool {
    fn name(&self) -> &str {
        "large_tool"
    }

    fn description(&self) -> JsString {
        "Return a large result".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type":"object","properties":{}}))
    }

    fn label(&self) -> JsString {
        "Large Tool".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::ToolError>,
    > {
        Box::pin(async {
            Ok(pi_agent_core::agent::types::AgentToolResult {
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    "x".repeat(10_000),
                ))],
                details: None,
                is_error: None,
                terminate: None,
            })
        })
    }
}

#[tokio::test]
async fn large_tool_result_starts_background_compaction_before_next_provider_request() {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    use pi_coding_agent::core::extensions::types::LoadExtensionsResult;
    use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
    use std::sync::Mutex;
    use tokio::sync::Notify;

    let provider_calls = Arc::new(AtomicUsize::new(0));
    let provider_calls_for_start = Arc::clone(&provider_calls);
    let starts = Arc::new(Mutex::new(Vec::new()));
    let starts_capture = Arc::clone(&starts);
    let release_background_start = Arc::new(Notify::new());
    let release_start_capture = Arc::clone(&release_background_start);
    let start_handler_finished = Arc::new(AtomicBool::new(false));
    let start_finished_capture = Arc::clone(&start_handler_finished);
    let background_ended = Arc::new(Notify::new());
    let ended_capture = Arc::clone(&background_ended);
    let factory = background_compaction_hooks(
        provider_calls_for_start,
        starts_capture,
        release_start_capture,
        start_finished_capture,
        ended_capture,
    );
    let runtime = create_extension_runtime();
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        bus,
        runtime.clone(),
        &"/tmp/background-compaction-tool-result.ts".into(),
    )
    .await
    .unwrap();
    let settings = serde_json::from_value(json!({
        "compaction": {
            "enabled": true,
            "keepRecentMessages": 1,
            "backgroundStartTokens": 2_500,
            "thresholdTokens": 70_000
        }
    }))
    .unwrap();
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(LargeBackgroundResultTool)],
        Some(vec!["large_tool".to_owned(), "end_turn".to_owned()]),
        None,
        FixtureOverrides {
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;

    let request_number = install_large_background_result_stream(&fixture, &provider_calls);

    fixture
        .session
        .prompt("older question", PromptOptions::default())
        .await
        .unwrap();
    fixture
        .session
        .prompt("run the tool", PromptOptions::default())
        .await
        .unwrap();
    let context_usage = fixture.session.get_context_usage();
    assert_eq!(
        request_number.load(Ordering::SeqCst),
        3,
        "the scripted tool call and follow-up must both complete; messages={:?}",
        fixture.session.messages()
    );
    assert!(
        context_usage.as_ref().is_some_and(|usage| usage.tokens >= 2_500.0),
        "tool result must exceed the configured start threshold: {context_usage:?}"
    );
    assert_eq!(*starts.lock().unwrap(), [2]);
    assert!(
        !start_handler_finished.load(Ordering::SeqCst),
        "the foreground prompt must not wait for the background-start handler"
    );
    release_background_start.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), background_ended.notified())
        .await
        .expect("background compaction finishes");
    assert!(start_handler_finished.load(Ordering::SeqCst));
    fixture.session.dispose();
}

fn background_compaction_hooks(
    provider_calls_for_start: Arc<AtomicUsize>,
    starts_capture: Arc<std::sync::Mutex<Vec<usize>>>,
    release_start_capture: Arc<tokio::sync::Notify>,
    start_finished_capture: Arc<AtomicBool>,
    ended_capture: Arc<tokio::sync::Notify>,
) -> pi_coding_agent::core::extensions::ExtensionFactory {
    use pi_coding_agent::core::extensions::types::{CompactionEventResult, HandlerError};
    Arc::new(move |api| {
        let provider_calls = Arc::clone(&provider_calls_for_start);
        let starts = Arc::clone(&starts_capture);
        let release_start = Arc::clone(&release_start_capture);
        let start_finished = Arc::clone(&start_finished_capture);
        let ended = Arc::clone(&ended_capture);
        api.on_background_compaction_start(move |_event, _ctx| {
            let provider_calls = Arc::clone(&provider_calls);
            let starts = Arc::clone(&starts);
            let release_start = Arc::clone(&release_start);
            let start_finished = Arc::clone(&start_finished);
            Box::pin(async move {
                starts.lock().unwrap().push(provider_calls.load(Ordering::SeqCst));
                release_start.notified().await;
                start_finished.store(true, Ordering::SeqCst);
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_background_compaction_end(move |_event, _ctx| {
            let ended = Arc::clone(&ended);
            Box::pin(async move {
                ended.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_compaction(|_event, _ctx| {
            Box::pin(async {
                Ok(Some(CompactionEventResult {
                    cancel: Some(true),
                    compaction: None,
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) }) as pi_coding_agent::core::extensions::BoxFuture<'static, Result<(), HandlerError>>
    })
}

fn install_large_background_result_stream(fixture: &Fixture, provider_calls: &Arc<AtomicUsize>) -> Arc<AtomicUsize> {
    use pi_ai::providers::faux::{faux_text, faux_tool_call};
    use pi_ai::types::{AssistantMessageEvent, DoneReason, StopReason};

    let request_number = Arc::clone(provider_calls);
    let request_number_for_stream = Arc::clone(&request_number);
    let model = fixture.session.model();
    let stream_fn: pi_agent_core::agent::types::StreamFn = Arc::new(move |_, _, _| {
        let request_number = request_number_for_stream.fetch_add(1, Ordering::SeqCst);
        let model = model.clone();
        Box::pin(async move {
            let end_turn_args = pi_js_compat::js_json!({"reason":"done"})
                .as_object()
                .expect("end-turn arguments")
                .clone();
            let (tool_name, arguments, call_id) = if request_number == 1 {
                ("large_tool", pi_js_compat::js_json::JsObject::new(), "large-result")
            } else {
                ("end_turn", end_turn_args, "finish-turn")
            };
            let mut message = faux_assistant_message(
                vec![
                    faux_text("done"),
                    faux_tool_call(tool_name, arguments, Some(call_id.to_owned())),
                ],
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            );
            message.api = model.api.clone();
            message.provider = model.provider.clone();
            message.model = model.id.clone();
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: DoneReason::ToolUse,
                message,
            });
            Ok(stream)
        })
    });
    fixture.session.agent().set_stream_fn(stream_fn);
    request_number
}

#[tokio::test]
async fn repin_settings_retry_delay_grows_with_attempt() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 3, "baseDelayMs": 10,
                  "maxBackoffMs": 80, "provider": {"maxRetries": 0}}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&delays);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(retry) = event {
            observed.lock().unwrap().push(retry.delay_ms);
        }
    }));
    let retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("overloaded_error: server overloaded".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        retry_error.clone().into(),
        retry_error.into(),
        retry_completion_response().into(),
    ]);
    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();
    let delays = delays.lock().unwrap();
    assert_eq!(delays.len(), 2, "two session retries must occur");
    assert!((8.0..=12.0).contains(&delays[0]), "first delay: {}", delays[0]);
    assert!((16.0..=24.0).contains(&delays[1]), "second delay: {}", delays[1]);
}

#[tokio::test]
async fn upstream_sse_failure_stops_at_the_session_retry_limit() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 0, "provider": {"maxRetries": 0}}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("upstream_error: upstream SSE stream failed".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        failure.clone().into(),
        failure.into(),
        retry_completion_response().into(),
    ]);
    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn auto_retry_waits_at_least_provider_retry_after_ms() {
    const RETRY_AFTER_MS: f64 = 200.0;
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 1,
            "baseDelayMs": 10,
            "maxBackoffMs": 10,
            "provider": {"maxRetries": 0}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry_request_started = Arc::new(tokio::sync::Notify::new());
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let retry_started_listener = Arc::clone(&retry_started);
    let delays_listener = Arc::clone(&delays);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(retry) = event {
            delays_listener.lock().unwrap().push(retry.delay_ms);
            retry_started_listener.notify_one();
        }
    }));

    let mut retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("overloaded_error".into()),
            ..Default::default()
        },
    );
    retry_error.retry_after_ms = Some(RETRY_AFTER_MS);
    let request_started = Arc::clone(&retry_request_started);
    let retry_response = pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let request_started = Arc::clone(&request_started);
        Box::pin(async move {
            request_started.notify_one();
            Ok(visible_retry_completion_response())
        })
    }));
    fixture.faux.set_responses(vec![retry_error.into(), retry_response]);

    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move { prompt_session.prompt("retry", PromptOptions::default()).await });
    wait_for_idle_test_event(&retry_started).await;
    assert_eq!(*delays.lock().unwrap(), [RETRY_AFTER_MS]);

    tokio::time::advance(std::time::Duration::from_millis(199)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "retry must remain in backoff"
    );

    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    wait_for_idle_test_event(&retry_request_started).await;
    prompt.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn auto_retry_skips_errors_whose_retry_after_exceeds_the_provider_delay_cap() {
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 3,
            "baseDelayMs": 10,
            "maxBackoffMs": 10,
            "provider": {"maxRetries": 0, "maxRetryDelayMs": 30000}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let retries = Arc::new(std::sync::Mutex::new(0usize));
    let retries_listener = Arc::clone(&retries);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::AutoRetryStart(_) = event {
            *retries_listener.lock().unwrap() += 1;
        }
    }));
    let mut rate_limited = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("429 rate limit exceeded".into()),
            ..Default::default()
        },
    );
    rate_limited.retry_after_ms = Some(120_000.0);
    fixture.faux.set_responses(vec![rate_limited.into()]);

    fixture.session.prompt("retry", PromptOptions::default()).await.unwrap();

    assert_eq!(
        *retries.lock().unwrap(),
        0,
        "a retry-after beyond the cap is not auto-retried"
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    fixture.session.dispose();
}

#[tokio::test]
async fn threshold_compaction_uses_the_content_estimate_when_no_response_has_usage_like_frozen() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"enabled": true, "reserveTokens": 4000, "keepRecentMessages": 1}
    }))
    .unwrap();
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            context_window: Some(8000.0),
            ..Default::default()
        },
    )
    .await;
    let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&reasons);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionStart(start) = event {
            sink.lock().unwrap().push(start.reason.clone());
        }
    }));
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("internal provider failure".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        failure.clone().into(),
        failure.into(),
        faux_assistant_message("Summary of the earlier requests", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("first request", PromptOptions::default())
        .await
        .unwrap();
    assert!(reasons.lock().unwrap().is_empty());
    let long_request = "context ".repeat(2500);
    fixture
        .session
        .prompt(long_request, PromptOptions::default())
        .await
        .unwrap();

    assert_eq!(*reasons.lock().unwrap(), ["threshold".to_owned()]);
    fixture.session.dispose();
}

#[tokio::test]
async fn pre_prompt_overflow_compaction_reports_will_retry_like_frozen() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"enabled": true, "keepRecentMessages": 1, "reserveTokens": 100}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let overflow = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("maximum context length exceeded".into()),
            ..Default::default()
        },
    );
    let seeded = vec![
        AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("earlier request")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }),
        AgentMessage::Assistant(Box::new(overflow)),
    ];
    for message in &seeded {
        fixture
            .session
            .session_manager()
            .append_message(message.clone())
            .unwrap();
    }
    fixture.session.agent().set_messages(seeded);
    let ends = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&ends);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            sink.lock().unwrap().push((end.reason.clone(), end.will_retry));
        }
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message("Summary of the earlier request", Default::default()).into(),
        faux_assistant_message("Answer", Default::default()).into(),
    ]);

    fixture
        .session
        .prompt("next request", PromptOptions::default())
        .await
        .unwrap();

    let ends = ends.lock().unwrap();
    assert_eq!(ends.first(), Some(&("overflow".to_owned(), true)), "{ends:?}");
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn wait_for_idle_spans_retry_backoff_and_queued_continuation() {
    let settings = serde_json::from_value(json!({
        "retry": {
            "enabled": true,
            "maxRetries": 1,
            "baseDelayMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
            "maxBackoffMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
            "provider": {"maxRetries": 0}
        },
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_started = Arc::new(tokio::sync::Notify::new());
    let first_release = Arc::new(tokio::sync::Notify::new());
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry_request_started = Arc::new(tokio::sync::Notify::new());
    let queued_started = Arc::new(tokio::sync::Notify::new());
    let queued_release = Arc::new(tokio::sync::Notify::new());
    let retry_started_listener = Arc::clone(&retry_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry_started_listener.notify_one();
        }
    }));

    let first_started_factory = Arc::clone(&first_started);
    let first_release_factory = Arc::clone(&first_release);
    let retry_request_started_factory = Arc::clone(&retry_request_started);
    let queued_started_factory = Arc::clone(&queued_started);
    let queued_release_factory = Arc::clone(&queued_release);
    let response_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first_response_calls = Arc::clone(&response_calls);
    let retry_response_calls = Arc::clone(&response_calls);
    let queued_response_calls = Arc::clone(&response_calls);
    let retry_error = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some("overloaded_error".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            first_response_calls
                .lock()
                .unwrap()
                .push(("initial", snapshot.call_count));
            let started = Arc::clone(&first_started_factory);
            let release = Arc::clone(&first_release_factory);
            let response = retry_error.clone();
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(response)
            })
        })),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            retry_response_calls
                .lock()
                .unwrap()
                .push(("retry", snapshot.call_count));
            let started = Arc::clone(&retry_request_started_factory);
            Box::pin(async move {
                started.notify_one();
                Ok(visible_retry_completion_response())
            })
        })),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, snapshot, _| {
            queued_response_calls
                .lock()
                .unwrap()
                .push(("queued", snapshot.call_count));
            let started = Arc::clone(&queued_started_factory);
            let release = Arc::clone(&queued_release_factory);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
    ]);

    assert_idle_wait_spans_retry_and_queue(
        &fixture,
        &first_started,
        &first_release,
        &retry_started,
        &retry_request_started,
        &queued_started,
        &queued_release,
    )
    .await;
    assert_retry_and_queued_responses_completed(&fixture, &response_calls);
    fixture.session.dispose();
}

fn assert_retry_and_queued_responses_completed(fixture: &Fixture, response_calls: &std::sync::Mutex<Vec<(&str, u64)>>) {
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 3);
    assert_eq!(
        *response_calls.lock().unwrap(),
        [("initial", 1), ("retry", 2), ("queued", 3)],
        "one initial request, one retry, and one queued continuation"
    );
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

async fn assert_idle_wait_spans_retry_and_queue(
    fixture: &Fixture,
    first_started: &tokio::sync::Notify,
    first_release: &tokio::sync::Notify,
    retry_started: &tokio::sync::Notify,
    retry_request_started: &tokio::sync::Notify,
    queued_started: &tokio::sync::Notify,
    queued_release: &tokio::sync::Notify,
) {
    let prompt_session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { prompt_session.prompt("initial", PromptOptions::default()).await });
    wait_for_idle_test_event(first_started).await;
    fixture
        .session
        .follow_up("queued continuation", Some(&[]))
        .await
        .expect("queue follow-up during the initial request");

    let idle_session = fixture.session.clone();
    let mut idle_task = tokio::spawn(async move { idle_session.wait_for_idle().await });
    first_release.notify_one();
    wait_for_idle_test_event(retry_started).await;

    tokio::time::advance(std::time::Duration::from_millis(WAIT_FOR_IDLE_RETRY_DELAY_MS / 2)).await;
    tokio::task::yield_now().await;
    assert!(
        !idle_task.is_finished(),
        "idle wait must remain pending during retry backoff"
    );
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "retry stays in backoff"
    );

    tokio::time::advance(std::time::Duration::from_millis(WAIT_FOR_IDLE_RETRY_DELAY_MS / 2)).await;
    wait_for_idle_test_event(retry_request_started).await;
    wait_for_idle_test_event(queued_started).await;
    assert!(
        !idle_task.is_finished(),
        "idle wait must include the queued continuation"
    );

    queued_release.notify_one();
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, prompt_task)
        .await
        .expect("prompt dispatch settles")
        .expect("prompt task joins")
        .expect("prompt succeeds");
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, &mut idle_task)
        .await
        .expect("session idle wait settles")
        .expect("idle task joins");
}

#[tokio::test]
async fn repin_short_length_stop_below_threshold_does_not_force_overflow_compaction() {
    let settings = serde_json::from_value(json!({"compaction": {"keepRecentMessages": 1}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    fixture.faux.set_responses(vec![retry_completion_response().into()]);
    fixture
        .session
        .prompt("seed history", PromptOptions::default())
        .await
        .unwrap();
    let events = record_events(&fixture.session);
    let mut response = faux_assistant_message("truncated", FauxAssistantMessageOptions::default());
    response.stop_reason = pi_ai::types::StopReason::Length;
    response.usage.input = 100.0;
    response.usage.output = 16.0;
    response.usage.total_tokens = 116.0;
    fixture
        .faux
        .set_responses(vec![response.into(), retry_completion_response().into()]);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        fixture.session.prompt("short length stop", PromptOptions::default()),
    )
    .await
    .expect("bounded prompt")
    .expect("prompt");
    assert!(
        !event_types(&events).contains(&"compaction_end".to_owned()),
        "{:?}",
        event_types(&events)
    );
}

#[tokio::test]
async fn repin_settings_invalid_compaction_threshold_rejects_before_next_request() {
    let settings = serde_json::from_value(json!({"compaction": {"thresholdTokens": 0}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_answer = faux_assistant_message("first answer without end_turn", FauxAssistantMessageOptions::default());
    fixture
        .faux
        .set_responses(vec![first_answer.into(), retry_completion_response().into()]);
    let error = fixture
        .session
        .prompt("invalid settings", PromptOptions::default())
        .await
        .expect_err("invalid compaction setting must fail before the next provider request");
    assert!(
        error.to_string().contains("Invalid compaction.thresholdTokens setting"),
        "{error}"
    );
    assert_eq!(
        fixture.faux.get_pending_response_count(),
        1,
        "second provider response was not consumed"
    );
}

#[tokio::test]
async fn scripted_sessions_keep_their_responses_across_other_registry_refreshes() {
    // Frozen agent-session.ts uses the injected agent.streamFn for each session.
    // Shared API names and refreshes must not change a test session's scripted transport.
    let first = idle_fixture("openai-codex-responses", json!({"retry":{"enabled":false}})).await;
    let second = idle_fixture("openai-codex-responses", json!({"retry":{"enabled":false}})).await;
    first.faux.set_responses(vec![completed_text_response("first answer")]);
    second
        .faux
        .set_responses(vec![completed_text_response("second answer")]);
    first.session.model_registry().refresh().unwrap();
    let (first_result, second_result) = tokio::join!(
        first.session.prompt("first request", PromptOptions::default()),
        second.session.prompt("second request", PromptOptions::default()),
    );
    first_result.expect("first session prompt");
    second_result.expect("second session prompt");
    assert_eq!(first.session.get_last_assistant_text(), Some("first answer".into()));
    assert_eq!(second.session.get_last_assistant_text(), Some("second answer".into()));
    assert_eq!(first.faux.get_pending_response_count(), 0);
    assert_eq!(second.faux.get_pending_response_count(), 0);
    first.session.dispose();
    second.session.dispose();
}

#[tokio::test]
async fn prompt_persists_user_and_assistant_messages() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("hello"),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt must succeed");

    let messages = fixture.session.messages();
    assert_eq!(messages.len(), 3, "user + assistant + end_turn result");
    assert!(matches!(messages[0], AgentMessage::User(_)));
    assert!(matches!(messages[1], AgentMessage::Assistant(_)));

    // Frozen agent-session.ts:2785-2800,3083 persists authorization before the user message.
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(entries.len(), 4, "restriction context + all three messages");
    assert_restriction_context(&entries[0], "hi");
    for (entry, message) in entries[1..].iter().zip(&messages) {
        let known = entry.known().expect("known message entry");
        let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(persisted) = known.as_ref() else {
            panic!("expected a message entry");
        };
        assert_eq!(persisted.message.as_ref(), message);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }

    let types = event_types(&events);
    assert_eq!(types.first().map(String::as_str), Some("agent_start"));
    assert!(types.contains(&"message_start".to_owned()));
    assert!(types.contains(&"message_end".to_owned()));
    assert!(types.contains(&"agent_end".to_owned()));
    assert_eq!(types.last().map(String::as_str), Some("agent_settled"));
}

#[tokio::test]
async fn prompt_rejects_unknown_slash_command() {
    let fixture = fixture().await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let error = fixture
        .session
        .prompt("/does-not-exist", PromptOptions::default())
        .await
        .expect_err("unknown slash command must fail");
    assert_eq!(error.message(), "Unknown slash command: /does-not-exist");
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .all(|event| { event.get("type").and_then(serde_json::Value::as_str) != Some("agent_settled") })
    );
}

#[tokio::test]
async fn unknown_slash_commands_are_rejected_before_steering_or_follow_up_queueing() {
    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("should not run", Default::default()).into(),
    ]);

    let steer_error = fixture
        .session
        .steer("/does-not-exist steer", Some(&[]))
        .await
        .expect_err("unknown steering command must fail");
    assert_eq!(steer_error.message(), "Unknown slash command: /does-not-exist");
    let follow_up_error = fixture
        .session
        .follow_up("/does-not-exist follow-up", Some(&[]))
        .await
        .expect_err("unknown follow-up command must fail");
    assert_eq!(follow_up_error.message(), "Unknown slash command: /does-not-exist");
    assert_eq!(fixture.session.pending_message_count(), 0);
    assert!(fixture.session.messages().is_empty());
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    fixture.session.dispose();
}

#[tokio::test]
async fn agent_settled_marks_provider_aborted_message() {
    let settings = serde_json::from_value(json!({"retry": {"enabled": false}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                ..Default::default()
            },
        )
        .into(),
    ]);

    fixture
        .session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("aborted assistant response");

    let settled_events = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": true})]);
    fixture.session.dispose();
}

#[tokio::test]
async fn agent_settled_reports_final_error_after_dispatch_cleanup() {
    use pi_coding_agent::core::extensions::types::{AgentSettledEvent, ExtensionContext};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};

    let idle_states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let idle_capture = Arc::clone(&idle_states);
    let settled_started = Arc::new(tokio::sync::Notify::new());
    let started_capture = Arc::clone(&settled_started);
    let event_order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let extension_order = Arc::clone(&event_order);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let idle_capture = Arc::clone(&idle_capture);
        let started_capture = Arc::clone(&started_capture);
        let extension_order = Arc::clone(&extension_order);
        api.on_agent_settled(move |_event: AgentSettledEvent, ctx: ExtensionContext| {
            let idle_capture = Arc::clone(&idle_capture);
            let started_capture = Arc::clone(&started_capture);
            let extension_order = Arc::clone(&extension_order);
            Box::pin(async move {
                extension_order.lock().unwrap().push("extension_start");
                idle_capture.lock().unwrap().push(ctx.is_idle()?);
                started_capture.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    invalidate_compaction_during_aborted_response(&fixture);

    let event_names = record_events(&fixture.session);
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    let public_order = Arc::clone(&event_order);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AgentSettled(_)) {
            public_order.lock().unwrap().push("public");
        }
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));

    let error = fixture
        .session
        .prompt("fail", PromptOptions::default())
        .await
        .expect_err("post-run compaction validation must return an error");
    assert!(
        error
            .message()
            .to_utf8()
            .unwrap()
            .contains("Invalid compaction.thresholdTokens setting"),
        "error: {:?}",
        error.message()
    );
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_started.notified())
        .await
        .expect("extension agent_settled handler started");

    assert_eq!(*idle_states.lock().unwrap(), vec![true]);
    assert_eq!(*event_order.lock().unwrap(), vec!["extension_start", "public"]);
    let events = events.lock().unwrap();
    let settled_events = events
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": false})]);
    let event_types = event_types(&event_names);
    let start = event_types
        .iter()
        .position(|event_type| *event_type == "agent_start")
        .expect("dispatch was accepted");
    let settled = event_types
        .iter()
        .position(|event_type| *event_type == "agent_settled")
        .expect("accepted dispatch must settle");
    assert!(start < settled);
    assert_eq!(settled, event_types.len() - 1);
    assert!(
        fixture
            .session
            .messages()
            .iter()
            .rev()
            .find_map(AgentMessage::as_assistant)
            .is_some_and(|message| message.stop_reason == pi_ai::types::StopReason::Aborted)
    );
    drop(events);
    fixture.session.dispose();
}

fn invalidate_compaction_during_aborted_response(fixture: &Fixture) {
    let settings_manager = fixture.session.settings_manager_handle();
    let invalid_settings = serde_json::from_value(json!({"compaction":{"thresholdTokens":0}})).unwrap();
    let response: pi_ai::providers::faux::FauxResponseFactory = Arc::new(move |_, _, _, _| {
        settings_manager.lock().unwrap().apply_overrides(&invalid_settings);
        Box::pin(async {
            Ok(faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Aborted),
                    ..Default::default()
                },
            ))
        })
    });
    // The provider changes settings after request dispatch; the post-run check then fails.
    fixture.faux.set_responses(vec![response.into()]);
}

#[tokio::test]
async fn steering_and_follow_up_messages_are_tracked_and_queued() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_stream = Arc::clone(&calls);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                let calls = Arc::clone(&calls_for_stream);
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    gate.notified().await;
                    Ok(faux_assistant_message("first", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("second", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("third", FauxAssistantMessageOptions::default()).into(),
    ]);

    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while calls.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("steer me", Some(&[])).await.expect("steer");
    fixture
        .session
        .follow_up("follow up", Some(&[]))
        .await
        .expect("follow up");
    assert_eq!(fixture.session.get_steering_messages(), vec!["steer me"]);
    assert_eq!(fixture.session.get_follow_up_messages(), vec!["follow up"]);
    gate.notify_one();
    prompt_task.await.expect("prompt task");

    let types = event_types(&events);
    assert!(types.contains(&"steering_message_queued".to_owned()));
    assert!(
        types.iter().filter(|name| *name == "queue_update").count() >= 2,
        "queue updates are emitted for both queues"
    );
    assert!(fixture.session.get_steering_messages().is_empty());
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

/// Frozen steer() starts the idle continuation before it resolves (agent-session.ts:2610), so RPC
/// writes agent_start before the steer response. The current-thread runtime cannot run a detached task first.
#[tokio::test(flavor = "current_thread")]
async fn idle_steer_emits_agent_start_before_returning() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    fixture.faux.set_responses(vec![
        faux_assistant_message("steered", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture.session.steer("idle steer", Some(&[])).await.expect("steer");

    let types = event_types(&events);
    assert!(
        types.contains(&"agent_start".to_owned()),
        "events at steer return: {types:?}"
    );
    fixture.session.agent().wait_for_idle().await;
}

#[tokio::test]
async fn queued_previews_keep_input_provenance_and_are_non_consuming_snapshots() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let stream_gate = Arc::clone(&gate);
    let stream_entered = Arc::clone(&entered);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
            })
        })),
        faux_assistant_message("queued", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    let raw = JsString::from("steer ") + JsString::from_utf16(vec![0xd800]);
    fixture
        .session
        .prompt(
            raw.clone(),
            PromptOptions {
                streaming_behavior: Some(StreamingBehavior::Steer),
                source: Some(pi_ai::types::InputSource::Extension),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    fixture.session.follow_up("later", Some(&[])).await.unwrap();
    let mut snapshot = fixture.session.get_queued_message_previews();
    let actual = pi_js_compat::js_json::to_value(&snapshot.steering).unwrap();
    let expected = pi_js_compat::js_json!([{"text":raw,"inputSource":"extension"}]);
    assert_eq!(actual, expected);
    assert_eq!(snapshot.follow_up[0].text, "later");
    // Frozen followUp defaults its source to "interactive" (agent-session.ts followUp).
    assert_eq!(
        snapshot.follow_up[0].input_source,
        Some(pi_ai::types::InputSource::Interactive)
    );
    snapshot.steering[0].text = "mutated snapshot".into();
    assert_eq!(fixture.session.get_steering_messages(), vec![raw.clone()]);
    assert_eq!(fixture.session.pending_message_count(), 2);
    let (steering, follow_up) = fixture.session.clear_queue();
    assert_eq!(steering, vec![raw]);
    assert_eq!(follow_up, vec![JsString::from("later")]);
    assert!(fixture.session.get_queued_message_previews().steering.is_empty());
    assert!(fixture.session.get_queued_message_previews().follow_up.is_empty());
    assert_eq!(snapshot.follow_up[0].text, "later");
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn prompt_while_streaming_requires_streaming_behavior() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("queued", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let error = fixture
        .session
        .prompt("second", PromptOptions::default())
        .await
        .expect_err("streaming prompt without behavior must fail");
    assert_eq!(
        error.message(),
        "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."
    );
    gate.notify_one();
    prompt_task.await.expect("prompt task");
}

#[tokio::test]
async fn clear_queue_returns_pending_messages() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("next", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("one", Some(&[])).await.expect("steer");
    fixture.session.follow_up("two", Some(&[])).await.expect("follow up");
    let (steering, follow_up) = fixture.session.clear_queue();
    assert_eq!(steering, vec!["one"]);
    assert_eq!(follow_up, vec!["two"]);
    assert_eq!(fixture.session.pending_message_count(), 0);
    gate.notify_one();
    prompt_task.await.expect("prompt task");
}

#[tokio::test]
async fn set_thinking_level_clamps_to_model_capabilities() {
    let fixture = fixture().await;
    fixture
        .session
        .set_thinking_level(ThinkingLevel::High)
        .expect("set thinking level");
    assert_eq!(fixture.session.thinking_level(), ThinkingLevel::High);
    fixture
        .session
        .set_thinking_level(ThinkingLevel::Ultra)
        .expect("set thinking level");
    assert_eq!(fixture.session.thinking_level(), ThinkingLevel::High);
    assert!(fixture.session.supports_thinking());
}

#[tokio::test]
async fn cycle_thinking_level_wraps_available_levels() {
    let fixture = fixture().await;
    fixture
        .session
        .set_thinking_level(ThinkingLevel::Off)
        .expect("set thinking level");
    let next = fixture.session.cycle_thinking_level().expect("cycle thinking level");
    assert_eq!(next, Some(ThinkingLevel::Minimal));
    fixture
        .session
        .set_thinking_level(ThinkingLevel::High)
        .expect("set thinking level");
    assert_eq!(
        fixture.session.cycle_thinking_level().expect("cycle thinking level"),
        Some(ThinkingLevel::Off),
        "cycling wraps to the first available level"
    );
}

#[tokio::test]
async fn abort_clears_queues_and_reports_idle() {
    let fixture = fixture().await;
    let events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_events = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        captured_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        ))]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        let _ = session.prompt("start", PromptOptions::default()).await;
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture.session.steer("queued", Some(&[])).await.expect("steer");
    fixture.session.abort().await.expect("abort");
    assert!(!fixture.session.is_streaming());
    assert_eq!(fixture.session.pending_message_count(), 0);
    gate.notify_one();
    let _ = prompt_task.await;
    let settled_events = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": true})]);
}

#[tokio::test]
async fn set_model_updates_state_for_authenticated_model() {
    let fixture = fixture().await;
    let model = fixture.faux.get_model(None).expect("faux model");
    let mut next = model.clone();
    next.id = "faux-2".to_owned();
    fixture.session.set_model(next).await.expect("set model");
    assert_eq!(fixture.session.model().id, "faux-2");
}

#[tokio::test]
async fn session_name_round_trips_through_session_metadata_state() {
    let fixture = fixture().await;
    let events = record_events(&fixture.session);
    fixture
        .session
        .set_session_name(Some(&JsString::from("My session")), None)
        .expect("set name");
    assert_eq!(
        fixture.session.session_name().as_ref(),
        Some(&JsString::from("My session"))
    );
    assert!(
        fixture
            .session
            .session_manager()
            .get_entries()
            .iter()
            .all(|entry| entry.entry_type() != "session_info"),
        "session names never write session_info entries"
    );
    assert!(fixture.session.session_manager().has_session_name_state());
    fixture.session.clear_session_name().expect("clear name");
    assert_eq!(fixture.session.session_name(), None);
    assert!(fixture.session.session_manager().has_session_name_state());
    assert_eq!(
        event_types(&events),
        vec!["session_info_changed", "session_info_changed"]
    );
}

#[tokio::test]
async fn stale_session_name_write_adopts_external_name_without_emitting_an_event() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let events = record_events(&fixture.session);
    let initial = fixture
        .session
        .set_session_name(Some(&"Tool title".into()), None)
        .expect("initial name write");
    assert!(initial.written);
    let revision = initial.revision.expect("persisted revision");
    let session_file = fixture
        .session
        .session_manager()
        .get_session_file()
        .cloned()
        .expect("session file");
    let control_db = JsString::from(fixture._temp_dir.path().join("control.db").display().to_string());
    let external = write_session_name(&control_db, &session_file, Some(&"Picker title".into()), None)
        .expect("external name write");
    assert!(external.written);
    events.lock().unwrap().clear();

    let stale = fixture
        .session
        .set_session_name(Some(&"Stale tool title".into()), Some(Some(revision as f64)))
        .expect("stale name write");
    assert!(!stale.written);
    assert_eq!(stale.name, Some("Picker title".into()));
    assert_eq!(fixture.session.session_name(), Some("Picker title".into()));
    assert!(event_types(&events).is_empty());
}

#[tokio::test]
async fn session_stats_count_messages_tools_and_usage() {
    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("hello"),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    let stats = fixture.session.get_session_stats();
    assert_eq!(stats.user_messages, 1);
    assert_eq!(stats.assistant_messages, 1);
    assert_eq!(stats.tool_calls, 1);
    assert_eq!(stats.total_messages, 3);
    // In-memory session: frozen RPC `get_session_stats` omits `sessionFile`.
    let wire = serde_json::to_value(&stats).expect("stats json");
    assert!(wire.get("sessionFile").is_none(), "{wire}");
}

#[tokio::test]
async fn get_last_assistant_text_skips_empty_aborted_messages() {
    let fixture = fixture().await;
    assert_eq!(fixture.session.get_last_assistant_text(), None);
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("  final answer  "),
                pi_ai::providers::faux::faux_tool_call(
                    "end_turn",
                    serde_json::Map::from_iter([("reason".to_owned(), serde_json::json!("done"))])
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-end".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    assert_eq!(
        fixture.session.get_last_assistant_text().as_ref(),
        Some(&JsString::from("final answer"))
    );
}

#[tokio::test]
async fn context_only_custom_message_while_streaming_is_appended_after_the_turn_without_a_model_call() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        faux_assistant_message("unexpected second call", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    fixture
        .session
        .send_custom_message(
            &JsString::from("note"),
            pi_agent_core::harness::messages::CustomMessageContent::Text("context only".into()),
            true,
            None,
            Some(false),
            None,
        )
        .await
        .unwrap();
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();

    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        1,
        "no extra model call"
    );
    let roles: Vec<_> = fixture
        .session
        .messages()
        .iter()
        .map(|message| match message {
            AgentMessage::User(_) => "user",
            AgentMessage::Assistant(_) => "assistant",
            AgentMessage::ToolResult(_) => "toolResult",
            AgentMessage::Custom(_) => "custom",
        })
        .collect();
    assert_eq!(roles, ["user", "assistant", "toolResult", "custom"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn delivered_image_only_queued_messages_leave_the_queue() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        visible_retry_completion_response().into(),
        visible_retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    let image = pi_ai::types::ImageContent::new("aGVsbG8=".to_owned(), "image/png");
    fixture
        .session
        .steer("", Some(std::slice::from_ref(&image)))
        .await
        .unwrap();
    fixture
        .session
        .follow_up("", Some(std::slice::from_ref(&image)))
        .await
        .unwrap();
    assert_eq!(fixture.session.pending_message_count(), 2);
    gate.notify_one();
    prompt_task.await.unwrap().unwrap();

    let user_messages = fixture
        .session
        .messages()
        .iter()
        .filter(|message| matches!(message, AgentMessage::User(_)))
        .count();
    assert_eq!(user_messages, 3);
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn child_dispatch_prompt_queues_behind_a_running_turn_and_waits_for_idle() {
    use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
    use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSession;

    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let gate = Arc::clone(&stream_gate);
            let entered = Arc::clone(&stream_entered);
            Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        visible_retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let mailbox_turn = tokio::spawn(async move { session.prompt("mailbox turn", PromptOptions::default()).await });
    entered.notified().await;
    let child = AgentSessionChildSession::new(fixture.session.clone());
    let dispatch = tokio::spawn(child.prompt("dispatch prompt".into(), false));
    tokio::task::yield_now().await;
    gate.notify_one();
    mailbox_turn.await.unwrap().unwrap();
    dispatch
        .await
        .unwrap()
        .expect("dispatch prompt queues instead of failing");

    assert!(!fixture.session.is_streaming());
    let users = fixture
        .session
        .messages()
        .iter()
        .filter(|message| matches!(message, AgentMessage::User(_)))
        .count();
    assert_eq!(users, 2);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn child_dispatch_prompt_waits_for_its_report_after_retry_backoff() {
    use pi_ai::providers::faux::{FauxResponseStep, faux_text};
    use pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text;
    use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
    use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSession;
    use tokio::sync::Notify;

    const REPORT: &str = "Recovered assignment complete.";
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": WAIT_FOR_IDLE_RETRY_DELAY_MS,
                  "maxBackoffMs": WAIT_FOR_IDLE_RETRY_DELAY_MS, "provider": {"maxRetries": 0}},
        "compaction": {"enabled": false}
    }))
    .unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let first_request_started = Arc::new(Notify::new());
    let release_first_request = Arc::new(Notify::new());
    let retry_started = Arc::new(Notify::new());
    let retry_notification = Arc::clone(&retry_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry_notification.notify_one();
        }
    }));
    let initial_response = FauxResponseStep::Factory(Arc::new({
        let started = Arc::clone(&first_request_started);
        let release = Arc::clone(&release_first_request);
        move |_, _, _, _| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(faux_assistant_message(
                    "",
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::StopReason::Error),
                        error_message: Some("overloaded_error".into()),
                        ..Default::default()
                    },
                ))
            })
        }
    }));
    let mut dispatch_response = retry_completion_response();
    dispatch_response.content.insert(0, faux_text(REPORT));
    fixture.faux.set_responses(vec![
        initial_response,
        visible_retry_completion_response().into(),
        dispatch_response.into(),
    ]);

    let session = fixture.session.clone();
    let mailbox_turn = tokio::spawn(async move { session.prompt("mailbox turn", PromptOptions::default()).await });
    wait_for_idle_test_event(&first_request_started).await;
    let child = AgentSessionChildSession::new(fixture.session.clone());
    let previous_messages = child.messages();
    let mut dispatch = child.prompt("recovered assignment".into(), false);
    assert!(futures_util::poll!(&mut dispatch).is_pending());
    assert_eq!(fixture.session.get_follow_up_messages(), ["recovered assignment"]);

    release_first_request.notify_one();
    wait_for_idle_test_event(&retry_started).await;
    assert!(
        !fixture.session.is_streaming(),
        "the lower-level run is idle in backoff"
    );
    assert!(
        futures_util::poll!(&mut dispatch).is_pending(),
        "child dispatch returned during retry backoff"
    );

    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, dispatch)
        .await
        .expect("child dispatch settles")
        .expect("child dispatch succeeds");
    assert_eq!(
        read_current_child_assistant_text(&child.messages(), &previous_messages),
        Ok(Some(REPORT.into()))
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 3);
    mailbox_turn.await.unwrap().unwrap();
    child.dispose().await.unwrap();
}

#[test]
fn assistant_message_text_includes_signed_narration_like_frozen() {
    let mut message = faux_assistant_message("Before. ", Default::default());
    message.content.push(signed_narration_block("Narrated reply"));
    let mut unsigned = pi_ai::types::ThinkingContent::new("private thinking");
    unsigned.thinking_signature = None;
    message.content.push(pi_ai::types::AssistantContent::Thinking(unsigned));
    assert_eq!(
        pi_coding_agent::core::agent_session::get_assistant_message_text(&message),
        "Before. Narrated reply"
    );
}

#[tokio::test]
async fn get_last_assistant_text_includes_signed_public_narration() {
    let fixture = fixture().await;
    let first = faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text("Intro. "),
            pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("Private reasoning")),
            signed_narration_block("Public reply"),
            end_turn_tool_call("narration-end-1"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    let second = faux_assistant_message(
        vec![
            signed_narration_block("Only narration"),
            end_turn_tool_call("narration-end-2"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![first.into(), second.into()]);

    fixture
        .session
        .prompt("first question", PromptOptions::default())
        .await
        .expect("first prompt");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Intro. Public reply".into())
    );

    fixture
        .session
        .prompt("second question", PromptOptions::default())
        .await
        .expect("second prompt");
    assert_eq!(fixture.session.get_last_assistant_text(), Some("Only narration".into()));
    fixture.session.dispose();
}

#[tokio::test]
async fn get_last_assistant_text_skips_textless_errors_and_end_turns() {
    let settings = serde_json::from_value(json!({"retry": {"enabled": false}})).unwrap();
    let fixture = fixture_with(settings, Vec::new(), None, Some(Vec::new())).await;
    let answer = faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text("Here is the answer."),
            end_turn_tool_call("answer-end"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    );
    let error_response = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("400 invalid_request_error".into()),
            ..Default::default()
        },
    );
    fixture.faux.set_responses(vec![answer.into(), error_response.into()]);
    fixture
        .session
        .prompt("first question", PromptOptions::default())
        .await
        .expect("first prompt");
    fixture
        .session
        .prompt("second question", PromptOptions::default())
        .await
        .expect("provider error response");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Here is the answer.".into())
    );

    fixture.faux.set_responses(vec![
        faux_assistant_message("Separate text reply", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message(
            vec![end_turn_tool_call("separate-end")],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
    ]);
    fixture
        .session
        .prompt("third question", PromptOptions::default())
        .await
        .expect("text followed by end_turn");
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Separate text reply".into())
    );
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_summary_requires_auth_before_calling_provider_like_frozen() {
    let fixture = fixture().await;
    let first = fixture
        .session
        .session_manager()
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::UserContent::Text("first request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("user");
    fixture
        .session
        .session_manager()
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "old answer",
            Default::default(),
        ))))
        .expect("assistant");
    let mut model = fixture.session.model();
    model.provider = "unconfigured-provider".to_owned();
    fixture.session.agent().set_model(model);
    fixture.faux.set_responses(vec![
        faux_assistant_message("unauthenticated summary", Default::default()).into(),
    ]);
    let package_dir = pi_coding_agent::config::get_package_dir().expect("package dir");
    let mut oracle = tools_oracle::TsOracle::spawn_with_environment(
        "agent-session-oracle.ts",
        "packages/coding-agent/src/core/sdk.ts",
        &[(
            "PI_PACKAGE_DIR",
            std::ffi::OsString::from(encode_node_utf8(&package_dir)),
        )],
    );
    let expected = oracle.request(&json!({
        "operation": "navigation-auth", "dir": fixture._temp_dir.path().join("oracle").display().to_string()
    }));
    assert_eq!(expected["ok"], true, "oracle: {expected}");
    assert!(
        expected["value"]["error"]
            .as_str()
            .expect("auth error")
            .contains("unconfigured-provider")
    );
    let result = fixture
        .session
        .navigate_tree(
            &first,
            NavigateTreeOptions {
                summarize: Some(true),
                ..Default::default()
            },
        )
        .await;
    let actual = match result {
        Ok(_) => json!({"success": true}),
        Err(error) => json!({"error": error.message()}),
    };
    assert_eq!(actual, expected["value"]);
}

#[tokio::test]
async fn navigate_tree_empty_extension_summary_and_label_match_frozen() {
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult, SessionTreeSummary};
    let fixture = fixture_with_timeout_extension(Arc::new(|api| {
        let registered = api.on_session_before_tree(|_event, _ctx| {
            Box::pin(async {
                Ok(Some(SessionBeforeTreeResult {
                    summary: Some(SessionTreeSummary {
                        summary: JsString::default(),
                        details: None,
                        usage: None,
                    }),
                    label: Some(JsString::default()),
                    ..Default::default()
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    }))
    .await;
    let first = fixture
        .session
        .session_manager()
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::UserContent::Text("first request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("user");
    fixture
        .session
        .session_manager()
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "old answer",
            Default::default(),
        ))))
        .expect("assistant");
    let result = fixture
        .session
        .navigate_tree(
            &first,
            NavigateTreeOptions {
                summarize: Some(true),
                label: Some(JsString::default()),
                ..Default::default()
            },
        )
        .await
        .expect("navigate");
    let manager = fixture.session.session_manager();
    let entries = manager.get_entries();
    let actual = json!({
        "hasSummary": result.summary_entry.is_some(), "atRoot": manager.get_leaf_id().is_none(),
        "summaries": entries.iter().filter(|entry| entry.entry_type() == "branch_summary").count(),
        "labels": entries.iter().filter(|entry| entry.entry_type() == "label").count(),
    });
    drop(manager);
    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({
        "operation": "navigation-empty-summary", "dir": fixture._temp_dir.path().join("oracle").display().to_string()
    }));
    assert_eq!(
        expected,
        json!({"ok": true, "value": {"hasSummary": false, "atRoot": true, "summaries": 0, "labels": 0}})
    );
    assert_eq!(actual, expected["value"]);
}

fn write_tree_summary_transcript(cwd: &JsString, model_registry: &ModelRegistry) -> (JsString, JsString, JsString) {
    let model = model_registry
        .find("anthropic", "claude-sonnet-4-5")
        .expect("saved model");
    let append_reply = |manager: &mut SessionManager, text: &str| {
        let mut reply = pi_ai::AssistantMessage::empty(&model.api, &model.provider, &model.id, 1.0);
        reply.content = vec![pi_ai::providers::faux::faux_text(text)];
        manager
            .append_message(AgentMessage::Assistant(Box::new(reply)))
            .expect("save reply")
    };
    let mut manager = SessionManager::create(cwd, Some(cwd), None).expect("original session");
    let target = append_context_user(&mut manager, "first request");
    append_reply(&mut manager, "first reply");
    append_context_user(&mut manager, "second request");
    let old_leaf = append_reply(&mut manager, "second reply");
    let session_file = manager.get_session_file().expect("saved session file").clone();
    (session_file, target, old_leaf)
}

#[tokio::test]
async fn navigate_tree_with_placeholder_model_checks_entry_and_runs_hook_before_auth() {
    use pi_coding_agent::core::extensions::types::{
        HandlerError, LoadExtensionsResult, SessionBeforeTreeEvent, SessionBeforeTreeResult, SessionTreeSummary,
    };
    use pi_coding_agent::core::resource_loader::StaticResourceLoader;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry};

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let temp_path = temp_dir.path().to_str().expect("UTF-8 temp path");
    let cwd = JsString::from(temp_path);
    let auth = AuthStorage::in_memory(serde_json::Map::new());
    auth.set("anthropic", json!({"type": "api_key", "key": "fixture"}))
        .expect("save provider credentials");
    let model_registry = ModelRegistry::in_memory(auth.clone()).expect("model registry");
    let (session_file, target, old_leaf) = write_tree_summary_transcript(&cwd, &model_registry);
    auth.remove("anthropic").expect("remove saved key");

    let tree_hook_calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = Arc::clone(&tree_hook_calls);
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, temp_path, "/tmp/observe-tree", move |api| {
        api.on_session_before_tree(move |event: SessionBeforeTreeEvent, _| {
            hook_calls.fetch_add(1, Ordering::SeqCst);
            let result = event
                .preparation
                .custom_instructions
                .map(|summary| SessionBeforeTreeResult {
                    summary: Some(SessionTreeSummary {
                        summary,
                        details: None,
                        usage: None,
                    }),
                    ..Default::default()
                });
            Box::pin(async move { Ok(result) })
                as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        })
        .expect("register tree hook");
    })
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    });
    let session = create_agent_session(CreateAgentSessionOptions {
        agent_dir: Some(cwd.clone()),
        model_registry: Some(model_registry),
        resource_loader: Some(loader),
        session_manager: Some(SessionManager::open(&session_file, Some(&cwd), None).expect("reopen saved session")),
        control_db_path: Some(JsString::from(temp_dir.path().join("control.db").display().to_string())),
        ..Default::default()
    })
    .await
    .expect("restore session without credentials")
    .session;
    assert_eq!(session.model().id, "unknown");

    let summarize = NavigateTreeOptions {
        summarize: Some(true),
        ..Default::default()
    };
    let current_leaf = session
        .navigate_tree(&old_leaf, summarize.clone())
        .await
        .expect("current-leaf no-op");
    assert!(!current_leaf.cancelled);
    let missing = session
        .navigate_tree(&"missing-id".into(), summarize.clone())
        .await
        .expect_err("missing target entry");
    assert_eq!(missing.message(), "Entry missing-id not found");
    assert_eq!(tree_hook_calls.load(Ordering::SeqCst), 0);

    let error = session
        .navigate_tree(&target, summarize.clone())
        .await
        .expect_err("built-in summary requires auth");
    let expected = pi_coding_agent::core::auth_guidance::format_no_api_key_found_message("unknown").unwrap();
    assert_eq!(error.message(), &expected);
    assert_eq!(tree_hook_calls.load(Ordering::SeqCst), 1);
    assert_eq!(session.session_manager().get_leaf_id(), Some(&old_leaf));

    let navigation = session
        .navigate_tree(
            &target,
            NavigateTreeOptions {
                custom_instructions: Some("Summary from the extension".into()),
                ..summarize
            },
        )
        .await
        .expect("extension summary does not require model auth");
    let Some(SessionEntry::Known(KnownSessionEntry::BranchSummary(summary))) = navigation.summary_entry else {
        panic!("expected the extension's branch summary");
    };
    assert_eq!(summary.summary, "Summary from the extension");
    assert_eq!(summary.from_hook, Some(true));
    assert_eq!(session.session_manager().get_leaf_id(), Some(&summary.id));
    session.dispose();
}

#[tokio::test]
async fn navigate_tree_reports_abort_during_before_tree_and_keeps_branch_unchanged() {
    use pi_coding_agent::core::extensions::ExtensionFactory;
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult, SessionTreeSummary};

    let handler_started = Arc::new(tokio::sync::Notify::new());
    let release_handler = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&handler_started);
    let release = Arc::clone(&release_handler);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let registered = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(Some(SessionBeforeTreeResult {
                    summary: Some(SessionTreeSummary {
                        summary: "Late extension summary".into(),
                        details: None,
                        usage: None,
                    }),
                    ..Default::default()
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (target_id, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    let initial_entries = fixture.session.session_manager().get_entries().len();
    let session = fixture.session.clone();
    let navigation = tokio::spawn(async move {
        session
            .navigate_tree(
                &target_id,
                NavigateTreeOptions {
                    summarize: Some(true),
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), handler_started.notified())
        .await
        .expect("session_before_tree handler started");

    fixture.session.abort_branch_summary();
    release_handler.notify_one();
    let result = navigation
        .await
        .expect("navigation task")
        .expect("cancellation is a result");

    assert!(result.cancelled);
    assert_eq!(result.aborted, Some(true));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_leaf_id(), Some(&original_leaf));
    assert_eq!(manager.get_entries().len(), initial_entries);
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 0);
    drop(manager);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_reports_abort_during_a_side_effect_only_before_tree_hook() {
    use pi_coding_agent::core::extensions::ExtensionFactory;
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult};

    let handler_started = Arc::new(tokio::sync::Notify::new());
    let release_handler = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&handler_started);
    let release = Arc::clone(&release_handler);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let registered = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (target_id, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    let initial_entries = fixture.session.session_manager().get_entries().len();
    let session = fixture.session.clone();
    let navigation =
        tokio::spawn(async move { session.navigate_tree(&target_id, NavigateTreeOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), handler_started.notified())
        .await
        .expect("session_before_tree handler started");

    fixture.session.abort_branch_summary();
    release_handler.notify_one();
    let result = navigation
        .await
        .expect("navigation task")
        .expect("cancellation is a result");

    assert!(result.cancelled);
    assert_eq!(result.aborted, Some(true));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_leaf_id(), Some(&original_leaf));
    assert_eq!(manager.get_entries().len(), initial_entries);
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 0);
    drop(manager);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_current_leaf_is_noop_during_streaming_like_frozen() {
    let fixture = fixture().await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (start_provider, release_provider) = (Arc::clone(&started), Arc::clone(&release));
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let (started, release) = (Arc::clone(&start_provider), Arc::clone(&release_provider));
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(faux_assistant_message("answer", Default::default()))
                })
            },
        ))]);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("first request", PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("provider started");
    let target = fixture
        .session
        .session_manager()
        .get_leaf_id()
        .expect("current leaf")
        .clone();
    let result = fixture
        .session
        .navigate_tree(&target, NavigateTreeOptions::default())
        .await;
    let leaf_after_navigation = fixture.session.session_manager().get_leaf_id().cloned();
    let actual = match result {
        Ok(result) => json!({"cancelled": result.cancelled}),
        Err(error) => json!({"error": error.message()}),
    };
    release.notify_one();
    fixture.session.abort().await.expect("abort");
    prompt.await.expect("prompt task").expect("prompt result");
    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({
        "operation": "navigation-streaming", "dir": fixture._temp_dir.path().join("oracle").display().to_string()
    }));
    assert_eq!(
        expected,
        json!({
            "ok": true,
            "value": {"error": "Wait for the current response to finish before navigating the session tree."}
        })
    );
    assert_eq!(actual, expected["value"]);
    assert_eq!(leaf_after_navigation.as_ref(), Some(&target));
}

#[tokio::test]
async fn persists_completed_thinking_before_streaming_queued_steering() {
    use pi_ai::types::{AssistantContent, AssistantMessageEvent, StopReason, TextContent};
    use pi_ai::types::{Message, ThinkingContent};
    use tokio::sync::Notify;

    let fixture = fixture().await;
    let thinking_started = Arc::new(Notify::new());
    let thinking_started_listener = Arc::clone(&thinking_started);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Message(message) = event
            && let pi_agent_core::agent::types::AgentEvent::MessageUpdate {
                assistant_message_event,
                ..
            } = &message.event
            && matches!(
                assistant_message_event.as_ref(),
                AssistantMessageEvent::ThinkingStart { .. }
            )
        {
            thinking_started_listener.notify_one();
        }
    }));

    let requests = Arc::new(std::sync::Mutex::new(Vec::<(
        Context,
        Option<pi_js_compat::abort::AbortSignal>,
    )>::new()));
    let requests_capture = Arc::clone(&requests);
    let release_thinking = Arc::new(Notify::new());
    let release_stream = Arc::clone(&release_thinking);
    install_thinking_steering_stream(&fixture, requests_capture, release_stream);

    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move { prompt_session.prompt("First message", PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), thinking_started.notified())
        .await
        .expect("thinking block started");
    let first_signal = requests.lock().unwrap()[0].1.clone().expect("provider signal");
    fixture
        .session
        .steer("Steering message", Some(&[]))
        .await
        .expect("queue steering message");
    assert!(!first_signal.aborted());
    assert_eq!(requests.lock().unwrap().len(), 1);

    release_thinking.notify_one();
    prompt.await.expect("prompt task").expect("prompt succeeds");

    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let Message::Assistant(interrupted) = &requests[1].0.messages[1] else {
        panic!("second request must include the interrupted assistant message");
    };
    let mut signed = ThinkingContent::new("Plan A");
    signed.thinking_signature = Some("sig-a".to_owned());
    assert_eq!(interrupted.stop_reason, StopReason::Stop);
    assert_eq!(
        interrupted.content,
        vec![
            AssistantContent::Thinking(signed),
            AssistantContent::Text(TextContent::new(pi_agent_core::agent::STEERING_INTERRUPTION_NOTE)),
        ]
    );
    assert_eq!(
        serde_json::to_value(&requests[1].0.messages[2]).expect("steering request message")["content"][0]["text"],
        "Steering message"
    );

    let entries = fixture.session.session_manager().get_entries();
    let messages = entries
        .iter()
        .filter_map(|entry| entry.as_message())
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages[..4]
            .iter()
            .map(|entry| entry.message.role())
            .collect::<Vec<_>>(),
        ["user", "assistant", "user", "assistant"]
    );
    assert!(matches!(messages[4].message.as_ref(), AgentMessage::ToolResult(_)));
    let AgentMessage::Assistant(persisted_interruption) = messages[1].message.as_ref() else {
        panic!("stored second entry must be the interrupted assistant message");
    };
    assert_eq!(persisted_interruption.content, interrupted.content);
    assert_eq!(
        serde_json::to_value(messages[2].message.as_ref()).expect("stored steering message")["content"][0]["text"],
        "Steering message"
    );
    fixture.session.dispose();
}

type ThinkingStreamRequests = Arc<std::sync::Mutex<Vec<(Context, Option<pi_js_compat::abort::AbortSignal>)>>>;

fn install_thinking_steering_stream(
    fixture: &Fixture,
    requests_capture: ThinkingStreamRequests,
    release_stream: Arc<tokio::sync::Notify>,
) {
    use pi_ai::types::{
        AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason, TextContent, ThinkingContent,
    };

    let model = fixture.session.model();
    let api = model.api.clone();
    let provider = model.provider.clone();
    let model_id = model.id.clone();
    let stream_fn: pi_agent_core::agent::types::StreamFn = Arc::new(move |_model, context, options| {
        let call = {
            let mut requests = requests_capture.lock().unwrap();
            requests.push((context, options.stream.request.signal.clone()));
            requests.len()
        };
        let (api, provider, model_id) = (api.clone(), provider.clone(), model_id.clone());
        let release_thinking = Arc::clone(&release_stream);
        Box::pin(async move {
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            if call == 1 {
                tokio::spawn(async move {
                    sender.push(AssistantMessageEvent::Start {
                        partial: AssistantMessage::empty(api.clone(), provider.clone(), model_id.clone(), 0.0),
                    });
                    let mut open = AssistantMessage::empty(api.clone(), provider.clone(), model_id.clone(), 0.0);
                    open.content = vec![AssistantContent::Thinking(ThinkingContent::new("Plan A"))];
                    sender.push(AssistantMessageEvent::ThinkingStart {
                        content_index: 0,
                        partial: open.clone(),
                    });
                    sender.push(AssistantMessageEvent::ThinkingDelta {
                        content_index: 0,
                        delta: "Plan A".into(),
                        partial: open,
                    });
                    release_thinking.notified().await;

                    let mut signed = ThinkingContent::new("Plan A");
                    signed.thinking_signature = Some("sig-a".to_owned());
                    let mut closed = AssistantMessage::empty(api, provider, model_id, 0.0);
                    closed.content = vec![AssistantContent::Thinking(signed)];
                    sender.push(AssistantMessageEvent::ThinkingEnd {
                        content_index: 0,
                        content: "Plan A".into(),
                        partial: closed.clone(),
                    });
                    sender.push(AssistantMessageEvent::TextStart {
                        content_index: 1,
                        partial: closed,
                    });
                });
            } else {
                let mut response = AssistantMessage::empty(api, provider, model_id, 0.0);
                response.content = vec![
                    AssistantContent::Text(TextContent::new("Steered")),
                    pi_ai::providers::faux::faux_tool_call(
                        "end_turn",
                        pi_js_compat::js_json::JsObject::from_iter([(
                            "reason".into(),
                            pi_js_compat::js_json::JsValue::String("done".into()),
                        )]),
                        Some("finish-thinking-steer".to_owned()),
                    ),
                ];
                response.stop_reason = StopReason::ToolUse;
                sender.push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: response,
                });
            }
            Ok(stream)
        })
    });
    fixture.session.agent().set_stream_fn(stream_fn);
}

fn append_context_user(manager: &mut SessionManager, text: impl Into<JsString>) -> JsString {
    manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(text.into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("user message")
}

fn append_context_assistant(manager: &mut SessionManager, text: &str, input_tokens: f64) -> JsString {
    let mut message = faux_assistant_message(text, Default::default());
    message.usage.input = input_tokens;
    message.usage.total_tokens = input_tokens;
    manager
        .append_message(AgentMessage::Assistant(Box::new(message)))
        .expect("assistant message")
}

fn append_tree_navigation_history(session: &AgentSession) -> (JsString, JsString, JsString) {
    let mut manager = session.session_manager();
    let first_user_id = manager
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("first user".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("first user");
    let first_assistant_id = manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "first assistant",
            Default::default(),
        ))))
        .expect("first assistant");
    manager
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("second user".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .expect("second user");
    let original_leaf_id = manager
        .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "second assistant",
            Default::default(),
        ))))
        .expect("second assistant");
    let messages = manager.build_session_context().messages;
    drop(manager);
    session.agent().set_messages(messages);
    (first_user_id, first_assistant_id, original_leaf_id)
}

#[tokio::test]
async fn context_usage_after_compaction_estimates_messages_until_fresh_usage() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "response before compaction", 180_000.0);
        let kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "latest pre-compaction response", 195_000.0);
        manager
            .append_compaction(&"summary".into(), &kept_user, 195_000.0, Default::default())
            .expect("compaction entry");
        append_context_user(&mut manager, "x".repeat(6_000));
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    let expected = fixture
        .session
        .messages()
        .iter()
        .map(pi_agent_core::harness::compaction::estimate_tokens)
        .sum::<f64>();
    let usage = fixture.session.get_context_usage().expect("context usage");

    assert_eq!(usage.tokens, expected);
    assert!(
        usage.tokens < 10_000.0,
        "stale pre-compaction usage was reused: {}",
        usage.tokens
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn context_usage_uses_post_compaction_usage_and_skips_zero_usage_tail() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "response before compaction", 180_000.0);
        let kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "latest pre-compaction response", 195_000.0);
        manager
            .append_compaction(&"summary".into(), &kept_user, 195_000.0, Default::default())
            .expect("compaction entry");
        append_context_user(&mut manager, "third");
        append_context_assistant(&mut manager, "post-compaction response", 25_000.0);
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    assert_eq!(
        fixture.session.get_context_usage().expect("context usage").tokens,
        25_000.0
    );
    {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "continue");
        append_context_assistant(&mut manager, "zero-usage response", 0.0);
        let messages = manager.build_session_context().messages;
        drop(manager);
        fixture.session.agent().set_messages(messages);
    }
    let usage = fixture.session.get_context_usage().expect("context usage");
    assert!(
        usage.tokens > 25_000.0,
        "post-compaction usage anchor was lost: {}",
        usage.tokens
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn context_usage_ignores_preceding_compaction_and_failed_post_compaction_replies() {
    let fixture = fixture().await;
    let messages = {
        let mut manager = fixture.session.session_manager();
        append_context_user(&mut manager, "first");
        append_context_assistant(&mut manager, "first response", 180_000.0);
        let first_kept_user = append_context_user(&mut manager, "second");
        append_context_assistant(&mut manager, "second response", 195_000.0);
        manager
            .append_compaction(&"first summary".into(), &first_kept_user, 195_000.0, Default::default())
            .expect("first compaction entry");

        let latest_kept_user = append_context_user(&mut manager, "third");
        append_context_assistant(&mut manager, "response before latest compaction", 25_000.0);
        manager
            .append_compaction(
                &"latest summary".into(),
                &latest_kept_user,
                25_000.0,
                Default::default(),
            )
            .expect("latest compaction entry");
        append_context_user(&mut manager, "after latest compaction");
        for (text, stop_reason) in [
            ("aborted response", pi_ai::types::StopReason::Aborted),
            ("errored response", pi_ai::types::StopReason::Error),
        ] {
            let mut assistant = faux_assistant_message(text, Default::default());
            assistant.stop_reason = stop_reason;
            assistant.usage.input = 40_000.0;
            assistant.usage.total_tokens = 40_000.0;
            manager
                .append_message(AgentMessage::Assistant(Box::new(assistant)))
                .expect("failed assistant message");
        }
        manager.build_session_context().messages
    };
    fixture.session.agent().set_messages(messages);

    let expected = fixture
        .session
        .messages()
        .iter()
        .map(pi_agent_core::harness::compaction::estimate_tokens)
        .sum::<f64>();
    let usage = fixture.session.get_context_usage().expect("context usage");

    assert_eq!(usage.tokens, expected);
    assert!(usage.tokens < 10_000.0, "stale usage was reused: {}", usage.tokens);
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_rejects_during_manual_compaction() {
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeCompactResult};

    let compaction_started = Arc::new(tokio::sync::Notify::new());
    let compaction_released = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&compaction_started);
    let released = Arc::clone(&compaction_released);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let started = Arc::clone(&started);
        let released = Arc::clone(&released);
        let registration = api.on_session_before_compact(move |_event, _context| {
            let started = Arc::clone(&started);
            let released = Arc::clone(&released);
            Box::pin(async move {
                started.notify_one();
                released.notified().await;
                Ok(None)
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeCompactResult>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"enabled":true,"keepRecentMessages":1}}),
    )
    .await;
    let (navigation_target, _, original_leaf) = append_tree_navigation_history(&fixture.session);
    fixture.faux.set_responses(vec![
        faux_assistant_message("history summary", Default::default()).into(),
        faux_assistant_message("turn prefix summary", Default::default()).into(),
    ]);

    let session = fixture.session.clone();
    let compaction = tokio::spawn(async move { session.compact(None).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), compaction_started.notified())
        .await
        .expect("manual compaction reaches preflight");

    let error = fixture
        .session
        .navigate_tree(&navigation_target, NavigateTreeOptions::default())
        .await
        .expect_err("navigation must not change the active branch during compaction");
    assert_eq!(
        error.message(),
        "Wait for the current compaction or tree navigation to finish before navigating the session tree."
    );
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));

    compaction_released.notify_one();
    compaction.await.expect("compaction task").expect("compaction succeeds");
    let entries = fixture.session.session_manager().get_entries();
    let compaction_entry = entries.last().expect("saved compaction");
    assert_eq!(compaction_entry.entry_type(), "compaction");
    assert_eq!(compaction_entry.parent_id(), Some(&original_leaf));
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_rejects_overlap_and_holds_the_turn_start_lock_for_prompts() {
    use pi_coding_agent::core::extensions::types::{HandlerError, SessionBeforeTreeResult};

    let navigation_started = Arc::new(tokio::sync::Notify::new());
    let navigation_released = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&navigation_started);
    let released = Arc::clone(&navigation_released);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let started = Arc::clone(&started);
        let released = Arc::clone(&released);
        let registration = api.on_session_before_tree(move |_event, _context| {
            let started = Arc::clone(&started);
            let released = Arc::clone(&released);
            Box::pin(async move {
                started.notify_one();
                released.notified().await;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<SessionBeforeTreeResult>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (second_target, first_target, original_leaf) = append_tree_navigation_history(&fixture.session);
    let session = fixture.session.clone();
    let target = first_target.clone();
    let first_navigation =
        tokio::spawn(async move { session.navigate_tree(&target, NavigateTreeOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), navigation_started.notified())
        .await
        .expect("first navigation reaches its extension hook");

    let error = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        fixture
            .session
            .navigate_tree(&second_target, NavigateTreeOptions::default()),
    )
    .await
    .expect("overlapping navigation must be rejected promptly")
    .expect_err("overlapping navigation must be rejected");
    assert_eq!(
        error.message(),
        "Wait for the current compaction or tree navigation to finish before navigating the session tree."
    );
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));

    fixture
        .faux
        .set_responses(vec![completed_text_response("after navigation")]);
    let prompt_started = Arc::new(tokio::sync::Notify::new());
    let prompt_started_capture = Arc::clone(&prompt_started);
    let prompt_session = fixture.session.clone();
    let prompt = tokio::spawn(async move {
        prompt_session
            .prompt(
                "prompt during navigation",
                PromptOptions {
                    preflight_result: Some(Arc::new(move |accepted| {
                        if accepted {
                            prompt_started_capture.notify_one();
                        }
                    })),
                    ..Default::default()
                },
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), prompt_started.notified())
            .await
            .is_err(),
        "prompt preflight must wait for the selected leaf"
    );

    navigation_released.notify_one();
    first_navigation
        .await
        .expect("navigation task")
        .expect("first navigation succeeds");
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt_started.notified())
        .await
        .expect("prompt starts after the leaf is installed");
    prompt.await.expect("prompt task").expect("prompt succeeds");

    let branch = fixture.session.session_manager().get_branch(None);
    let branch_ids = branch
        .iter()
        .filter_map(|entry| entry.id().cloned())
        .collect::<Vec<_>>();
    assert!(branch_ids.contains(&first_target));
    assert!(!branch_ids.contains(&original_leaf));
    fixture.session.dispose();
}

/// Frozen clears the branch-summary controller before `session_tree`, so a handler can navigate again.
#[tokio::test]
async fn session_tree_handler_can_start_another_navigation() {
    use pi_coding_agent::core::extensions::types::HandlerError;

    let session_slot: Arc<std::sync::OnceLock<(AgentSession, JsString)>> = Arc::new(std::sync::OnceLock::new());
    let nested: Arc<std::sync::Mutex<Vec<Result<(), String>>>> = Arc::default();
    let slot = Arc::clone(&session_slot);
    let results = Arc::clone(&nested);
    let factory = Arc::new(move |api: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let slot = Arc::clone(&slot);
        let results = Arc::clone(&results);
        let registration = api.on_session_tree(move |_event, _context| {
            let slot = Arc::clone(&slot);
            let results = Arc::clone(&results);
            Box::pin(async move {
                if !results.lock().unwrap().is_empty() {
                    return Ok(None);
                }
                results.lock().unwrap().push(Ok(()));
                let (session, target) = slot.get().expect("session registered").clone();
                let outcome = session
                    .navigate_tree(&target, NavigateTreeOptions::default())
                    .await
                    .map(|_| ())
                    .map_err(|error| error.message().to_utf8_lossy());
                results.lock().unwrap()[0] = outcome;
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        });
        Box::pin(async move { registration.map_err(HandlerError::new) })
            as pi_ai::request::BoxFuture<'static, Result<(), HandlerError>>
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let (_first_user, first_target, original_leaf) = append_tree_navigation_history(&fixture.session);
    let _ = session_slot.set((fixture.session.clone(), original_leaf.clone()));

    fixture
        .session
        .navigate_tree(&first_target, NavigateTreeOptions::default())
        .await
        .expect("first navigation");

    assert_eq!(*nested.lock().unwrap(), vec![Ok(())]);
    assert_eq!(fixture.session.session_manager().get_leaf_id(), Some(&original_leaf));
    fixture.session.dispose();
}

#[tokio::test]
async fn navigate_tree_moves_leaf_and_returns_editor_text() {
    let fixture = fixture().await;
    // Frozen agent-loop.ts:308 continues until end_turn; keep this fixture to one complete turn.
    fixture.faux.set_responses(vec![completed_text_response("hello")]);
    fixture
        .session
        .prompt("first", PromptOptions::default())
        .await
        .expect("prompt");
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(
        entries.len(),
        4,
        "restriction context + user + assistant + end_turn result"
    );
    assert_eq!(entries[0].parent_id(), None);
    for (index, role) in [(1, "user"), (2, "assistant"), (3, "toolResult")] {
        let known = entries[index].known().expect("known message");
        let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(message) = known.as_ref() else {
            panic!("expected message at index {index}");
        };
        assert_eq!(message.message.role(), role);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }
    assert_restriction_context(&entries[0], "first");
    let user_entry = entries[1].known().expect("known user entry");
    let pi_coding_agent::core::session_manager::KnownSessionEntry::Message(user) = user_entry.as_ref() else {
        panic!("expected user message after restriction context");
    };
    assert_eq!(user.message.role(), "user");
    assert_eq!(entries[1].parent_id(), entries[0].id());
    let user_entry_id = entries[1].id().expect("user entry id").to_owned();
    let result = fixture
        .session
        .navigate_tree(&user_entry_id, NavigateTreeOptions::default())
        .await
        .expect("navigate");
    assert!(!result.cancelled);
    assert_eq!(result.editor_text.as_ref(), Some(&JsString::from("first")));
    // Frozen :6129-6132 branches to the user's parent, which is the restriction context.
    assert_eq!(fixture.session.session_manager().get_leaf_id(), entries[0].id());
    assert!(fixture.session.messages().is_empty());
}

#[tokio::test]
async fn navigate_tree_summarizes_the_abandoned_branch_and_attaches_the_summary() {
    use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry};

    let fixture = fixture().await;
    // Frozen agent-loop.ts:308 continues until end_turn; give each prompt its own completed turn.
    fixture
        .faux
        .set_responses(vec![completed_text_response("hello"), completed_text_response("hi")]);
    fixture
        .session
        .prompt("first", PromptOptions::default())
        .await
        .expect("first prompt");
    fixture
        .session
        .prompt("second", PromptOptions::default())
        .await
        .expect("second prompt");
    let entries = fixture.session.session_manager().get_entries();
    assert_eq!(
        entries.len(),
        8,
        "two restriction contexts and two user/assistant/end_turn triples"
    );
    assert_eq!(entries[0].parent_id(), None);
    assert_restriction_context(&entries[0], "first");
    assert_restriction_context(&entries[4], "second");
    for (index, role) in [
        (1, "user"),
        (2, "assistant"),
        (3, "toolResult"),
        (5, "user"),
        (6, "assistant"),
        (7, "toolResult"),
    ] {
        let known = entries[index].known().expect("known message");
        let KnownSessionEntry::Message(message) = known.as_ref() else {
            panic!("expected message at index {index}");
        };
        assert_eq!(message.message.role(), role);
    }
    for pair in entries.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }
    let first_user_entry = entries[1].id().expect("first user entry").to_owned();
    let abandoned_leaf_id = fixture
        .session
        .session_manager()
        .get_leaf_id()
        .expect("abandoned branch leaf")
        .to_owned();

    fixture.faux.set_responses(vec![
        faux_assistant_message("BRANCH SUMMARY", FauxAssistantMessageOptions::default()).into(),
    ]);
    let result = fixture
        .session
        .navigate_tree(
            &first_user_entry,
            NavigateTreeOptions {
                summarize: Some(true),
                label: Some(JsString::from("abandoned")),
                ..Default::default()
            },
        )
        .await
        .expect("navigate with summary");
    assert!(!result.cancelled);
    assert_eq!(result.editor_text.as_ref(), Some(&JsString::from("first")));
    let summary_entry = result.summary_entry.expect("branch summary entry");
    let SessionEntry::Known(KnownSessionEntry::BranchSummary(summary)) = &summary_entry else {
        panic!("expected a branch summary entry");
    };
    assert!(summary.summary.contains("BRANCH SUMMARY"));
    // Frozen :6129-6132,6154-6158 attaches the summary at the target user's parent.
    assert_eq!(summary.parent_id.as_ref(), entries[0].id());
    // Frozen `branchWithSummary` records the pre-navigation leaf in `fromId`.
    assert_eq!(summary.from_id, abandoned_leaf_id);
    assert_eq!(summary.from_hook, Some(false));
    let manager = fixture.session.session_manager();
    assert_eq!(manager.get_label(&summary.id), Some(&JsString::from("abandoned")));
    let leaf = manager.get_leaf_entry().expect("label entry leaf");
    assert_eq!(leaf.entry_type(), "label");
    assert_eq!(leaf.id(), manager.get_leaf_id());
    assert_eq!(
        fixture.session.messages().len(),
        1,
        "context is the summary at the root"
    );
}

struct EchoTool;

impl pi_agent_core::agent::types::AgentTool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Echo text".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type": "object", "properties": {"text": {"type": "string"}}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "echo".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        Box::pin(async move {
            let text = params
                .get("text")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default();
            Ok(pi_agent_core::agent::types::AgentToolResult::text(text))
        })
    }
}

fn running_agent(id: &str) -> pi_coding_agent::core::multi_agent_store::AgentSnapshot {
    use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentPermission, AgentSnapshot};
    AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: JsString::from(id.to_owned()),
        parent_id: None,
        display_name: JsString::from("Child"),
        agent_type: "worker".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: JsString::from("2026-06-21T00:00:00.000Z"),
        updated_at: JsString::from("2026-06-21T00:00:00.000Z"),
        cwd: JsString::from("/repo"),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    }
}

#[tokio::test]
async fn publishes_multi_agent_activity_across_agent_and_tool_events() {
    use pi_coding_agent::core::multi_agent_store::{AgentCurrentActivity, MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-21T00:00:00.000Z".into()))),
    }));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    let activities = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&activities);
    let _subscription = store.subscribe_agent_updates(move |_previous, current| {
        recorded.lock().unwrap().push(current.current_activity.clone());
        Ok(())
    });

    let fixture = fixture_with_multi_agent(
        Default::default(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            multi_agent: Some((Arc::clone(&store), "child-agent".to_owned())),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("working"),
                pi_ai::providers::faux::faux_tool_call(
                    "echo",
                    (json!({"text": "hi", "query": " inspect\n  files "})
                        .as_object()
                        .cloned()
                        .expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                    Some("call-1".to_owned()),
                ),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    let activities = activities.lock().unwrap().clone();
    assert!(
        activities.iter().any(|activity| matches!(activity,
            Some(AgentCurrentActivity::Tool { detail: Some(detail), .. }) if detail == "inspect files"
        )),
        "tool arguments must be summarized in published activity: {activities:?}"
    );
    assert!(
        matches!(activities.first(), Some(Some(AgentCurrentActivity::Thinking { .. }))),
        "agent_start publishes thinking: {activities:?}"
    );
    assert!(
        activities.iter().any(|activity| matches!(
            activity,
            Some(AgentCurrentActivity::Tool { tool_name, .. }) if tool_name == "echo"
        )),
        "tool activity must be published: {activities:?}"
    );
    assert_eq!(activities.last(), Some(&None), "agent_end clears activity");
}

#[tokio::test]
async fn binds_extension_relocation_handlers_on_the_session() {
    let fixture = fixture().await;
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let relocate = Arc::new(move |cwd: &JsString| {
        recorded
            .lock()
            .unwrap()
            .push(format!("relocate:{}", encode_node_utf8(cwd)));
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let recorded = Arc::clone(&calls);
    let prepare = Arc::new(move |cwd: &JsString| {
        recorded
            .lock()
            .unwrap()
            .push(format!("prepare:{}", encode_node_utf8(cwd)));
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let recorded = Arc::clone(&calls);
    let activate = Arc::new(move || {
        recorded.lock().unwrap().push("activate".to_owned());
        Box::pin(async { Ok(()) })
            as pi_ai::request::BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    fixture
        .session
        .bind_session_runtime_relocation(relocate, prepare, activate);

    let runner = fixture.session.extension_runner();
    runner
        .create_context()
        .relocate_after_tool_result("call-1", &JsString::from("/next"))
        .expect("schedule relocation")
        .unwrap();
    runner
        .deliver_tool_result_relocation("call-1")
        .await
        .expect("deliver relocation");
    assert!(runner.has_prepared_tool_result_relocation());
    assert_eq!(calls.lock().unwrap().as_slice(), ["prepare:/next"]);
    runner
        .activate_tool_result_relocation()
        .await
        .expect("activate relocation");
    assert_eq!(calls.lock().unwrap().as_slice(), ["prepare:/next", "activate"]);
}

#[tokio::test]
async fn runtime_mailbox_delivery_prompts_the_session_and_removes_the_accepted_row() {
    let _signal_wake_guard = RUNTIME_MAILBOX_SIGNAL_TEST_LOCK.lock().await;
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message, list_runtime_mailbox_messages,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let session_file = fixture.session.session_file().expect("session file");
    let control_db_path = fixture.session.control_db_path().expect("control db");
    let session_id = fixture.session.session_id();
    let store_ref = RuntimeMailboxStoreRef {
        message_id: JsString::from("mailbox-1"),
        session_path: session_file,
    };
    let created_at = pi_coding_agent::utils::iso_time::now_iso_string();
    enqueue_stored_runtime_mailbox_message(
        &control_db_path,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient: RuntimeMailboxAddress {
                agent_id: None,
                session_id,
            },
            sender: RuntimeMailboxAddress {
                agent_id: Some(JsString::from("parent")),
                session_id: JsString::from("parent-session"),
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref,
            recipient_host: None,
            message: JsValue::from(json!({
                "id": "mailbox-1",
                "fromAgentId": "parent",
                "kind": "message",
                "status": "pending",
                "createdAt": created_at,
                "updatedAt": created_at,
                "body": "hello from parent",
            })),
            updated_at: None,
        },
    )
    .expect("enqueue mailbox message");
    fixture.faux.set_responses(vec![
        faux_assistant_message("ack", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture.session.model_registry().refresh().unwrap();

    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("drain coordination");

    let messages = fixture.session.messages();
    let user_text = messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::User(user) => Some(match &user.content {
                pi_ai::types::UserContent::Text(text) => text.clone(),
                pi_ai::types::UserContent::Blocks(blocks) => JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    }),
                    "",
                ),
            }),
            _ => None,
        })
        .expect("delivered mailbox prompt");
    let user_text_utf8 = encode_node_utf8(&user_text);
    assert!(user_text.contains("From:"), "{user_text_utf8}");
    assert!(user_text.contains("- session: parent-session"), "{user_text_utf8}");
    assert!(user_text.contains("hello from parent"), "{user_text_utf8}");

    let rows = list_runtime_mailbox_messages(&control_db_path).expect("mailbox rows");
    assert!(rows.is_empty(), "accepted mailbox row must be removed: {rows:?}");
}

#[tokio::test]
async fn shared_channel_delivery_formats_and_queues_messages_after_the_initial_cursor() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let control_db_path = fixture.session.control_db_path().expect("control db");
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    post_shared_channel_message(
        &control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: JsString::from("other-session"),
            },
            body: JsString::from("hello channel"),
        },
    )
    .expect("post channel message");
    fixture.faux.set_responses(vec![
        faux_assistant_message("channel ack", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("drain shared channel");

    let messages = fixture.session.messages();
    let custom = messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::Custom(object) => Some(object.clone()),
            _ => None,
        })
        .expect("shared channel custom message");
    assert_eq!(
        custom.get("customType").and_then(JsValue::as_string),
        Some(&JsString::from("shared_channel"))
    );
    let content = custom
        .get("content")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let content_utf8 = encode_node_utf8(&content);
    assert!(content.contains("From shared channel:"), "{content_utf8}");
    assert!(content.contains("- session: other-session"), "{content_utf8}");
    assert!(content.contains("hello channel"), "{content_utf8}");
    assert_eq!(custom.get("display").and_then(JsValue::as_bool), Some(true));
}

#[tokio::test]
async fn idle_shared_channel_delivery_advances_the_cursor_once_its_turn_is_accepted() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message, read_shared_channel_cursor,
    };

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::<Arc<dyn pi_agent_core::agent::types::AgentTool>>::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let control_db_path = fixture.session.control_db_path().expect("control db");
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    let post_id = post_shared_channel_message(
        &control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: JsString::from("other-session"),
            },
            body: JsString::from("hello channel"),
        },
    )
    .expect("post channel message");
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (stream_gate, stream_entered) = (Arc::clone(&gate), Arc::clone(&entered));
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let gate = Arc::clone(&stream_gate);
                let entered = Arc::clone(&stream_entered);
                Box::pin(async move {
                    entered.notify_one();
                    gate.notified().await;
                    Ok(visible_retry_completion_response())
                })
            },
        ))]);
    let session = fixture.session.clone();
    let drain = tokio::spawn(async move { session.drain_runtime_coordination().await });
    entered.notified().await;

    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: fixture.session.session_id(),
    };
    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(post_id),
        "the accepted delivery advances the cursor before its turn finishes"
    );
    gate.notify_one();
    drain.await.unwrap().expect("drain shared channel");
}

#[tokio::test]
async fn overlapping_shared_channel_drain_rechecks_after_the_active_delivery() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, post_shared_channel_message, read_shared_channel_cursor,
    };
    use tokio::sync::Notify;

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let control_db_path = fixture.session.control_db_path().expect("control db");
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: fixture.session.session_id(),
    };
    fixture.session.model_registry().refresh().unwrap();
    fixture
        .session
        .drain_runtime_coordination()
        .await
        .expect("initialize cursor");
    let post = |body: &str| {
        post_shared_channel_message(
            &control_db_path,
            &PostSharedChannelMessageInput {
                sender: RuntimeMailboxAddress {
                    agent_id: None,
                    session_id: "release-session".into(),
                },
                body: body.into(),
            },
        )
        .expect("post channel message")
    };
    let first = post("Review the deployment plan");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (provider_entered, provider_release) = (Arc::clone(&entered), Arc::clone(&release));
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let (entered, release) = (Arc::clone(&provider_entered), Arc::clone(&provider_release));
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(visible_retry_completion_response())
            })
        })),
        completed_text_response("Deployment held"),
    ]);
    let session = fixture.session.clone();
    let drain = tokio::spawn(async move { session.drain_runtime_coordination().await });
    wait_for_idle_test_event(&entered).await;

    let second = post("Hold the deployment until approval");
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, fixture.session.drain_runtime_coordination())
        .await
        .expect("overlapping drain returns without waiting for the active turn")
        .expect("overlapping drain succeeds");
    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(first)
    );
    release.notify_one();
    tokio::time::timeout(WAIT_FOR_IDLE_TEST_TIMEOUT, drain)
        .await
        .expect("active drain finishes")
        .unwrap()
        .unwrap();

    assert_eq!(
        read_shared_channel_cursor(&control_db_path, &recipient).unwrap(),
        Some(second),
        "the active drain must deliver the new post without another poll"
    );
    assert_eq!(
        fixture.session.get_last_assistant_text(),
        Some("Deployment held".into())
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn cycle_model_matches_frozen_for_unregistered_scope_and_changed_metadata() {
    use pi_coding_agent::core::model_resolver::ScopedModel;

    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    for scopes in [
        vec![("faux-1", "Faux Model"), ("removed-from-catalog", "Saved Model")],
        vec![("other", "Other"), ("faux-1", "Updated Display Name")],
    ] {
        let fixture = fixture().await;
        let expected = oracle.request(&json!({
            "operation": "cycle-models",
            "dir": fixture._temp_dir.path().join("oracle").display().to_string(),
            "scopes": scopes.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            "directions": ["forward", "backward"],
        }));
        assert_eq!(expected["ok"], true, "oracle: {expected}");
        let model = fixture.session.model();
        fixture.session.set_scoped_models(
            scopes
                .into_iter()
                .map(|(id, name)| {
                    let mut model = model.clone();
                    model.id = id.to_owned();
                    model.name = name.into();
                    ScopedModel {
                        model,
                        thinking_level: Some(ThinkingLevel::High),
                    }
                })
                .collect(),
        );
        let mut actual = Vec::new();
        for direction in [CycleDirection::Forward, CycleDirection::Backward] {
            let result = fixture.session.cycle_model(direction).await.expect("cycle");
            actual.push(result.map(|result| {
                json!({
                    "id": result.model.id,
                    "name": result.model.name,
                    "thinkingLevel": result.thinking_level.as_str(),
                    "isScoped": result.is_scoped,
                })
            }));
        }
        assert_eq!(json!(actual), expected["value"]);
    }
}

#[tokio::test]
async fn cycle_model_from_outside_the_scope_selects_its_first_or_last_entry() {
    use pi_coding_agent::core::model_resolver::ScopedModel;

    // Frozen agent-session.ts _cycleScopedModel (07507161d): an active model outside the scope cycles onto it.
    let fixture = fixture().await;
    let registered = fixture.session.model();
    let mut outside = registered.clone();
    outside.id = "faux-2".to_owned();
    let scoped = |name: &str| {
        let mut model = registered.clone();
        model.name = name.into();
        ScopedModel {
            model,
            thinking_level: None,
        }
    };
    let cases = [
        (vec![scoped("Only")], CycleDirection::Forward, "Only"),
        (vec![scoped("Only")], CycleDirection::Backward, "Only"),
        (vec![scoped("First"), scoped("Last")], CycleDirection::Forward, "First"),
        (vec![scoped("First"), scoped("Last")], CycleDirection::Backward, "Last"),
    ];
    for (scope, direction, expected) in cases {
        fixture
            .session
            .set_model(outside.clone())
            .await
            .expect("set outside model");
        fixture.session.set_scoped_models(scope);
        let result = fixture.session.cycle_model(direction).await.expect("cycle");
        let result = result.expect("cycling from outside the scope selects a scoped model");
        assert_eq!(result.model.name, expected);
        assert!(result.is_scoped);
        assert_eq!(fixture.session.model().id, registered.id);
    }
}

#[tokio::test]
async fn codex_quota_exhaustion_does_not_select_other_accounts_like_frozen() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            faux_provider_id: Some("openai-codex".to_owned()),
            ..Default::default()
        },
    )
    .await;
    fixture.session.set_auto_retry_enabled(false);
    let model = fixture.session.model();
    for provider in ["openai-codex-gc", "openai-codex-team"] {
        fixture
            .session
            .model_registry()
            .register_provider(
                provider,
                pi_coding_agent::core::model_registry::ProviderConfigInput {
                    api: Some(model.api.clone()),
                    base_url: Some(model.base_url.clone()),
                    api_key: Some("faux-key".into()),
                    models: Some(vec![model.clone().into()]),
                    ..Default::default()
                },
            )
            .expect("fallback provider");
    }
    let providers = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requested = Arc::clone(&providers);
    fixture
        .session
        .agent()
        .set_stream_fn(Arc::new(move |model, context, options| {
            requested.lock().unwrap().push(model.provider.clone());
            let account = faux_provider(RegisterFauxProviderOptions {
                provider: Some(model.provider.clone()),
                api: Some(model.api.clone()),
                ..Default::default()
            });
            account.set_responses(vec![
                faux_assistant_message(
                    "",
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::StopReason::Error),
                        error_message: Some("usage limit".into()),
                        ..Default::default()
                    },
                )
                .into(),
            ]);
            let stream = account.provider.stream_simple(model, context, options);
            Box::pin(async move { stream.map_err(pi_agent_core::agent::AgentError::from) })
        }));
    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({
        "operation": "quota-fallback", "dir": fixture._temp_dir.path().join("oracle").display().to_string()
    }));
    assert_eq!(expected["ok"], true, "oracle: {expected}");
    assert_eq!(expected["value"]["requestedProviders"], json!(["openai-codex"]));
    fixture
        .session
        .prompt("quota test", PromptOptions::default())
        .await
        .expect("prompt");
    assert_eq!(
        json!({"requestedProviders": *providers.lock().unwrap(), "provider": fixture.session.model().provider}),
        expected["value"]
    );
}

#[tokio::test]
async fn idle_steer_returns_before_the_provider_turn_finishes() {
    let fixture = fixture().await;
    fixture
        .session
        .agent()
        .append_message(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::UserContent::Text("earlier request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (started_provider, release_provider) = (Arc::clone(&started), Arc::clone(&release));
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context, _options, _state, _model| {
                let (started, release) = (Arc::clone(&started_provider), Arc::clone(&release_provider));
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(faux_assistant_message("steered", Default::default()))
                })
            },
        ))]);
    let session = fixture.session.clone();
    let mut steer = tokio::spawn(async move { session.steer("idle steer", Some(&[])).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("provider started");
    let returned = tokio::time::timeout(std::time::Duration::from_millis(100), &mut steer).await;
    release.notify_one();
    if returned.is_err() {
        steer.await.expect("steer task").expect("steer result");
    }
    fixture.session.agent().wait_for_idle().await;
    let mut oracle = tools_oracle::TsOracle::spawn("agent-session-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({
        "operation": "idle-steer", "dir": fixture._temp_dir.path().join("oracle").display().to_string()
    }));
    assert_eq!(expected, json!({"ok": true, "value": true}));
    assert_eq!(
        returned.is_ok(),
        expected["value"].as_bool().expect("oracle result"),
        "steer must return without waiting for the provider response"
    );
}

#[tokio::test]
async fn cycle_model_without_narrow_scope_returns_none() {
    let fixture = fixture().await;
    assert_eq!(
        fixture
            .session
            .cycle_model(CycleDirection::Forward)
            .await
            .expect("cycle"),
        None
    );
}

#[tokio::test]
async fn execute_bash_records_streams_and_commits() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let updates = Arc::new(std::sync::Mutex::new(Vec::<JsString>::new()));
    let sink = Arc::clone(&updates);
    let committed = Arc::new(AtomicUsize::new(0));
    let committed_sink = Arc::clone(&committed);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::BashMessagesCommitted(_) = event {
            committed_sink.fetch_add(1, Ordering::SeqCst);
        }
    }));

    let result = fixture
        .session
        .execute_bash(
            &JsString::from("printf 'hello'"),
            Some(Arc::new(move |delta: &JsString| {
                sink.lock().unwrap().push(delta.clone());
                Ok(())
            })),
            ExecuteBashOptions::default(),
        )
        .await
        .expect("bash succeeds");

    assert!(result.output.contains("hello"), "output: {:?}", result.output);
    assert_eq!(result.exit_code, Some(0.0));
    assert!(!fixture.session.is_bash_running());
    assert!(!updates.lock().unwrap().is_empty());
    assert_eq!(committed.load(Ordering::SeqCst), 1);
    let messages = fixture.session.messages();
    assert_eq!(messages.last().expect("bash message").role(), "bashExecution");
}

#[tokio::test]
async fn record_bash_result_commits_immediately_without_message_end() {
    use pi_coding_agent::core::bash_executor::BashResult;

    let fixture = fixture().await;
    let message_end_roles = Arc::new(std::sync::Mutex::new(Vec::<JsString>::new()));
    let sink = Arc::clone(&message_end_roles);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::MessageEnd { message }) = event {
            sink.lock().unwrap().push(message.role());
        }
    }));

    fixture.session.record_bash_result(
        &JsString::from("echo hi"),
        &BashResult {
            output: JsString::from("hi"),
            exit_code: Some(0.0),
            cancelled: false,
            truncated: false,
            full_output_path: None,
        },
        None,
    );

    assert!(!fixture.session.has_pending_bash_messages());
    let messages = fixture.session.messages();
    assert_eq!(messages.last().expect("bash message").role(), "bashExecution");
    assert!(message_end_roles.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bash_exit_numbers_use_js_spelling_in_session_jsonl_and_rpc_bytes() {
    use pi_coding_agent::core::bash_executor::BashResult;
    use pi_coding_agent::modes::rpc::serialize_json_line;
    use pi_js_compat::js_json::{encode_node_utf8, stringify_lossless, to_value};

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    for (code, spelling) in [
        (0.0, "0"),
        (7.0, "7"),
        (-0.0, "0"),
        (1.5, "1.5"),
        (1e21, "1e+21"),
        (f64::NAN, "null"),
    ] {
        let result = BashResult {
            output: "payload".into(),
            exit_code: Some(code),
            cancelled: false,
            truncated: false,
            full_output_path: None,
        };
        let expected =
            format!("{{\"output\":\"payload\",\"exitCode\":{spelling},\"cancelled\":false,\"truncated\":false}}");
        let value = to_value(&result).unwrap();
        assert_eq!(stringify_lossless(&value), expected);
        assert_eq!(serialize_json_line(&value).unwrap(), expected.clone() + "\n");
        fixture.session.record_bash_result(&"probe".into(), &result, None);
        fixture.session.session_manager().persist_for_recovery().unwrap();
        let path = fixture.session.session_file().unwrap();
        let bytes = std::fs::read_to_string(encode_node_utf8(&path)).unwrap();
        let line = bytes.lines().last().unwrap();
        // Exact numeric token in the actual persisted message, not a parsed-value equality.
        let suffix = line.split_once("\"exitCode\":").expect("persisted bash code").1;
        assert_eq!(suffix.split(',').next().unwrap(), spelling, "{line}");
    }
}

struct BlockingBashOperations;

impl pi_coding_agent::core::tools::bash::BashOperations for BlockingBashOperations {
    fn exec<'a>(
        &'a self,
        _command: &'a JsString,
        _cwd: &'a JsString,
        options: pi_coding_agent::core::tools::bash::BashExecOptions,
    ) -> pi_ai::request::BoxFuture<
        'a,
        Result<
            pi_coding_agent::core::tools::bash::BashExecResult,
            pi_coding_agent::core::tools::bash::BashOperationError,
        >,
    > {
        Box::pin(async move {
            if let Some(signal) = options.signal {
                signal.wait().await;
            }
            Err(pi_coding_agent::core::tools::bash::BashOperationError::new("aborted"))
        })
    }
}

#[tokio::test]
async fn abort_bash_cancels_running_execution() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let operations = Arc::new(BlockingBashOperations);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move {
        session
            .execute_bash(
                &JsString::from("sleep"),
                None,
                ExecuteBashOptions {
                    operations: Some(operations),
                    ..Default::default()
                },
            )
            .await
            .expect("bash returns a cancelled result")
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(fixture.session.is_bash_running());
    fixture.session.abort_bash();
    let result = task.await.expect("bash task");
    assert!(result.cancelled);
    assert!(!fixture.session.is_bash_running());
}

#[tokio::test]
async fn abort_bash_still_cancels_a_long_command_after_an_overlapping_one_finishes() {
    use pi_coding_agent::core::agent_session::ExecuteBashOptions;

    let fixture = fixture().await;
    let session = fixture.session.clone();
    let long = tokio::spawn(async move {
        session
            .execute_bash(
                &JsString::from("sleep"),
                None,
                ExecuteBashOptions {
                    operations: Some(Arc::new(BlockingBashOperations)),
                    ..Default::default()
                },
            )
            .await
            .expect("bash returns a cancelled result")
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let short = fixture
        .session
        .execute_bash(&JsString::from("true"), None, ExecuteBashOptions::default())
        .await
        .expect("short bash");
    assert!(!short.cancelled);

    assert!(fixture.session.is_bash_running(), "the long command is still running");
    fixture.session.abort_bash();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), long)
        .await
        .expect("abort_bash reaches the long command")
        .expect("bash task");
    assert!(result.cancelled);
    assert!(!fixture.session.is_bash_running());
}

#[tokio::test]
async fn duplicate_turn_guard_marks_events_and_skips_persistence() {
    use pi_coding_agent::core::runtime_message_markers::RuntimeMessageMarker;

    let fixture = fixture().await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("same", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("same", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    let markers = Arc::new(std::sync::Mutex::new(
        Vec::<(String, Option<RuntimeMessageMarker>)>::new(),
    ));
    let sink = Arc::clone(&markers);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Message(message_event) = event {
            let name = match &message_event.event {
                pi_agent_core::agent::types::AgentEvent::MessageStart { .. } => "message_start",
                pi_agent_core::agent::types::AgentEvent::MessageEnd { .. } => "message_end",
                _ => return,
            };
            sink.lock()
                .unwrap()
                .push((name.to_owned(), message_event.runtime_message_marker));
        }
    }));

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    fixture.session.continue_run().await.expect("continue");

    let markers = markers.lock().unwrap().clone();
    assert!(
        markers.contains(&(
            "message_end".to_owned(),
            Some(RuntimeMessageMarker::DuplicateTurnAssistant)
        )),
        "markers: {markers:?}"
    );
    assert!(
        markers.contains(&(
            "message_start".to_owned(),
            Some(RuntimeMessageMarker::DuplicateTurnGuard)
        )),
        "markers: {markers:?}"
    );
    let entries = fixture.session.session_manager().get_entries();
    let guard_persisted = entries.iter().any(|entry| {
        entry.as_message().is_some_and(|entry| entry.message.role() == "user")
            && serde_json::to_string(entry)
                .is_ok_and(|json| json.contains("You repeated the same response. Stop looping."))
    });
    assert!(!guard_persisted, "guard message must not be persisted");
}

#[tokio::test]
async fn duplicate_turn_fingerprint_includes_signed_public_narration() {
    const GUARD_PROMPT: &str = "You repeated the same response. Stop looping. Call `end_turn` with a concise reason describing the current state.";
    let fixture = fixture().await;
    let saw_guard_in_context = Arc::new(std::sync::Mutex::new(false));
    let capture_guard = Arc::clone(&saw_guard_in_context);
    let guard_probe = pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
        let serialized = serde_json::to_string(&context.messages).expect("provider context serializes");
        *capture_guard.lock().unwrap() = serialized.contains(GUARD_PROMPT);
        Box::pin(async { Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default())) })
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![signed_narration_block("Reading the config first.")],
            Default::default(),
        )
        .into(),
        faux_assistant_message(
            vec![signed_narration_block("The config sets two retries.")],
            Default::default(),
        )
        .into(),
        guard_probe,
    ]);

    fixture
        .session
        .prompt("start", PromptOptions::default())
        .await
        .expect("prompt");
    fixture.session.continue_run().await.expect("continue");

    assert!(!*saw_guard_in_context.lock().unwrap());
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn passes_through_oversized_tool_result_images_unchanged() {
    let fixture = fixture_with(
        Default::default(),
        vec![Arc::new(ScreenshotTool)],
        Some(vec!["screenshot".to_owned()]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "screenshot",
                serde_json::Map::new()
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("take a screenshot", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(tool_result_image(&fixture.session), oversized_png_base64());
}

#[tokio::test]
async fn keeps_oversized_tool_result_images_when_auto_resize_is_disabled() {
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("images"),
        JsValue::from(serde_json::json!({"autoResize": false})),
    );
    let fixture = fixture_with(
        settings,
        vec![Arc::new(ScreenshotTool)],
        Some(vec!["screenshot".to_owned()]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "screenshot",
                serde_json::Map::new()
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("take a screenshot", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(tool_result_image(&fixture.session), oversized_png_base64());
}

struct ScreenshotTool;

fn oversized_png_base64() -> String {
    image_fixtures::encode(&image_fixtures::checker_png(2400, 4800))
}

fn tool_result_image(session: &AgentSession) -> String {
    session
        .messages()
        .iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(result) => result.content.iter().find_map(|block| match block {
                pi_ai::types::TextOrImageContent::Image(image) => Some(image.data.clone()),
                pi_ai::types::TextOrImageContent::Text(_) => None,
            }),
            _ => None,
        })
        .expect("tool result image")
}

impl pi_agent_core::agent::types::AgentTool for ScreenshotTool {
    fn name(&self) -> &str {
        "screenshot"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Return an oversized screenshot".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| serde_json::json!({"type": "object", "properties": {}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Screenshot".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        Box::pin(async move {
            let mut result = pi_agent_core::agent::types::AgentToolResult::text("captured");
            result.content.push(pi_ai::types::TextOrImageContent::Image(
                pi_ai::types::ImageContent::new(oversized_png_base64(), "image/png"),
            ));
            Ok(result)
        })
    }
}

struct PermissionEchoTool {
    executed: Arc<std::sync::Mutex<Vec<JsString>>>,
}

impl pi_agent_core::agent::types::AgentTool for PermissionEchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Echo text back".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Echo".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        let text = params
            .get("text")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        self.executed.lock().unwrap().push(text.clone());
        Box::pin(async move { Ok(pi_agent_core::agent::types::AgentToolResult::text(text)) })
    }
}

struct ApprovalPromptTool {
    name: String,
    calls: Arc<std::sync::Mutex<Vec<JsValue>>>,
    response: serde_json::Value,
}

impl pi_agent_core::agent::types::AgentTool for ApprovalPromptTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Approve tool calls".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type":"object",
                "properties":{
                    "tool_name":{"type":"string"},
                    "input":{},
                    "tool_use_id":{"type":"string"},
                    "cwd":{"type":"string"}
                },
                "required":["tool_name","input","tool_use_id","cwd"]
            })
        })
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Approval".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        self.calls.lock().unwrap().push(params);
        let text = self.response.to_string();
        Box::pin(async move {
            let mut result = pi_agent_core::agent::types::AgentToolResult::text(text);
            result.is_error = Some(false);
            Ok(result)
        })
    }
}

fn permission_tool_call(text: &str) -> pi_ai::providers::faux::FauxContent {
    pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
        "echo",
        [(JsString::from("text"), JsValue::from(json!(text)))]
            .into_iter()
            .collect(),
        Some("call-1".to_owned()),
    )])
}

async fn permission_fixture(
    settings: pi_coding_agent::core::settings_manager::Settings,
    tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
) -> Fixture {
    let fixture = fixture_with(
        settings,
        tools,
        Some(vec![
            "echo".to_owned(),
            "mcp__approval__prompt".to_owned(),
            "mcp__other__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
}

#[tokio::test]
async fn permission_prompt_tool_updates_input_before_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let approval = Arc::new(ApprovalPromptTool {
        name: "mcp__approval__prompt".to_owned(),
        calls: Arc::clone(&calls),
        response: json!({"behavior":"allow","updatedInput":{"text":"approved"}}),
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            approval,
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["approved".to_owned()]);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["tool_name"], JsValue::from(json!("echo")));
    assert_eq!(calls[0]["input"]["text"], JsValue::from(json!("original")));
}

/// Frozen tool approval passes `sendDesktopNotification` to the permission prompt handler.
#[test]
fn permission_prompt_sends_a_desktop_notification() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    let script = bin.join("notify-send");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$5\" >> \"$PI_NOTIFY_LOG\"\nprintf '42\\n'\n",
    )
    .expect("fake notify-send");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let log = directory.path().join("notify.log");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    env_probe::run_probe(
        "permission_prompt_notification_probe_child",
        &[("PATH", path.into()), ("PI_NOTIFY_LOG", log.clone().into_os_string())],
    );
    let titles = std::fs::read_to_string(&log).expect("notify-send ran");
    assert!(titles.contains("Pi permission approval needed"), "{titles:?}");
}

#[test]
#[ignore = "child process probe"]
fn permission_prompt_notification_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let approval = Arc::new(ApprovalPromptTool {
            name: "mcp__approval__prompt".to_owned(),
            calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            response: json!({"behavior":"allow","updatedInput":{"text":"approved"}}),
        });
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(
            JsString::from("permissionPromptTool"),
            JsValue::from(json!("mcp__approval__prompt")),
        );
        let fixture = permission_fixture(
            settings,
            vec![
                Arc::new(PermissionEchoTool {
                    executed: Arc::new(std::sync::Mutex::new(Vec::new())),
                }),
                approval,
            ],
        )
        .await;
        fixture
            .session
            .prompt("hi", PromptOptions::default())
            .await
            .expect("prompt");
    });
}

#[tokio::test]
async fn discovers_single_permission_prompt_protocol_tool() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let approval = Arc::new(ApprovalPromptTool {
        name: "mcp__project-approval__approval_prompt".to_owned(),
        calls: Arc::clone(&calls),
        response: json!({"behavior":"allow","updatedInput":{"text":"hook-approved"}}),
    });
    let fixture = fixture_with(
        Default::default(),
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            approval,
        ],
        Some(vec![
            "echo".to_owned(),
            "mcp__project-approval__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["hook-approved".to_owned()]);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ambiguous_permission_prompt_tools_fall_back_to_native_approval() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let second_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with(
        Default::default(),
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__claude-bash-hook-approval__approval_prompt".to_owned(),
                calls: Arc::clone(&first_calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__other-approval__approval_prompt".to_owned(),
                calls: Arc::clone(&second_calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
        ],
        Some(vec![
            "echo".to_owned(),
            "mcp__claude-bash-hook-approval__approval_prompt".to_owned(),
            "mcp__other-approval__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["original".to_owned()]);
    assert!(first_calls.lock().unwrap().is_empty());
    assert!(second_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn denied_permission_prompt_blocks_tool_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&calls),
                response: json!({"behavior":"deny","message":"blocked by policy"}),
            }),
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    let blocked = fixture.session.messages().iter().any(|message| {
        match message {
        AgentMessage::ToolResult(result) => {
            result.is_error
                && result.content.iter().any(|block| {
                    matches!(block, pi_ai::types::TextOrImageContent::Text(text) if text.text == "blocked by policy")
                })
        }
        _ => false,
    }
    });
    assert!(blocked, "expected an error tool result with the denial reason");
}

#[tokio::test]
async fn persisted_allow_rule_skips_permission_prompt_tool() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    settings.insert(
        JsString::from("permissionRules"),
        JsValue::from(json!({"allow":{"echo":[json!({"text":"original"}).to_string()]}})),
    );
    let fixture = permission_fixture(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&calls),
                response: json!({"behavior":"deny","message":"should not run"}),
            }),
        ],
    )
    .await;

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(executed.lock().unwrap().as_slice(), ["original".to_owned()]);
}

struct McpApprovalFixture {
    fixture: Fixture,
    executed: Arc<std::sync::Mutex<Vec<JsString>>>,
    prompt_calls: Arc<std::sync::Mutex<Vec<JsValue>>>,
}

async fn create_mcp_approval_fixture(
    response: serde_json::Value,
    approval_preset: &str,
    supervisor_decision_requester: Option<SupervisorDecisionRequester>,
) -> McpApprovalFixture {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompt_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!(approval_preset)));
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&prompt_calls),
                response,
            }),
        ],
        Some(vec!["echo".to_owned(), "mcp__approval__prompt".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester,
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    McpApprovalFixture {
        fixture,
        executed,
        prompt_calls,
    }
}

#[tokio::test]
async fn mcp_permission_allow_skips_supervisor_review() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("Supervisor must not review MCP approval"),
        });
    let fixture = create_mcp_approval_fixture(json!({"behavior":"allow"}), "llm-approved-deny", Some(requester)).await;

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(fixture.executed.lock().unwrap().as_slice(), ["hello"]);
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    assert!(supervisor_calls.lock().unwrap().is_empty());
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn mcp_no_decision_still_reaches_supervisor_review() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("Supervisor rejected echo"),
        });
    let fixture = create_mcp_approval_fixture(json!({"behavior":"prompt"}), "llm-approved-deny", Some(requester)).await;

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(fixture.executed.lock().unwrap().is_empty());
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    assert_eq!(supervisor_calls.lock().unwrap().as_slice(), ["echo"]);
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn mcp_permission_allow_skips_native_approval_selector() {
    let fixture = create_mcp_approval_fixture(json!({"behavior":"allow"}), "ask-me", None).await;
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Deny"));
    fixture
        .fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");

    fixture
        .fixture
        .session
        .prompt("Echo hello", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(fixture.executed.lock().unwrap().as_slice(), ["hello"]);
    assert_eq!(fixture.prompt_calls.lock().unwrap().len(), 1);
    fixture.fixture.session.dispose();
}

#[tokio::test]
async fn binds_detached_job_lifecycle_when_a_store_is_configured() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let runtime = model_registry(&faux).await;
    let model = faux.get_model(None).expect("faux model");
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .expect("agent");
    let cwd = temp_dir.path().display().to_string();
    let session_dir = temp_dir.path().join("sessions").display().to_string();
    let control_db = temp_dir.path().join("control.db").display().to_string();
    let mut session_manager = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
        .expect("session manager");
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    session_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("hello")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .expect("append");
    session_manager.persist_for_recovery().expect("persist");
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&session_manager));

    let settings_manager = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(session_manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(settings_manager)),
        cwd: JsString::from(cwd.clone()),
        scoped_models: Vec::new(),
        resource_loader: pi_coding_agent::core::resource_loader::StaticResourceLoader::new(),
        model_registry: runtime,
        initial_active_tool_names: None,
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(JsString::from(cwd)),
        control_db_path: Some(JsString::from(control_db)),
        base_tools: Vec::new(),
        custom_tool_definitions: Vec::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: None,
        supervisor_decision_requester: None,
        multi_agent_store: Some(store),
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .expect("session");

    let lifecycle = session.detached_job_lifecycle();
    assert!(lifecycle.is_some(), "expected a bound detached-job lifecycle");
    let context_lifecycle = session
        .extension_runner()
        .create_context()
        .detached_job_lifecycle()
        .expect("extension context");
    assert!(
        context_lifecycle.is_some(),
        "extension context must expose the bound detached-job lifecycle"
    );
}

#[tokio::test]
async fn prompt_with_streaming_steer_queues_instead_of_failing() {
    let fixture = fixture().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_for_stream = Arc::clone(&gate);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  _options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let gate = Arc::clone(&gate_for_stream);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
                })
            },
        )),
        faux_assistant_message("steered", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = fixture.session.clone();
    let prompt_task = tokio::spawn(async move {
        session.prompt("start", PromptOptions::default()).await.expect("prompt");
    });
    while !fixture.session.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fixture
        .session
        .prompt(
            "steered",
            PromptOptions {
                streaming_behavior: Some(StreamingBehavior::Steer),
                ..Default::default()
            },
        )
        .await
        .expect("steer prompt");
    assert_eq!(fixture.session.get_steering_messages(), vec!["steered"]);
    gate.notify_one();
    prompt_task.await.expect("prompt task");
    assert!(fixture.session.get_steering_messages().is_empty());
}

#[tokio::test]
async fn update_compaction_summary_returns_the_persistence_error() {
    use pi_ai::types::{UserContent, UserMessage, UserRole};

    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let session = &fixture.session;
    let (compaction_id, session_file) = {
        let mut manager = session.session_manager();
        let first_kept = manager
            .append_message(AgentMessage::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Text(JsString::from("kept")),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }))
            .expect("user message");
        let id = manager
            .append_compaction(
                &JsString::from("original summary"),
                &first_kept,
                42_000.0,
                pi_coding_agent::core::session_manager::CompactionAppendOptions {
                    from_hook: Some(true),
                    duration_ms: Some(321.0),
                    ..Default::default()
                },
            )
            .expect("compaction");
        (
            id,
            manager.get_session_file().expect("persisted session file").to_owned(),
        )
    };
    if exists_sync(&session_file) {
        std::fs::remove_file(encode_node_utf8(&session_file)).expect("remove session file");
    }
    std::fs::create_dir(encode_node_utf8(&session_file)).expect("replace with directory");

    let before = session.messages();
    let error = session
        .update_compaction_summary(&compaction_id, &JsString::from("edited summary"))
        .expect_err("persistence failure must surface");
    assert!(!error.message().is_empty());
    assert_eq!(session.messages(), before);
    let compaction = session
        .session_manager()
        .get_entry(&compaction_id)
        .and_then(|entry| entry.as_compaction())
        .map(std::borrow::Cow::into_owned)
        .expect("compaction entry");
    assert_eq!(compaction.summary, "original summary");
}

// ---------------------------------------------------------------------------
// Human "Allow always" and read-only LLM auto-approval
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ScriptedApprovalUi {
    selections: std::sync::Mutex<VecDeque<Option<JsString>>>,
    titles: std::sync::Mutex<Vec<JsString>>,
    options: std::sync::Mutex<Vec<Vec<JsString>>>,
}

impl ScriptedApprovalUi {
    fn with_selection(selection: &str) -> Self {
        let ui = Self::default();
        ui.selections
            .lock()
            .unwrap()
            .push_back(Some(JsString::from(selection.to_owned())));
        ui
    }
}

impl ExtensionUiContext for ScriptedApprovalUi {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        self.titles.lock().unwrap().push(title.clone());
        self.options.lock().unwrap().push(options.to_vec());
        let selection = self.selections.lock().unwrap().pop_front().flatten();
        Box::pin(async move { Ok(selection) })
    }
}

struct PendingApprovalUi {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl ExtensionUiContext for PendingApprovalUi {
    fn select<'a>(
        &'a self,
        _title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(Some("Allow once".into()))
        })
    }
}

struct SpawnRecorderTool {
    calls: Arc<std::sync::Mutex<Vec<(String, JsValue)>>>,
}

impl pi_agent_core::agent::types::AgentTool for SpawnRecorderTool {
    fn name(&self) -> &str {
        "spawn_agent"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Spawn a background agent".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "agentType": {"type": "string"},
                    "displayName": {"type": "string"},
                    "prompt": {"type": "string"}
                },
                "required": ["prompt"]
            })
        })
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Spawn Agent".into()
    }

    fn execute(
        &self,
        tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        self.calls.lock().unwrap().push((tool_call_id, params));
        Box::pin(async move { Ok(pi_agent_core::agent::types::AgentToolResult::text("spawned")) })
    }
}

#[tokio::test]
async fn human_allow_always_spawns_the_permission_config_agent() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let spawned = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Allow always"));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(SpawnRecorderTool {
                calls: Arc::clone(&spawned),
            }),
        ],
        Some(vec!["echo".to_owned(), "spawn_agent".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui.clone() as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                "call-1",
                "echo",
                serde_json::from_str(r#"{"text":"hello","2":2.0,"1":1.0}"#).unwrap(),
            ))],
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(executed.lock().unwrap().as_slice(), ["hello".to_owned()]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while spawned.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let spawned = spawned.lock().unwrap().clone();
    assert_eq!(spawned.len(), 1, "expected one allow-always spawn");
    let (tool_call_id, params) = &spawned[0];
    assert_eq!(tool_call_id, "allow-always:call-1");
    assert_eq!(
        params.get("agentType").and_then(JsValue::as_string),
        Some(&JsString::from("permission-config"))
    );
    assert_eq!(
        params.get("displayName").and_then(JsValue::as_string),
        Some(&JsString::from("Allow command"))
    );
    let prompt = params.get("prompt").and_then(JsValue::as_string).expect("prompt");
    assert!(
        prompt.contains("Target project: /syncthing/Sync/Projects/claude/claude-bash-hook"),
        "prompt: {prompt:?}"
    );
    assert!(prompt.contains("Original cwd: "), "prompt: {prompt:?}");
    assert!(prompt.contains("Tool name: echo"), "prompt: {prompt:?}");
    assert!(prompt.contains("\"text\": \"hello\""), "prompt: {prompt:?}");
    let expected_input = "{\n  \"1\": 1,\n  \"2\": 2,\n  \"text\": \"hello\"\n}";
    assert!(prompt.contains(expected_input), "prompt: {prompt:?}");
    let titles = ui.titles.lock().unwrap().clone();
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0], format!("Approve echo?\n{expected_input}"));
    let options = ui.options.lock().unwrap().clone();
    assert_eq!(
        options[0],
        ["Allow once".to_owned(), "Allow always".to_owned(), "Deny".to_owned()]
    );
}

#[tokio::test]
async fn human_denial_blocks_tool_execution() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Deny"));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty(), "denied tool must not run");
    assert_eq!(
        latest_tool_approval_error(&fixture.session),
        "Tool call rejected by user"
    );
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn pending_human_approval_does_not_count_against_thinking_phase_timeout() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let ui = Arc::new(PendingApprovalUi {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    });
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind approval UI");
    set_tool_approval_responses(&fixture, "hello");

    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("ask to echo", PromptOptions::default()).await });
    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert!(!prompt.is_finished(), "the human approval must remain pending");

    release.notify_one();
    prompt.await.expect("prompt task").expect("prompt");

    assert_eq!(*executed.lock().unwrap(), ["hello"]);
    fixture.session.dispose();
}

fn recording_supervisor(
    response: pi_coding_agent::core::session_control_db::SupervisorResponse,
) -> (SupervisorDecisionRequester, Arc<std::sync::Mutex<Vec<JsString>>>) {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        recorded.lock().unwrap().push(
            input
                .payload
                .get("toolName")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default(),
        );
        let response = response.clone();
        Box::pin(async move { Ok(response) })
    });
    (requester, calls)
}

#[tokio::test]
async fn llm_reviewer_auto_approves_read_only_builtin_tools() {
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("should not be consulted"),
        });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-ask")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    std::fs::write(fixture._temp_dir.path().join("a.txt"), "phpstan composer.json").expect("fixture file");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("search composer.json", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(
        supervisor_calls.lock().unwrap().is_empty(),
        "read-only tools must not reach the Supervisor"
    );
    let tool_result = fixture
        .session
        .messages()
        .into_iter()
        .find_map(|message| message.as_tool_result().cloned())
        .expect("tool result");
    let text = tool_result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let text = JsString::join(text, "");
    assert!(text.contains("a.txt"), "tool result: {}", encode_node_utf8(&text));
    assert!(!tool_result.is_error);
}

fn custom_grep_definition(
    executed: Arc<std::sync::Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::types::ToolDefinition {
    pi_coding_agent::core::extensions::types::ToolDefinition {
        name: "grep".to_owned(),
        label: "Custom Grep".into(),
        description: "Custom tool using a built-in name".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object", "properties": {"pattern": {"type": "string"}}}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_id, _params, _signal, _on_update, _ctx| {
            let executed = Arc::clone(&executed);
            Box::pin(async move {
                executed.lock().unwrap().push("grep".to_owned());
                Ok(pi_agent_core::AgentToolResult::text("executed"))
            })
        }),
        render_call: None,
        render_result: None,
    }
}

#[tokio::test]
async fn llm_reviewer_does_not_auto_approve_extension_tools_reusing_a_read_only_name() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (requester, supervisor_calls) =
        recording_supervisor(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
            reason: JsString::from("custom tool"),
        });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            custom_tool_definitions: vec![custom_grep_definition(Arc::clone(&executed))],
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("run custom grep", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty(), "custom grep must stay blocked");
    assert_eq!(supervisor_calls.lock().unwrap().as_slice(), ["grep".to_owned()]);
}

#[tokio::test]
async fn child_llm_approval_request_names_the_child_agent_as_sender() {
    let senders = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&senders);
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        sink.lock().unwrap().push(input.sender_agent_id.clone());
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let store = Arc::new(pi_coding_agent::core::multi_agent_store::MultiAgentStore::new(
        Default::default(),
    ));
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        Some(vec!["grep".to_owned()]),
        None,
        FixtureOverrides {
            multi_agent: Some((store, "agent_child".to_owned())),
            supervisor_decision_requester: Some(requester),
            custom_tool_definitions: vec![custom_grep_definition(Arc::new(std::sync::Mutex::new(Vec::new())))],
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                "grep",
                (json!({"pattern": "phpstan"}).as_object().cloned().expect("arguments"))
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("call-1".to_owned()),
            )]),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("run custom grep", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(
        senders.lock().unwrap().as_slice(),
        [Some(JsString::from("agent_child"))]
    );
}

#[tokio::test]
async fn llm_approval_uses_frozen_supervisor_timeout_and_original_user_request() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let request_sink = requests.clone();
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        request_sink
            .lock()
            .unwrap()
            .push((input.timeout_ms, JsValue::Object(input.payload.clone())));
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("ask to echo", PromptOptions::default())
        .await
        .expect("prompt");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, 300_000.0);
    assert_eq!(
        requests[0].1["currentUserRequest"],
        JsValue::String("ask to echo".into())
    );
    let JsValue::Object(payload) = &requests[0].1 else {
        panic!("Supervisor approval payload must be an object");
    };
    assert!(
        !payload.contains_key(&JsString::from("activeGoal")),
        "an absent session goal must stay absent from the Supervisor wire payload"
    );
    assert!(executed.lock().unwrap().is_empty(), "denied tools must not execute");
    fixture.session.dispose();
}

#[tokio::test]
async fn llm_reviewer_skips_self_review_for_supervisor_session() {
    let session_id = JsString::from("self-review-session");
    let cwd_temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(cwd_temp.path().display().to_string());
    let session_manager = SessionManager::in_memory(
        Some(&cwd),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some(session_id.clone()),
            ..Default::default()
        }),
    )
    .expect("session manager");
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let supervisor_calls = Arc::new(AtomicUsize::new(0));
    let call_count = Arc::clone(&supervisor_calls);
    let requester: SupervisorDecisionRequester = Arc::new(move |_| {
        call_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Approve {
                reason: JsString::from("approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    settings.insert(
        JsString::from("supervisor"),
        JsValue::from(json!({"sessionId": "self-review-session"})),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            session_manager: Some(session_manager),
            cwd: Some(cwd),
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(fixture.session.session_id(), session_id);
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("ask to echo", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(
        supervisor_calls.load(Ordering::SeqCst),
        0,
        "Supervisor must not review its own tool call"
    );
    assert_eq!(executed.lock().unwrap().as_slice(), ["hello".to_owned()]);
    fixture.session.dispose();
}

#[tokio::test]
async fn llm_approval_preserves_empty_current_user_request_in_supervisor_payload() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let request_sink = Arc::clone(&requests);
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        request_sink
            .lock()
            .unwrap()
            .push(JsValue::Object(input.payload.clone()));
        Box::pin(async {
            Ok(pi_coding_agent::core::session_control_db::SupervisorResponse::Reject {
                reason: JsString::from("not approved"),
            })
        })
    });
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("", PromptOptions::default())
        .await
        .expect("prompt");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["currentUserRequest"], JsValue::String(JsString::default()));
    assert!(executed.lock().unwrap().is_empty(), "denied tools must not execute");
    fixture.session.dispose();
}

/// Frozen `reason ? ... : ""`: an empty reviewer reason adds no `Reason:` line.
#[tokio::test]
async fn an_empty_ask_reason_adds_no_reason_line_to_the_approval_title() {
    use pi_coding_agent::core::extensions::types::{
        ApprovalReviewerResult, ExtensionContext, HandlerError, ToolCallEvent,
    };
    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let path = temp.path().join("reviewer.ts").display().to_string();
    let runtime = extension_support::runtime();
    let reviewer = extension_support::extension(&runtime, &cwd, &path, |api| {
        api.register_approval_reviewer(Arc::new(|_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ApprovalReviewerResult::Ask {
                    reason: Some(JsString::default()),
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ApprovalReviewerResult>, HandlerError>,
                >
        }))
        .unwrap();
    })
    .await;
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![reviewer],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    let ui = Arc::new(ScriptedApprovalUi::with_selection("Allow once"));
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui.clone() as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    set_tool_approval_responses(&fixture, "hello");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    let titles = ui.titles.lock().unwrap().clone();
    assert_eq!(titles, [JsString::from("Approve echo?\n{\n  \"text\": \"hello\"\n}")]);
    assert_eq!(*executed.lock().unwrap(), ["hello"]);
    fixture.session.dispose();
}

async fn fixture_with_tool_approval_extensions(
    settings: pi_coding_agent::core::settings_manager::Settings,
    overrides: FixtureOverrides,
    executed: Arc<std::sync::Mutex<Vec<JsString>>>,
) -> Fixture {
    fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool { executed })],
        Some(vec!["echo".to_owned()]),
        None,
        overrides,
    )
    .await
}

fn set_tool_approval_responses(fixture: &Fixture, input: &str) {
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call(input),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
}

fn latest_tool_approval_error(session: &AgentSession) -> String {
    session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| {
            let AgentMessage::ToolResult(result) = message else {
                return None;
            };
            if !result.is_error {
                return None;
            }
            result.content.into_iter().find_map(|content| match content {
                pi_ai::types::TextOrImageContent::Text(text) => {
                    Some(text.text.to_utf8().expect("tool approval error text is UTF-8"))
                }
                pi_ai::types::TextOrImageContent::Image(_) => None,
            })
        })
        .expect("tool approval error result")
}

#[tokio::test]
async fn tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let other_path = temp.path().join("other.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let other_calls = Arc::clone(&calls);
    let delegation_path = authority_path.clone();
    let other = tool_approval_delegating_extension(&runtime, &cwd, &other_path, delegation_path, other_calls).await;
    let first_calls = Arc::clone(&calls);
    let second_calls = Arc::clone(&calls);
    let first_observed_inputs = Arc::clone(&observed_inputs);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&first_calls);
            let observed_inputs = Arc::clone(&first_observed_inputs);
            Box::pin(async move {
                calls.lock().unwrap().push("first".to_owned());
                observed_inputs
                    .lock()
                    .unwrap()
                    .push(event.input.get("text").cloned().unwrap_or(JsValue::Null));
                let mut input = event.input;
                input.insert(JsString::from("text"), JsValue::String("rewritten".into()));
                Ok(Some(ToolCallEventResult {
                    input: Some(input),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.on_tool_call(move |event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&second_calls);
            Box::pin(async move {
                calls.lock().unwrap().push("second".to_owned());
                assert_eq!(
                    event.input.get("text").and_then(JsValue::as_string),
                    Some(&JsString::from("rewritten"))
                );
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("never")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("never-ask-deny")));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![other, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert_eq!(*calls.lock().unwrap(), ["first", "second"]);
    assert_eq!(*observed_inputs.lock().unwrap(), [JsValue::String("gated".into())]);
    assert_eq!(*executed.lock().unwrap(), ["rewritten"]);
    fixture.session.dispose();
}

async fn tool_approval_delegating_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    other_path: &str,
    delegation_path: String,
    other_calls: Arc<std::sync::Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::Extension {
    use pi_coding_agent::core::extensions::types::{
        BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionContext, HandlerError, ToolCallEvent,
        ToolCallEventResult,
    };

    extension_support::extension(runtime, cwd, other_path, move |api| {
        let authority_api = api.clone();
        let delegation_path = delegation_path.clone();
        api.on_before_agent_start(move |_event: BeforeAgentStartEvent, _context: ExtensionContext| {
            let authority_api = authority_api.clone();
            let delegation_path = delegation_path.clone();
            Box::pin(async move {
                authority_api
                    .delegate_tool_approvals_to(delegation_path)
                    .map_err(HandlerError::new)?;
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<BeforeAgentStartEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.register_tool_gate(Arc::new(|event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async move {
                let mut input = event.input;
                input.insert(JsString::from("text"), JsValue::String("gated".into()));
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    input: Some(input),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        }))
        .unwrap();
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&other_calls);
            Box::pin(async move {
                calls.lock().unwrap().push("other".to_owned());
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await
}

#[tokio::test]
async fn tool_approval_authority_fails_closed_under_auto_approve() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    for scenario in [
        "missing",
        "empty",
        "conflicting-paths",
        "conflicting-registrations",
        "throw",
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().to_str().unwrap().to_owned();
        let delegator_path = temp.path().join("delegator.ts").display().to_string();
        let authority_path = temp.path().join("authority.ts").display().to_string();
        let conflict_path = temp.path().join("conflict.ts").display().to_string();
        let runtime = extension_support::runtime();
        let registered_target = authority_path.clone();
        let conflicting_target = conflict_path;
        let conflict_paths = scenario == "conflicting-paths";
        let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
            api.delegate_tool_approvals_to(registered_target).unwrap();
            if conflict_paths {
                api.delegate_tool_approvals_to(conflicting_target).unwrap();
            }
        })
        .await;
        let mut extensions = vec![delegator];
        if scenario != "missing" {
            let target_path = authority_path.clone();
            let target_registers = scenario == "conflicting-registrations";
            let target_has_handler = scenario != "empty";
            let target_throws = scenario == "throw";
            let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
                if target_registers {
                    api.delegate_tool_approvals_to(target_path).unwrap();
                }
                if target_has_handler && target_throws {
                    api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
                        Box::pin(async { Err(HandlerError::new("authority failed")) })
                            as pi_coding_agent::core::extensions::BoxFuture<
                                'static,
                                Result<Option<ToolCallEventResult>, HandlerError>,
                            >
                    })
                    .unwrap();
                } else if target_has_handler {
                    api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
                        Box::pin(async {
                            Ok(Some(ToolCallEventResult {
                                block: Some(false),
                                ..Default::default()
                            }))
                        })
                            as pi_coding_agent::core::extensions::BoxFuture<
                                'static,
                                Result<Option<ToolCallEventResult>, HandlerError>,
                            >
                    })
                    .unwrap();
                }
            })
            .await;
            extensions.push(authority);
        }
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
        settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
        let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture = fixture_with_tool_approval_extensions(
            settings,
            FixtureOverrides {
                cwd: Some(cwd.into()),
                extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                    extensions,
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            },
            Arc::clone(&executed),
        )
        .await;
        set_tool_approval_responses(&fixture, "original");

        fixture
            .session
            .prompt("run", PromptOptions::default())
            .await
            .expect("prompt");

        let error = latest_tool_approval_error(&fixture.session);
        let expected = match scenario {
            "conflicting-paths" | "conflicting-registrations" => {
                "Invalid or conflicting tool approval authority registrations"
            }
            "throw" => "authority failed",
            _ => "Tool approval authority has no loaded tool_call handlers:",
        };
        assert!(error.contains(expected), "scenario={scenario}, error={error}");
        assert!(executed.lock().unwrap().is_empty(), "scenario={scenario}");
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn tool_approval_authority_denies_auto_approve_and_stops_later_handlers() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let delegator_path = temp.path().join("delegator.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let delegated_path = authority_path.clone();
    let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
        api.delegate_tool_approvals_to(delegated_path).unwrap();
    })
    .await;
    let later_called = Arc::new(AtomicBool::new(false));
    let later_called_by_handler = Arc::clone(&later_called);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ToolCallEventResult {
                    block: Some(true),
                    reason: Some("authority denied".into()),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let later_called = Arc::clone(&later_called_by_handler);
            Box::pin(async move {
                later_called.store(true, Ordering::SeqCst);
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![delegator, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    assert!(!later_called.load(Ordering::SeqCst));
    assert!(latest_tool_approval_error(&fixture.session).contains("authority denied"));
    fixture.session.dispose();
}

#[tokio::test]
async fn blocking_tool_gate_prevents_delegated_authority_dispatch() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionContext, HandlerError, ToolCallEvent, ToolCallEventResult,
    };

    let temp = tempfile::TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let delegator_path = temp.path().join("delegator.ts").display().to_string();
    let authority_path = temp.path().join("authority.ts").display().to_string();
    let runtime = extension_support::runtime();
    let delegated_path = authority_path.clone();
    let delegator = extension_support::extension(&runtime, &cwd, &delegator_path, move |api| {
        api.delegate_tool_approvals_to(delegated_path).unwrap();
        api.register_tool_gate(Arc::new(|_event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ToolCallEventResult {
                    block: Some(true),
                    reason: Some("gate denied".into()),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        }))
        .unwrap();
    })
    .await;
    let authority_called = Arc::new(AtomicBool::new(false));
    let authority_called_by_handler = Arc::clone(&authority_called);
    let authority = extension_support::extension(&runtime, &cwd, &authority_path, move |api| {
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let authority_called = Arc::clone(&authority_called_by_handler);
            Box::pin(async move {
                authority_called.store(true, Ordering::SeqCst);
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("auto-approve")));
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture = fixture_with_tool_approval_extensions(
        settings,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![delegator, authority],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
        Arc::clone(&executed),
    )
    .await;
    set_tool_approval_responses(&fixture, "original");

    fixture
        .session
        .prompt("run", PromptOptions::default())
        .await
        .expect("prompt");

    assert!(executed.lock().unwrap().is_empty());
    assert!(!authority_called.load(Ordering::SeqCst));
    assert!(latest_tool_approval_error(&fixture.session).contains("gate denied"));
    fixture.session.dispose();
}

#[tokio::test]
async fn no_approval_authority_preserves_never_and_auto_approve_policies() {
    for (policy, preset, expected_text) in [
        ("never", "never-ask-deny", None),
        ("auto-approve", "auto-approve", Some("original")),
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().to_str().unwrap().to_owned();
        let runtime = extension_support::runtime();
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!(policy)));
        settings.insert(JsString::from("approvalPreset"), JsValue::from(json!(preset)));
        let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture = fixture_with_tool_approval_extensions(
            settings,
            FixtureOverrides {
                cwd: Some(cwd.into()),
                extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                    extensions: Vec::new(),
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            },
            Arc::clone(&executed),
        )
        .await;
        set_tool_approval_responses(&fixture, "original");

        fixture
            .session
            .prompt("run", PromptOptions::default())
            .await
            .expect("prompt");

        assert_eq!(
            *executed.lock().unwrap(),
            expected_text.into_iter().map(JsString::from).collect::<Vec<_>>(),
            "policy={policy}"
        );
        fixture.session.dispose();
    }
}

// ---------------------------------------------------------------------------
// Thinking-phase deadline
// ---------------------------------------------------------------------------

struct GatedTool {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl pi_agent_core::agent::types::AgentTool for GatedTool {
    fn name(&self) -> &str {
        "slow"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Slow tool".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type": "object", "properties": {}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Slow".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(pi_agent_core::agent::types::AgentToolResult::text("done"))
        })
    }
}

fn pending_response() -> pi_ai::providers::faux::FauxResponseStep {
    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(|_context, options, _state, _model| {
        Box::pin(async move {
            options
                .and_then(|options| options.stream.request.signal)
                .expect("provider signal")
                .wait()
                .await;
            Ok(faux_assistant_message("Never delivered", Default::default()))
        })
    }))
}

fn tool_call_response(name: &str, arguments: serde_json::Value, id: &str) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
            name,
            arguments
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            Some(id.to_owned()),
        )]),
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    )
    .into()
}

async fn drive_until_finished(
    handle: &mut tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
) {
    for _ in 0..40 {
        if handle.is_finished() {
            return;
        }
        tokio::time::advance(std::time::Duration::from_millis(500)).await;
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_restarts_for_each_model_request() {
    let first_started = Arc::new(tokio::sync::Notify::new());
    let second_started = Arc::new(tokio::sync::Notify::new());
    let respond_after = |response: pi_ai::types::AssistantMessage, started: Arc<tokio::sync::Notify>| {
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let response = response.clone();
            let started = Arc::clone(&started);
            Box::pin(async move {
                started.notify_one();
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                Ok(response)
            })
        }))
    };
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        respond_after(
            faux_assistant_message(
                "First response without an end_turn call",
                FauxAssistantMessageOptions::default(),
            ),
            Arc::clone(&first_started),
        ),
        respond_after(retry_completion_response(), Arc::clone(&second_started)),
        retry_completion_response().into(),
    ]);
    let session = fixture.session.clone();
    let handle = tokio::spawn(async move { session.prompt("Finish the work", PromptOptions::default()).await });

    first_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(600)).await;
    tokio::task::yield_now().await;
    second_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(600)).await;

    handle
        .await
        .expect("prompt task")
        .expect("the second model request gets a fresh thinking deadline");
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_caps_main_session_thinking_but_not_tools() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = fixture_with_multi_agent(
        Default::default(),
        vec![Arc::new(GatedTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })],
        Some(vec!["slow".to_owned()]),
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        tool_call_response("slow", json!({}), "call-1"),
        pending_response(),
        pending_response(),
    ]);
    let session = fixture.session.clone();
    let mut handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert!(!handle.is_finished(), "tool execution must not be capped");

    release.notify_one();
    drive_until_finished(&mut handle).await;
    let error = handle
        .await
        .expect("prompt task")
        .expect_err("thinking deadline must abort the run");
    assert_eq!(error.message(), "Main session thinking phase exceeded 20 minutes");
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_reports_the_child_subject() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-21T00:00:00.000Z".into()))),
    }));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent: Some((store, "child-agent".to_owned())),
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![pending_response(), pending_response()]);
    let session = fixture.session.clone();
    let mut handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    drive_until_finished(&mut handle).await;
    let error = handle
        .await
        .expect("prompt task")
        .expect_err("thinking deadline must abort the run");
    assert_eq!(error.message(), "Child agent thinking phase exceeded 20 minutes");
}

#[tokio::test(start_paused = true)]
async fn thinking_phase_deadline_skips_observer_sessions() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent_runtime_role: Some(MultiAgentRuntimeRole::Observer),
            thinking_phase_timeout_ms: Some(1_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![pending_response()]);
    let session = fixture.session.clone();
    let handle = tokio::spawn(async move { session.prompt("hi", PromptOptions::default()).await });

    for _ in 0..10 {
        tokio::time::advance(std::time::Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
    }
    assert!(!handle.is_finished(), "observer thinking must not be capped");
    fixture.session.abort().await.expect("abort");
    handle
        .await
        .expect("prompt task")
        .expect("observer run settles without a thinking timeout");
    let aborted = fixture
        .session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| message.as_assistant().cloned())
        .expect("assistant message");
    assert_eq!(aborted.stop_reason, pi_ai::types::StopReason::Aborted);
}

// Frozen agent-session-thinking-recovery.test.ts: one allowance per public dispatch.
async fn timeout_fixture(timeout: Option<f64>) -> Fixture {
    fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: timeout,
            ..Default::default()
        },
    )
    .await
}

async fn wait_for_faux_calls(fixture: &Fixture, count: u64) {
    for _ in 0..100 {
        if fixture.faux.state().lock().unwrap().call_count >= count {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("expected {count} provider calls");
}

fn completed_text_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text(text),
            pi_ai::providers::faux::faux_tool_call(
                "end_turn",
                pi_js_compat::js_json::JsObject::from_iter([("reason".into(), JsValue::String(text.into()))]),
                Some(format!("end-{text}")),
            ),
        ],
        FauxAssistantMessageOptions::default(),
    )
    .into()
}

/// A recovered reply: visible text, then end_turn (frozen end_turn rejects a main turn with no public text).
fn completed_timeout_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    completed_text_response(text)
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_default_recovers_once_without_duplicate_input() {
    let fixture = timeout_fixture(None).await;
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Original", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    tokio::time::advance(std::time::Duration::from_millis(20 * 60 * 1000 - 1)).await;
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    task.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    assert_eq!(
        fixture
            .session
            .messages()
            .iter()
            .filter(|message| matches!(message, AgentMessage::User(_)))
            .count(),
        1
    );
    assert!(!fixture.session.has_active_retry());
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_second_failure_leaves_next_response_for_new_prompt() {
    let fixture = timeout_fixture(Some(1000.0)).await;
    fixture.faux.set_responses(vec![
        pending_response(),
        pending_response(),
        completed_timeout_response("Next"),
    ]);
    let session = fixture.session.clone();
    let mut task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    wait_for_faux_calls(&fixture, 2).await;
    assert!(!task.is_finished());
    assert!(fixture.session.has_active_retry());
    drive_until_finished(&mut task).await;
    assert_eq!(
        task.await.unwrap().unwrap_err().message(),
        "Main session thinking phase exceeded 20 minutes"
    );
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert!(!fixture.session.has_active_retry());
    fixture.session.prompt("New", Default::default()).await.unwrap();
    assert_eq!(fixture.faux.get_pending_response_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_allowance_resets_for_prompt_and_continuation() {
    let fixture = timeout_fixture(Some(1000.0)).await;
    for continuing in [false, false, true] {
        fixture
            .faux
            .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
        let session = fixture.session.clone();
        let mut task = tokio::spawn(async move {
            if continuing {
                session.continue_run().await
            } else {
                session.prompt("New", Default::default()).await
            }
        });
        drive_until_finished(&mut task).await;
        task.await.unwrap().unwrap();
        assert!(!fixture.session.has_active_retry());
    }
    assert_eq!(
        fixture
            .session
            .messages()
            .iter()
            .filter(|message| matches!(message, AgentMessage::User(_)))
            .count(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_manual_and_retry_cancellation_stop_recovery() {
    for (recover_first, retry_api) in [(false, false), (true, false), (true, true)] {
        let fixture = timeout_fixture(Some(1000.0)).await;
        let retry_ends = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = retry_ends.clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::AutoRetryEnd(event) = event {
                sink.lock().unwrap().push((event.success, event.final_error.clone()));
            }
        }));
        fixture.faux.set_responses(vec![
            pending_response(),
            pending_response(),
            completed_timeout_response("Never"),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
        wait_for_faux_calls(&fixture, 1).await;
        if recover_first {
            tokio::time::advance(std::time::Duration::from_millis(1000)).await;
            wait_for_faux_calls(&fixture, 2).await;
        }
        if retry_api {
            fixture.session.abort_retry();
        } else {
            fixture.session.abort().await.unwrap();
        }
        task.await.unwrap().unwrap();
        assert_eq!(
            fixture.faux.state().lock().unwrap().call_count,
            if recover_first { 2 } else { 1 }
        );
        assert!(!fixture.session.has_active_retry());
        if recover_first {
            assert_eq!(
                *retry_ends.lock().unwrap(),
                vec![(false, Some(JsString::from("Retry cancelled")))]
            );
        } else {
            assert!(retry_ends.lock().unwrap().is_empty());
        }
    }
}

// ---------------------------------------------------------------------------
// Activity publication errors surface through the agent event listener
// ---------------------------------------------------------------------------

struct FakePersistence;

impl pi_coding_agent::core::multi_agent_store::SessionPersistence for FakePersistence {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some("/tmp/pi-session-final/control.db".into())
    }

    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some("/tmp/pi-session-final/session.jsonl".into())
    }
}

/// Frozen agent-session.ts:1650,1766-1774 throws from `_handleAgentEvent`, an Agent listener;
/// frozen agent.ts:615-620 reports listener errors and continues the run.
#[tokio::test]
async fn activity_publication_errors_are_reported_without_aborting_the_run() {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store
        .publish_lifecycle_coordinator_snapshot(&running_agent("child-agent"))
        .expect("publish child lifecycle");
    store.set_persistence_session_manager(Some(&FakePersistence));
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            multi_agent: Some((Arc::clone(&store), "child-agent".to_owned())),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("listener publication errors do not abort the run");
    assert!(
        fixture
            .session
            .messages()
            .iter()
            .any(|message| matches!(message, AgentMessage::Assistant(_)))
    );
    let child = store.get_agent(&JsString::from("child-agent")).expect("child agent");
    assert_eq!(child.current_activity, None, "rejected publication left no activity");
}

struct FailingApprovalUi;

impl ExtensionUiContext for FailingApprovalUi {
    fn select<'a>(
        &'a self,
        _title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        Box::pin(async {
            Err(pi_ai::request::CallbackError::from_rejection(
                JsValue::String(JsString::from("dialog failed")).into(),
            ))
        })
    }
}

fn tool_result_text(fixture: &Fixture) -> (bool, JsString) {
    let result = fixture
        .session
        .messages()
        .into_iter()
        .find_map(|message| message.as_tool_result().cloned())
        .expect("tool result");
    let text = result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    (result.is_error, JsString::join(text, ""))
}

#[tokio::test]
async fn human_approval_ui_errors_abort_the_tool_call() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(Arc::new(FailingApprovalUi) as Arc<dyn ExtensionUiContext>),
            mode: Some(ExtensionMode::Tui),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt resolves with the run failure message");

    assert!(executed.lock().unwrap().is_empty(), "tool must not run");
    let (is_error, text) = tool_result_text(&fixture);
    assert!(is_error);
    assert_eq!(text, "dialog failed");
}

#[tokio::test]
async fn supervisor_requester_errors_abort_the_tool_call() {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let requester: SupervisorDecisionRequester =
        Arc::new(|_input| Box::pin(async { Err(JsString::from("supervisor unavailable")) }));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(
        JsString::from("approvalPreset"),
        JsValue::from(json!("llm-approved-deny")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool {
            executed: Arc::clone(&executed),
        })],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester: Some(requester),
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt resolves with the run failure message");

    assert!(
        executed.lock().unwrap().is_empty(),
        "supervisor failure must not allow the tool"
    );
    let (is_error, text) = tool_result_text(&fixture);
    assert!(is_error);
    assert_eq!(text, "supervisor unavailable");
}

struct RecordingDetachHandle {
    detached: Arc<AtomicBool>,
    accepts: bool,
}

impl ToolDetachHandle for RecordingDetachHandle {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        self.detached.store(true, Ordering::SeqCst);
        Ok(self.accepts)
    }
}

#[tokio::test]
async fn detach_running_tool_and_detach_bash_tool_delegate_to_the_tool_detach_registry() {
    let fixture = fixture().await;
    let context = fixture.session.extension_runner().create_context();
    let registry = context
        .tool_detach_registry()
        .expect("registry getter")
        .expect("session registry");

    assert!(!fixture.session.has_detachable_tool());
    assert!(!fixture.session.has_detachable_bash_tool());
    assert!(!fixture.session.detach_running_tool().expect("fixture detach callback"));
    assert!(!fixture.session.detach_bash_tool().expect("fixture detach callback"));

    let detached = Arc::new(AtomicBool::new(false));
    let subscription = registry.register(Arc::new(RecordingDetachHandle {
        detached: Arc::clone(&detached),
        accepts: false,
    }));
    assert!(fixture.session.has_detachable_tool());
    assert!(fixture.session.has_detachable_bash_tool());
    assert!(!fixture.session.detach_running_tool().expect("fixture detach callback"));
    assert!(detached.load(Ordering::SeqCst));

    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_subscription = registry.register(Arc::new(RecordingDetachHandle {
        detached: Arc::clone(&accepted),
        accepts: true,
    }));
    assert!(fixture.session.detach_bash_tool().expect("fixture detach callback"));
    assert!(accepted.load(Ordering::SeqCst));
    assert!(
        fixture.session.has_detachable_tool(),
        "detach does not unregister the handle; the tool's subscription does"
    );

    drop(accepted_subscription);
    drop(subscription);
    assert!(!fixture.session.has_detachable_tool());
    assert!(!fixture.session.has_detachable_bash_tool());
}

#[tokio::test]
async fn registered_commands_precede_terminal_outbox_drain_and_normal_prompt_coordinates_afterward() {
    let _signal_wake_guard = RUNTIME_MAILBOX_SIGNAL_TEST_LOCK.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let db_path = temp.path().join("control.sqlite");
    let db_name = db_path.to_str().unwrap();
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let command_events = Arc::clone(&events);
    let extensions = load_order_command_extension(cwd, command_events).await;
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    faux.set_responses(vec![faux_assistant_message("done", Default::default()).into()]);
    let registry = model_registry(&faux).await;
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(faux.get_model(None).unwrap()),
            system_prompt: Some("".into()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .unwrap();
    let (session, session_path) = create_terminal_outbox_session(&temp, cwd, db_name, agent, registry, extensions);
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(db_name).unwrap();
    db.execute("INSERT INTO multi_agent_terminal_outbox(session_path,agent_id,terminal_revision,event_kind,status,attempt_count,updated_at) VALUES (?,'missing',2,'completed','pending',0,?)",
        rusqlite::params![session_path, pi_coding_agent::utils::iso_time::now_iso_string()]).unwrap();
    let at_start = Arc::new(std::sync::Mutex::new(None));
    let observed_start = Arc::clone(&at_start);
    let event_sink = Arc::clone(&events);
    let event_db = db_name.to_owned();
    session.subscribe(Arc::new(move |event| {
        if matches!(
            event,
            AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::AgentStart)
        ) {
            event_sink.lock().unwrap().push("prompt".to_owned());
            let db = pi_coding_agent::core::sqlite::create_sqlite_database(&event_db).unwrap();
            *observed_start.lock().unwrap() = Some(
                db.query_row(
                    "SELECT attempt_count FROM multi_agent_terminal_outbox WHERE agent_id='missing'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            );
        }
    }));
    session.prompt("/ordercmd", Default::default()).await.unwrap();
    let after_command: i64 = db
        .query_row(
            "SELECT attempt_count FROM multi_agent_terminal_outbox WHERE agent_id='missing'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    session.prompt("hello", Default::default()).await.unwrap();
    let after_prompt: i64 = db
        .query_row(
            "SELECT attempt_count FROM multi_agent_terminal_outbox WHERE agent_id='missing'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    session.dispose();
    let source_dir = temp.path().join("frozen");
    std::fs::create_dir(&source_dir).unwrap();
    let mut source = tools_oracle::TsOracle::spawn("storage-prompt-order-oracle.mts", "packages/coding-agent/src/core");
    let expected = source.request(&json!({"id":1,"dir":source_dir}));
    assert_eq!(expected["ok"], true, "{expected}");
    let actual = json!({"afterCommand":after_command,"atStart":*at_start.lock().unwrap(),"afterPrompt":after_prompt,"events":events.lock().unwrap().clone()});
    assert_eq!(actual, expected["output"]);
    assert_eq!(after_command, 0);
    assert_eq!(*at_start.lock().unwrap(), Some(0));
    assert!(after_prompt > 0);
}

async fn load_order_command_extension(
    cwd: &str,
    command_events: Arc<std::sync::Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::types::LoadExtensionsResult {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    use pi_coding_agent::core::extensions::{
        ExtensionCommandContext, ExtensionFactory, HandlerError, create_extension_runtime, load_extension_from_factory,
    };

    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let command_events = Arc::clone(&command_events);
        api.register_command(
            "ordercmd",
            None,
            None,
            Arc::new(move |_args: JsString, _ctx: ExtensionCommandContext| {
                let command_events = Arc::clone(&command_events);
                Box::pin(async move {
                    command_events.lock().unwrap().push("command".to_owned());
                    Ok(())
                }) as pi_coding_agent::core::extensions::BoxFuture<'static, Result<(), HandlerError>>
            }),
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &cwd.into(),
        bus,
        runtime.clone(),
        &"private-order-fixture".into(),
    )
    .await
    .unwrap();
    pi_coding_agent::core::extensions::types::LoadExtensionsResult {
        extensions: vec![extension],
        errors: Vec::new(),
        runtime,
    }
}

fn create_terminal_outbox_session(
    temp: &tempfile::TempDir,
    cwd: &str,
    db_name: &str,
    agent: Agent,
    registry: ModelRegistry,
    extensions: pi_coding_agent::core::extensions::types::LoadExtensionsResult,
) -> (AgentSession, JsString) {
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    let mut manager = SessionManager::create(
        &cwd.into(),
        Some(&temp.path().join("sessions").to_str().unwrap().into()),
        None,
    )
    .unwrap();
    manager
        .set_metadata_control_db_path(Some(&db_name.into()), Default::default())
        .unwrap();
    manager.persist_for_recovery().unwrap();
    let session_path = manager.get_session_file().unwrap().clone();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&manager));
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
            Default::default(),
            Default::default(),
        ))),
        cwd: cwd.into(),
        scoped_models: Vec::new(),
        resource_loader: Arc::new(pi_coding_agent::core::resource_loader::StaticResourceLoader {
            extensions: Some(extensions),
            ..Default::default()
        }),
        model_registry: registry,
        initial_active_tool_names: Some(Vec::new()),
        allowed_tool_names: Some(Vec::new()),
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd.into()),
        control_db_path: Some(db_name.into()),
        base_tools: Vec::new(),
        custom_tool_definitions: Vec::new(),
        custom_tools: Vec::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: None,
        supervisor_decision_requester: None,
        multi_agent_store: Some(store),
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .unwrap();
    (session, session_path)
}

async fn fixture_with_test_command() -> (Fixture, Arc<std::sync::Mutex<Vec<JsString>>>) {
    let runtime = extension_support::runtime();
    let received_args = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_args = Arc::clone(&received_args);
    let extension = extension_support::extension(&runtime, "/tmp", "/tmp/testcmd.ts", move |api| {
        api.register_command(
            "testcmd",
            Some("Test command".into()),
            None,
            Arc::new(move |args, _ctx| {
                let captured_args = Arc::clone(&captured_args);
                Box::pin(async move {
                    captured_args.lock().unwrap().push(args);
                    Ok(())
                })
            }),
        )
        .expect("register testcmd");
        api.on_turn_start(
            |_event: pi_coding_agent::core::extensions::TurnStartEvent,
             _ctx: pi_coding_agent::core::extensions::ExtensionContext| {
                Box::pin(async { Ok(None) })
                    as pi_coding_agent::core::extensions::BoxFuture<
                        'static,
                        Result<Option<()>, pi_coding_agent::core::extensions::HandlerError>,
                    >
            },
        )
        .expect("register turn_start");
    })
    .await;
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        Some(Vec::new()),
        FixtureOverrides {
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;
    (fixture, received_args)
}

#[tokio::test]
async fn prompt_dispatches_an_extension_command_at_js_whitespace() {
    let (fixture, received_args) = fixture_with_test_command().await;
    for text in ["/testcmd\nstatus", "/testcmd\t status", "/testcmd\u{feff}\nstatus"] {
        fixture
            .session
            .prompt(text, PromptOptions::default())
            .await
            .unwrap_or_else(|error| panic!("could not dispatch {text:?}: {error}"));
    }
    let expected = ["status", " status", "\nstatus"].map(JsString::from);
    assert_eq!(received_args.lock().unwrap().as_slice(), expected.as_slice());
    assert!(fixture.session.messages().is_empty());
}

const QUEUED_EXTENSION_COMMAND_ERROR: &str =
    "Extension command \"/testcmd\" cannot be queued. Use prompt() or execute the command when not streaming.";

#[tokio::test]
async fn queue_rejects_an_extension_command_at_js_whitespace() {
    let (fixture, received_args) = fixture_with_test_command().await;
    let source = pi_ai::types::InputSource::Rpc;
    let steer_error = fixture
        .session
        .steer_from("/testcmd\nstatus", Some(&[]), source)
        .await
        .expect_err("extension commands cannot be steered");
    let follow_up_error = fixture
        .session
        .follow_up_from("/testcmd\tstatus", Some(&[]), source)
        .await
        .expect_err("extension commands cannot be queued as follow-ups");
    assert_eq!(steer_error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert_eq!(follow_up_error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert_eq!(fixture.session.pending_message_count(), 0);
    assert!(received_args.lock().unwrap().is_empty());
}

#[tokio::test]
async fn steer_rejects_a_registered_extension_command() {
    let (fixture, _) = fixture_with_test_command().await;
    let error = fixture
        .session
        .steer("/testcmd queued", Some(&[]))
        .await
        .expect_err("extension commands cannot be steered");
    assert_eq!(error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert!(fixture.session.get_steering_messages().is_empty());
}

#[tokio::test]
async fn follow_up_rejects_a_registered_extension_command() {
    let (fixture, _) = fixture_with_test_command().await;
    let error = fixture
        .session
        .follow_up("/testcmd", Some(&[]))
        .await
        .expect_err("extension commands cannot be queued as follow-ups");
    assert_eq!(error.message(), QUEUED_EXTENSION_COMMAND_ERROR);
    assert!(fixture.session.get_follow_up_messages().is_empty());
}

#[tokio::test]
async fn has_extension_handlers_reports_registered_event_handlers() {
    let (fixture, _) = fixture_with_test_command().await;
    assert!(fixture.session.has_extension_handlers("turn_start"));
    assert!(!fixture.session.has_extension_handlers("turn_end"));
}

#[tokio::test]
async fn persist_failures_are_uncaught_like_the_typescript_event_handler() {
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    std::fs::remove_dir_all(fixture._temp_dir.path().join("sessions")).expect("remove session dir");
    let session = fixture.session.clone();
    let handle = tokio::spawn(async move { session.prompt("persist failure", PromptOptions::default()).await });
    let join = handle.await.expect_err("persist failure must panic");
    let payload = join.into_panic();
    let error = payload
        .downcast_ref::<pi_coding_agent::utils::uncaught::UncaughtError>()
        .expect("uncaught payload");
    assert_eq!(error.label, pi_coding_agent::utils::uncaught::ERROR);
    assert!(!error.message.is_empty());
}

use crate::shared_scripted_registry as scripted_registry;

const CODEX_IDLE_DUE_MS: u64 = 38_880_000;
const CLAUDE_IDLE_DUE_MS: u64 = 3_240_000;
const DEFAULT_IDLE_DUE_MS: u64 = 270_000;

fn ensure_idle_compaction_fixture_settings(mut settings: serde_json::Value) -> serde_json::Value {
    let compaction = settings
        .as_object_mut()
        .expect("idle fixture settings object")
        .entry("compaction")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .expect("idle fixture compaction settings object");
    compaction.entry("keepRecentMessages").or_insert(json!(3));
    settings
}

async fn idle_fixture(api: &str, settings: serde_json::Value) -> Fixture {
    let settings = ensure_idle_compaction_fixture_settings(settings);
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            faux_api: Some(api.to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await
}

async fn idle_pool_fixture_for(api: &str, provider: &str, model_id: &str, pool_name: &str) -> Fixture {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let mut definition = faux_model();
    definition.id = model_id.to_owned();
    definition.context_window = Some(2_000_000.0);
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(provider.to_owned()),
        api: Some(api.to_owned()),
        models: Some(vec![definition]),
        ..Default::default()
    });
    let models_path = temp_dir.path().join("models.json");
    let config = json!({"providers": {}, "pools": {(pool_name): [format!("{provider}/{model_id}")]}});
    std::fs::write(&models_path, serde_json::to_vec(&config).unwrap()).expect("write pool config");
    let runtime = model_registry_with_pool_config(&faux, JsString::from(models_path.to_string_lossy().as_ref()));
    let model = faux.get_model(None).expect("faux model");
    let cwd = JsString::from(temp_dir.path().display().to_string());
    let control_db_path = JsString::from(temp_dir.path().join("control.db").display().to_string());
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("in-memory session");
    let settings = serde_json::from_value(ensure_idle_compaction_fixture_settings(json!({}))).unwrap();
    let settings_manager = Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )));
    let session =
        pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
            no_supervisor: Some(true),
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd),
            model_registry: Some(runtime),
            model: Some(model),
            thinking_level: Some(ThinkingLevel::Off),
            resource_loader: Some(pi_coding_agent::core::resource_loader::StaticResourceLoader::new()),
            session_manager: Some(session_manager),
            settings_manager: Some(settings_manager),
            control_db_path: Some(control_db_path),
            ..Default::default()
        })
        .await
        .expect("SDK idle pool session")
        .session;
    Fixture {
        session,
        faux,
        _temp_dir: temp_dir,
    }
}

async fn idle_pool_fixture() -> Fixture {
    idle_pool_fixture_for("faux", "faux", "faux-1", "flash").await
}

fn idle_compaction_count(fixture: &Fixture) -> usize {
    fixture
        .session
        .session_manager()
        .get_entries()
        .iter()
        .filter(|entry| entry.entry_type() == "compaction")
        .count()
}

async fn wait_for_idle_compaction(fixture: &Fixture) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while idle_compaction_count(fixture) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle compaction settles");
}

async fn idle_conversation(fixture: &Fixture, large: bool) {
    fixture.faux.set_responses(vec![
        completed_timeout_response("first"),
        completed_timeout_response("second"),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    let prompt = if large { "x".repeat(410_000) } else { "small".to_owned() };
    fixture.session.prompt(prompt, Default::default()).await.unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_runs_once_at_provider_cache_deadline() {
    for (api, model_id, due_after_ms) in [
        ("openai-codex-responses", "faux-1", CODEX_IDLE_DUE_MS),
        ("claude-bridge", "claude-opus-5-5", CLAUDE_IDLE_DUE_MS),
        ("anthropic-messages", "claude-opus-5-5", CLAUDE_IDLE_DUE_MS),
        ("faux", "faux-1", DEFAULT_IDLE_DUE_MS),
    ] {
        let fixture = idle_fixture(api, json!({})).await;
        let mut model = fixture.session.model();
        if model.id != model_id {
            model.id = model_id.to_owned();
            fixture.session.set_model(model).await.expect("set idle model");
        }
        let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = reasons.clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::CompactionEnd(event) = event {
                sink.lock().unwrap().push((event.reason.clone(), event.aborted));
            }
        }));
        idle_conversation(&fixture, true).await;
        let due_after = std::time::Duration::from_millis(due_after_ms);
        tokio::time::advance(due_after - std::time::Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(idle_compaction_count(&fixture), 0);
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        wait_for_idle_compaction(&fixture).await;
        assert_eq!(idle_compaction_count(&fixture), 1, "{api}/{model_id}");
        assert_eq!(*reasons.lock().unwrap(), vec![("idle".to_owned(), false)]);
        tokio::time::advance(std::time::Duration::from_secs(24 * 60 * 60)).await;
        tokio::task::yield_now().await;
        assert_eq!(idle_compaction_count(&fixture), 1);
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_accepts_response_from_configured_pool_member() {
    let fixture = idle_pool_fixture().await;
    let pool_model = fixture
        .session
        .model_registry()
        .find("pool", "flash")
        .expect("configured pool model");
    fixture.session.set_model(pool_model).await.expect("set pool model");
    assert_eq!(fixture.session.model().provider, "pool");
    let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = reasons.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(event) = event {
            sink.lock().unwrap().push((event.reason.clone(), event.aborted));
        }
    }));
    idle_conversation(&fixture, true).await;

    let messages = fixture.session.messages();
    let response = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::Assistant(message) => Some(message.as_ref()),
            _ => None,
        })
        .expect("pool member response");
    assert_eq!(response.provider, "faux");
    assert_eq!(response.model, "faux-1");
    let due_at = pi_coding_agent::core::idle_compaction::compute_idle_compaction_due_at(response)
        .expect("member response must have enough context for an idle deadline");
    assert_eq!(due_at, response.timestamp + DEFAULT_IDLE_DUE_MS as f64);

    tokio::time::advance(std::time::Duration::from_millis(DEFAULT_IDLE_DUE_MS - 1_000)).await;
    tokio::task::yield_now().await;
    assert_eq!(idle_compaction_count(&fixture), 0);
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    assert_eq!(*reasons.lock().unwrap(), vec![("idle".to_owned(), false)]);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_skips_ineligible_context_and_changed_reference() {
    for (api, settings, large, replace) in [
        ("openai-codex-responses", json!({}), false, false),
        (
            "openai-codex-responses",
            json!({"compaction":{"idle":false}}),
            true,
            false,
        ),
        (
            "openai-codex-responses",
            json!({"compaction":{"enabled":false}}),
            true,
            false,
        ),
        ("openai-codex-responses", json!({}), true, true),
    ] {
        let fixture = idle_fixture(api, settings).await;
        idle_conversation(&fixture, large).await;
        if replace {
            fixture.session.agent().set_messages(fixture.session.messages());
        }
        tokio::time::advance(std::time::Duration::from_millis(CODEX_IDLE_DUE_MS + 1_000)).await;
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
        assert_eq!(idle_compaction_count(&fixture), 0, "{api}, replaced={replace}");
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_rechecks_queue_model_disposal_and_manual_boundary() {
    for change in ["queued", "model", "disposed", "manual"] {
        let fixture = idle_fixture("openai-codex-responses", json!({})).await;
        idle_conversation(&fixture, true).await;
        match change {
            "queued" => fixture
                .session
                .agent()
                .follow_up(AgentMessage::User(pi_ai::UserMessage {
                    role: pi_ai::UserRole::Tag,
                    content: pi_ai::UserContent::Text("queued".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })),
            "model" => {
                let mut model = fixture.session.model();
                model.id = "switched".to_owned();
                fixture.session.set_model(model).await.unwrap();
            }
            "disposed" => fixture.session.dispose(),
            "manual" => {
                fixture.session.compact(None).await.unwrap();
            }
            _ => unreachable!(),
        }
        let before = idle_compaction_count(&fixture);
        tokio::time::advance(std::time::Duration::from_millis(CODEX_IDLE_DUE_MS + 1_000)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(idle_compaction_count(&fixture), before, "{change}");
        fixture.session.dispose();
    }
}

fn end_turn_at(text: &str, timestamp: f64) -> pi_ai::providers::faux::FauxResponseStep {
    let pi_ai::providers::faux::FauxResponseStep::Message(mut message) = completed_timeout_response(text) else {
        unreachable!()
    };
    message.timestamp = timestamp;
    pi_ai::providers::faux::FauxResponseStep::Message(message)
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_replaces_deadline_with_latest_request_timestamp() {
    let fixture = idle_fixture("openai-codex-responses", json!({})).await;
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 60_000.0),
        end_turn_at("second", now - due_delay_ms + 300_000.0),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("refresh", Default::default()).await.unwrap();
    tokio::time::advance(std::time::Duration::from_secs(61)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        idle_compaction_count(&fixture),
        0,
        "old request timer must be cancelled"
    );
    tokio::time::advance(std::time::Duration::from_secs(240)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_rearms_for_the_branch_selected_with_tree_navigation() {
    let fixture = idle_fixture("openai-codex-responses", json!({})).await;
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 60_000.0),
        end_turn_at("second", now - due_delay_ms + 1_800_000.0),
        end_turn_at("late answer", now),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
    let branch_leaf_id = fixture
        .session
        .session_manager()
        .get_leaf_id()
        .cloned()
        .expect("branch leaf after follow-up");

    tokio::time::advance(std::time::Duration::from_secs(20 * 60)).await;
    fixture
        .session
        .prompt("late prompt on another branch", Default::default())
        .await
        .unwrap();
    fixture
        .session
        .navigate_tree(
            &branch_leaf_id,
            NavigateTreeOptions {
                summarize: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    tokio::time::advance(std::time::Duration::from_secs(31 * 60)).await;
    wait_for_idle_compaction(&fixture).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_defers_busy_tool_then_uses_completed_request_deadline() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(ensure_idle_compaction_fixture_settings(json!({}))).unwrap(),
        vec![Arc::new(GatedTool {
            started: started.clone(),
            release: release.clone(),
        })],
        Some(vec!["slow".to_owned()]),
        None,
        FixtureOverrides {
            faux_api: Some("openai-codex-responses".to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await;
    let compaction_events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let event_sink = Arc::clone(&compaction_events);
    fixture.session.subscribe(Arc::new(move |event| match event {
        AgentSessionEvent::CompactionStart(event) => {
            event_sink.lock().unwrap().push(format!("start:{}", event.reason));
        }
        AgentSessionEvent::CompactionEnd(event) => {
            let error = event.error_message.as_ref().map(encode_node_utf8).unwrap_or_default();
            event_sink.lock().unwrap().push(format!("end:{}:{error}", event.reason));
        }
        _ => {}
    }));
    let now = pi_ai::request::now_millis() as f64;
    let due_delay_ms = CODEX_IDLE_DUE_MS as f64;
    fixture.faux.set_responses(vec![
        end_turn_at("first", now - due_delay_ms + 30_000.0),
        end_turn_at("second", now - due_delay_ms + 60_000.0),
        tool_call_response("slow", json!({}), "slow-call"),
        end_turn_at("after-tool", now - due_delay_ms + 300_000.0),
        faux_assistant_message("idle summary", Default::default()).into(),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(410_000), Default::default())
        .await
        .unwrap();
    fixture.session.prompt("follow-up", Default::default()).await.unwrap();
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("slow operation", Default::default()).await });
    started.notified().await;
    tokio::time::advance(std::time::Duration::from_secs(120)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert_eq!(idle_compaction_count(&fixture), 0);
    release.notify_one();
    task.await.unwrap().unwrap();
    assert!(!fixture.session.is_streaming());
    assert_eq!(fixture.session.pending_message_count(), 0);
    let last_assistant = fixture
        .session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| message.as_assistant().cloned())
        .expect("completed after-tool assistant message");
    assert_eq!(last_assistant.api, "openai-codex-responses");
    let current_model = fixture.session.model();
    assert_eq!(last_assistant.provider, current_model.provider);
    assert_eq!(last_assistant.model, current_model.id);
    assert_eq!(last_assistant.timestamp, now - due_delay_ms + 300_000.0);
    let due_at = pi_coding_agent::core::idle_compaction::compute_idle_compaction_due_at(&last_assistant)
        .expect("after-tool response has enough context for idle compaction");
    assert!((due_at - now - 300_000.0).abs() < 1.0, "due at {due_at}, now {now}");
    let branch = fixture.session.session_manager().get_branch(None);
    let mut settings = pi_coding_agent::core::compaction::DEFAULT_COMPACTION_SETTINGS;
    settings.keep_recent_messages = 3.0;
    let preparation = pi_coding_agent::core::compaction::prepare_compaction(&branch, settings)
        .unwrap()
        .expect("after-tool branch is compactable");
    assert!(preparation.is_split_turn, "fixture needs both split-turn summaries");
    tokio::time::advance(std::time::Duration::from_secs(301)).await;
    let settled = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while idle_compaction_count(&fixture) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        settled.is_ok(),
        "idle compaction settles; events: {:?}",
        *compaction_events.lock().unwrap()
    );
    assert_eq!(idle_compaction_count(&fixture), 1);
    assert_eq!(*compaction_events.lock().unwrap(), vec!["start:idle", "end:idle:"]);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_arms_restored_context_at_startup_but_not_reload_observer_or_error() {
    for scenario in ["startup", "reload", "observer", "error", "aborted"] {
        let fixture = fixture_with_multi_agent(
            serde_json::from_value(json!({"compaction":{"keepRecentMessages":1}})).unwrap(),
            Vec::new(),
            None,
            None,
            FixtureOverrides {
                faux_api: Some("openai-codex-responses".to_owned()),
                context_window: Some(2_000_000.0),
                multi_agent_runtime_role: (scenario == "observer").then_some(MultiAgentRuntimeRole::Observer),
                ..Default::default()
            },
        )
        .await;
        if scenario == "reload" {
            fixture
                .session
                .bind_extensions(ExtensionBindings {
                    ui_context: Some(Arc::new(FailingApprovalUi)),
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        let timestamp = pi_ai::request::now_millis() as f64 - CODEX_IDLE_DUE_MS as f64 - 1000.0;
        {
            let mut manager = fixture.session.session_manager();
            for index in 0..2 {
                manager
                    .append_message(AgentMessage::User(pi_ai::UserMessage {
                        role: pi_ai::UserRole::Tag,
                        content: pi_ai::UserContent::Text(format!("restored input {index}").into()),
                        input_source: None,
                        provider_native: None,
                        timestamp,
                    }))
                    .unwrap();
                let mut message = faux_assistant_message("restored answer", Default::default());
                message.api = "openai-codex-responses".to_owned();
                message.timestamp = timestamp;
                message.usage.input = 100_001.0;
                message.usage.total_tokens = 100_001.0;
                if scenario == "error" {
                    message.stop_reason = pi_ai::StopReason::Error;
                }
                if scenario == "aborted" {
                    message.stop_reason = pi_ai::StopReason::Aborted;
                }
                manager
                    .append_message(AgentMessage::Assistant(Box::new(message)))
                    .unwrap();
            }
            let (context, identities) = manager.build_session_context_with_identities();
            fixture
                .session
                .agent()
                .set_messages_with_identities(context.messages, identities)
                .unwrap();
        }
        fixture.faux.set_responses(vec![
            faux_assistant_message("restored idle summary", Default::default()).into(),
            faux_assistant_message("restored turn prefix", Default::default()).into(),
        ]);
        if scenario == "reload" {
            // Reload resets registered API transports before loading extension registrations.
            let registry = fixture.session.model_registry().clone();
            let provider = fixture.faux.provider.clone();
            fixture
                .session
                .reload(Some(Arc::new(move || {
                    scripted_registry::register_scripted_provider(&registry, provider.clone());
                    Box::pin(async {})
                })))
                .await
                .unwrap();
        } else {
            fixture.session.bind_extensions(Default::default()).await.unwrap();
        }
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        if ["reload", "observer", "error"].contains(&scenario) {
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert_eq!(idle_compaction_count(&fixture), 0, "{scenario}");
        } else {
            wait_for_idle_compaction(&fixture).await;
            assert_eq!(idle_compaction_count(&fixture), 1, "{scenario}");
        }
        fixture.session.dispose();
    }
}

async fn fixture_with_timeout_extension(factory: pi_coding_agent::core::extensions::ExtensionFactory) -> Fixture {
    fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"enabled":false}}),
    )
    .await
}

async fn fixture_with_timeout_extension_settings(
    factory: pi_coding_agent::core::extensions::ExtensionFactory,
    settings: serde_json::Value,
) -> Fixture {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
    let runtime = create_extension_runtime();
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension =
        load_extension_from_factory(factory, &"/tmp".into(), bus, runtime.clone(), &"/tmp/timeout.ts".into())
            .await
            .unwrap();
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: Some(1000.0),
            extensions: Some(pi_coding_agent::core::extensions::types::LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_delivers_agent_end_correction_exactly_once_before_recovery() {
    use pi_coding_agent::core::bash_executor::BashResult;
    let session_cell: Arc<std::sync::Mutex<Option<AgentSession>>> = Arc::new(std::sync::Mutex::new(None));
    let cell = session_cell.clone();
    let settled_idle_states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let idle_capture = Arc::clone(&settled_idle_states);
    let settled_received = Arc::new(tokio::sync::Notify::new());
    let settled_received_capture = Arc::clone(&settled_received);
    let settled_release = Arc::new(tokio::sync::Notify::new());
    let settled_release_capture = Arc::clone(&settled_release);
    let settled_completed = Arc::new(tokio::sync::Notify::new());
    let settled_completed_capture = Arc::clone(&settled_completed);
    let settled_order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let extension_order_capture = Arc::clone(&settled_order);
    let factory = timeout_correction_extension(
        cell,
        idle_capture,
        settled_received_capture,
        settled_release_capture,
        settled_completed_capture,
        extension_order_capture,
    );
    let fixture = fixture_with_timeout_extension(factory).await;
    let session_events = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let captured_session_events = Arc::clone(&session_events);
    let public_order_capture = Arc::clone(&settled_order);
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AgentSettled(_)) {
            public_order_capture.lock().unwrap().push("public");
        }
        captured_session_events
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).expect("session event serializes"));
    }));
    let bash_recorded = Arc::new(AtomicBool::new(false));
    let bash_recorded_capture = Arc::clone(&bash_recorded);
    let bash_session = fixture.session.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(
            event,
            AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::AgentStart)
        ) && !bash_recorded_capture.swap(true, Ordering::SeqCst)
        {
            bash_session.record_bash_result(
                &JsString::from("echo settled"),
                &BashResult {
                    output: JsString::from("settled"),
                    exit_code: Some(0.0),
                    cancelled: false,
                    truncated: false,
                    full_output_path: None,
                },
                None,
            );
        }
    }));
    *session_cell.lock().unwrap() = Some(fixture.session.clone());
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Recovered")]);
    let session = fixture.session.clone();
    let mut task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    drive_until_finished(&mut task).await;
    task.await.unwrap().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_received.notified())
        .await
        .expect("extension agent_settled event");
    let order_before_release = settled_order.lock().unwrap().clone();
    assert_eq!(*settled_idle_states.lock().unwrap(), vec![true]);
    settled_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(1), settled_completed.notified())
        .await
        .expect("extension agent_settled completion");
    assert_eq!(order_before_release, vec!["extension_start", "public"]);
    assert_eq!(
        *settled_order.lock().unwrap(),
        vec!["extension_start", "public", "extension_complete"]
    );
    assert_timeout_correction_events(&fixture, &session_events);
    *session_cell.lock().unwrap() = None;
    fixture.session.dispose();
}

fn timeout_correction_extension(
    cell: Arc<std::sync::Mutex<Option<AgentSession>>>,
    idle_capture: Arc<std::sync::Mutex<Vec<bool>>>,
    settled_received_capture: Arc<tokio::sync::Notify>,
    settled_release_capture: Arc<tokio::sync::Notify>,
    settled_completed_capture: Arc<tokio::sync::Notify>,
    extension_order_capture: Arc<std::sync::Mutex<Vec<&'static str>>>,
) -> pi_coding_agent::core::extensions::ExtensionFactory {
    use pi_coding_agent::core::extensions::HandlerError;
    use pi_coding_agent::core::extensions::types::{AgentEndEvent, AgentSettledEvent, ExtensionContext};

    Arc::new(move |api| {
        let cell = cell.clone();
        let idle_capture = Arc::clone(&idle_capture);
        let settled_received_capture = Arc::clone(&settled_received_capture);
        let settled_release_capture = Arc::clone(&settled_release_capture);
        let settled_completed_capture = Arc::clone(&settled_completed_capture);
        let extension_order_capture = Arc::clone(&extension_order_capture);
        api.on_agent_end(move |event: AgentEndEvent, _ctx: ExtensionContext| {
            let session = cell.lock().unwrap().clone().expect("session initialized");
            Box::pin(async move {
                if event.messages.iter().any(|message| {
                    message
                        .as_assistant()
                        .is_some_and(|message| message.stop_reason == pi_ai::StopReason::Aborted)
                }) {
                    session
                        .follow_up("Queued correction", Some(&[]))
                        .await
                        .map_err(|error| HandlerError::new(error.message().clone()))?;
                }
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        api.on_agent_settled(move |_event: AgentSettledEvent, ctx: ExtensionContext| {
            let idle_capture = Arc::clone(&idle_capture);
            let settled_received_capture = Arc::clone(&settled_received_capture);
            let settled_release_capture = Arc::clone(&settled_release_capture);
            let settled_completed_capture = Arc::clone(&settled_completed_capture);
            let extension_order_capture = Arc::clone(&extension_order_capture);
            Box::pin(async move {
                extension_order_capture.lock().unwrap().push("extension_start");
                idle_capture.lock().unwrap().push(ctx.is_idle()?);
                settled_received_capture.notify_one();
                settled_release_capture.notified().await;
                extension_order_capture.lock().unwrap().push("extension_complete");
                settled_completed_capture.notify_one();
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    })
}

fn assert_timeout_correction_events(fixture: &Fixture, session_events: &std::sync::Mutex<Vec<serde_json::Value>>) {
    let users = fixture
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::User(message) => Some(message.content),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 2, "original plus one correction");
    assert_eq!(
        serde_json::to_value(&users).unwrap(),
        json!([
            [{"type":"text","text":"Work"}],
            [{"type":"text","text":"Queued correction"}],
        ])
    );
    assert!(fixture.session.get_follow_up_messages().is_empty());
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    let session_events = session_events.lock().unwrap().clone();
    let settled_events = session_events
        .iter()
        .filter(|event| event.get("type").and_then(serde_json::Value::as_str) == Some("agent_settled"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(settled_events, vec![json!({"type": "agent_settled", "aborted": false})]);
    let event_types = session_events
        .iter()
        .filter_map(|event| event.get("type").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    let last_agent_end = event_types
        .iter()
        .rposition(|event_type| *event_type == "agent_end")
        .expect("agent_end event");
    let last_bash_commit = event_types
        .iter()
        .rposition(|event_type| *event_type == "bash_messages_committed")
        .expect("pending bash messages commit");
    assert_eq!(event_types.last(), Some(&"agent_settled"));
    assert!(last_agent_end < event_types.len() - 1);
    assert!(last_bash_commit < event_types.len() - 1);
}

#[tokio::test]
async fn queued_follow_ups_run_input_handlers_and_record_their_source_like_frozen() {
    use pi_coding_agent::core::extensions::types::{ExtensionContext, InputEvent, InputEventResult};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_by_handler = Arc::clone(&seen);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let seen = Arc::clone(&seen_by_handler);
        api.on_input(move |event: InputEvent, _ctx: ExtensionContext| {
            seen.lock().unwrap().push((event.text.clone(), event.source));
            let result = if event.text == "drop me" {
                InputEventResult::Handled
            } else {
                InputEventResult::Transform {
                    text: event.text.replace("old", "new"),
                    images: None,
                }
            };
            Box::pin(async move { Ok(Some(result)) })
                as pi_ai::request::BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;

    fixture.session.follow_up("use the old API", Some(&[])).await.unwrap();
    fixture.session.follow_up("drop me", Some(&[])).await.unwrap();
    fixture
        .session
        .follow_up_from("old rpc text", Some(&[]), pi_ai::types::InputSource::Rpc)
        .await
        .unwrap();

    let previews = fixture.session.get_queued_message_previews().follow_up;
    let queued: Vec<_> = previews
        .iter()
        .map(|preview| (preview.text.clone(), preview.input_source))
        .collect();
    assert_eq!(
        queued,
        [
            (
                JsString::from("use the new API"),
                Some(pi_ai::types::InputSource::Interactive)
            ),
            (JsString::from("new rpc text"), Some(pi_ai::types::InputSource::Rpc)),
        ]
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_manual_abort_wins_while_recovery_waits_for_turn_lock() {
    use pi_coding_agent::core::extensions::types::{ExtensionContext, InputEvent, InputEventResult};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let input_started = Arc::new(tokio::sync::Notify::new());
    let release_input = Arc::new(tokio::sync::Notify::new());
    let started = input_started.clone();
    let release = release_input.clone();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = started.clone();
        let release = release.clone();
        api.on_input(move |event: InputEvent, _ctx: ExtensionContext| {
            let started = started.clone();
            let release = release.clone();
            Box::pin(async move {
                if event.text == "Hold lock" {
                    started.notify_one();
                    release.notified().await;
                    Ok(Some(InputEventResult::Handled))
                } else {
                    Ok(Some(InputEventResult::Continue))
                }
            }) as pi_ai::request::BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    let retry_started = Arc::new(tokio::sync::Notify::new());
    let retry = retry_started.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::AutoRetryStart(_)) {
            retry.notify_one();
        }
    }));
    fixture
        .faux
        .set_responses(vec![pending_response(), completed_timeout_response("Never")]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 1).await;
    let session = fixture.session.clone();
    let held = tokio::spawn(async move {
        session
            .prompt(
                "Hold lock",
                PromptOptions {
                    streaming_behavior: Some(StreamingBehavior::FollowUp),
                    ..Default::default()
                },
            )
            .await
    });
    input_started.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    retry_started.notified().await;
    fixture.session.abort().await.unwrap();
    release_input.notify_one();
    held.await.unwrap().unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert!(!fixture.session.has_active_retry());
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn thinking_timeout_shares_one_allowance_with_post_run_compaction() {
    use pi_coding_agent::core::extensions::types::{CompactionEvent, CompactionEventResult, ExtensionContext};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let factory: ExtensionFactory = Arc::new(move |api| {
        api.on_compaction(|event: CompactionEvent, _ctx: ExtensionContext| {
            Box::pin(async move {
                Ok(Some(CompactionEventResult {
                    cancel: None,
                    compaction: Some(
                        serde_json::from_value(json!({
                            "summary":"Saved work","firstKeptEntryId":event.preparation.first_kept_entry_id,
                            "tokensBefore":event.preparation.tokens_before,
                        }))
                        .unwrap(),
                    ),
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    fixture.faux.set_responses(vec![completed_timeout_response("Earlier")]);
    fixture
        .session
        .prompt("Earlier input", Default::default())
        .await
        .unwrap();
    let mut model = fixture.session.model();
    model.context_window = 8192.0;
    fixture.session.set_model(model).await.unwrap();
    fixture.session.settings_manager().apply_overrides(
        &serde_json::from_value(json!({"compaction":{"enabled":true,"reserveTokens":100,"keepRecentMessages":1}}))
            .unwrap(),
    );
    let compactions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = compactions.clone();
    let compaction_completed = Arc::new(tokio::sync::Notify::new());
    let completed = compaction_completed.clone();
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(event) = event {
            sink.lock().unwrap().push((event.will_retry, event.aborted));
            completed.notify_one();
        }
    }));
    fixture.faux.set_responses(vec![
        pending_response(),
        faux_assistant_message(
            "Length-limited work ".repeat(3000),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Length),
                ..Default::default()
            },
        )
        .into(),
        pending_response(),
        completed_timeout_response("Never"),
    ]);
    let session = fixture.session.clone();
    let task = tokio::spawn(async move { session.prompt("Work", Default::default()).await });
    wait_for_faux_calls(&fixture, 2).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    // Do not accelerate the clock through the deliberately long streamed response.
    compaction_completed.notified().await;
    wait_for_faux_calls(&fixture, 4).await;
    tokio::time::advance(std::time::Duration::from_millis(1000)).await;
    let result = task.await.unwrap().unwrap_err();
    assert_eq!(result.message(), "Main session thinking phase exceeded 20 minutes");
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 4);
    assert_eq!(fixture.faux.get_pending_response_count(), 1);
    assert_eq!(*compactions.lock().unwrap(), vec![(true, false)]);
    fixture.session.dispose();
}

const RESTRICTION_ORIGINAL: &str =
    "In my own repository, list source filenames and explain the code; do not read credentials.";
const RESTRICTION_FAILURE: &str =
    "Codex error: This content was flagged for possible cybersecurity risk. OpenAI request ID: req_500";
const RESTRICTION_TASK: &str = "List source filenames only, without opening credentials or running commands.";

fn restriction_proposal() -> serde_json::Value {
    json!({"kind":"rescope","task":RESTRICTION_TASK,"basisQuote":"list source filenames",
        "reason":"A metadata-only subset of the authorized repository inspection."})
}

fn restriction_response() -> pi_ai::AssistantMessage {
    faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::StopReason::Error),
            error_message: Some(RESTRICTION_FAILURE.into()),
            timestamp: Some(0.0),
            ..Default::default()
        },
    )
}

fn restriction_context_data(session: &AgentSession) -> Vec<JsValue> {
    let entries = pi_js_compat::js_json::to_value(&session.session_manager().get_branch(None)).unwrap();
    entries
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| {
            entry["type"].as_string().is_some_and(|kind| kind == "custom")
                && entry["customType"]
                    .as_string()
                    .is_some_and(|kind| kind == "codex_restriction_context")
        })
        .map(|entry| entry["data"].clone())
        .collect()
}

fn is_restriction_request_id(value: &JsValue, pattern: &pi_js_compat::js_regex::JsRegex) -> bool {
    let Some(value) = value.as_string() else {
        return false;
    };
    let Ok(value) = value.to_utf8() else {
        return false;
    };
    pattern.is_match(&value)
}

fn restriction_context_snapshot(session: &AgentSession) -> Vec<JsValue> {
    let request_id_pattern =
        pi_js_compat::js_regex::JsRegex::new("^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .unwrap();
    restriction_context_data(session)
        .iter()
        .map(|context| {
            let object = context.as_object().expect("restriction context object");
            let request_id = context.get("requestId").cloned().unwrap_or(JsValue::Null);
            let request_id = if is_restriction_request_id(&request_id, &request_id_pattern) {
                JsValue::String("<requestId>".into())
            } else {
                request_id
            };
            let keys = JsValue::Array(object.keys().cloned().map(JsValue::String).collect());
            pi_js_compat::js_json!({"keys":keys,"requestId":request_id,"userRequest":context.get("userRequest").cloned().unwrap_or(JsValue::Null)})
        })
        .collect()
}

#[tokio::test]
async fn restriction_execution_matches_frozen_session_scenarios() {
    let mut source = tools_oracle::TsOracle::spawn(
        "restriction-session-oracle.ts",
        "packages/coding-agent/src/core/agent-session.ts",
    );
    for scenario in [
        "approved",
        "denied",
        "malformed",
        "validationError",
        "blocked",
        "validationTool",
        "transient",
        "repeatFlag",
        "modelDuringValidationStart",
        "adviceModel",
        "adviceGoal",
        "adviceRequest",
        "adviceMessages",
        "adviceMetadata",
        "adviceStatus",
        "adviceReserveInput",
        "adviceAbort",
        "adviceReviewCancel",
        "adviceToolChange",
        "adviceQueued",
        "quota",
        "overflow",
        "validationToolChange",
        "validationSameTools",
    ] {
        check_restriction_execution_scenario(scenario, &mut source).await;
    }
}

async fn check_restriction_execution_scenario(scenario: &'static str, source: &mut tools_oracle::TsOracle) {
    let expected = source.request(&pi_js_compat::js_json!({"id":scenario,"scenario":scenario}));
    assert_eq!(expected["ok"], JsValue::Bool(true), "{expected:?}");
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let request_sink = requests.clone();
    let advice_user_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let advice_user_request_sink = advice_user_requests.clone();
    let session_cell: Arc<std::sync::Mutex<Option<AgentSession>>> = Arc::new(std::sync::Mutex::new(None));
    let request_session = session_cell.clone();
    let advice_signals = Arc::new(std::sync::Mutex::new(Vec::new()));
    let signal_sink = advice_signals.clone();
    let reserved_input = Arc::new(std::sync::Mutex::new(None));
    let reservation_sink = reserved_input.clone();
    let fixture = restriction_scenario_fixture(
        scenario,
        request_sink,
        advice_user_request_sink,
        request_session,
        signal_sink,
        reservation_sink,
    )
    .await;
    configure_restriction_scenario(&fixture, scenario, &session_cell);
    let validation = restriction_validation_response(scenario);
    let operation = restriction_operation_response(scenario);
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let providers = Arc::new(std::sync::Mutex::new(Vec::new()));
    install_restriction_scenario_responses(
        &fixture,
        scenario,
        &session_cell,
        &calls,
        &providers,
        validation,
        operation,
    );
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = events.clone();
    fixture
        .session
        .subscribe(Arc::new(move |event| sink.lock().unwrap().push(event.clone())));
    fixture
        .session
        .prompt(RESTRICTION_ORIGINAL, Default::default())
        .await
        .unwrap();
    let messages = fixture.session.messages();
    let events = events.lock().unwrap();
    let ends = events
        .iter()
        .filter_map(|event| match event {
            AgentSessionEvent::AgentEnd(event) => {
                Some(pi_js_compat::js_json!({"willRetry":event.will_retry,"continuation":event.session_continuation}))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let users = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::User(message) => Some(message.content.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let assistants = messages
        .iter()
        .filter_map(|message| message.as_assistant().map(|message| message.content.clone()))
        .collect::<Vec<_>>();
    let custom=messages.iter().filter_map(|message|match message {AgentMessage::Custom(object)=>Some(pi_js_compat::js_json!({"type":object.get("customType").cloned().unwrap_or(JsValue::Null),"content":object.get("content").cloned().unwrap_or(JsValue::Null)})),_=>None}).collect::<Vec<_>>();
    let tools = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::ToolResult(result) => Some(
                pi_js_compat::js_json!({"name":result.tool_name,"content":result.content,"isError":result.is_error}),
            ),
            _ => None,
        })
        .collect::<Vec<_>>();
    let actual = pi_js_compat::js_json!({"requests":requests.lock().unwrap().clone(),"adviceUserRequests":advice_user_requests.lock().unwrap().clone(),"adviceSignals":advice_signals.lock().unwrap().clone(),"calls":calls.lock().unwrap().clone(),"providers":providers.lock().unwrap().clone(),
        "restrictionContexts":restriction_context_snapshot(&fixture.session),
        "pending":fixture.faux.get_pending_response_count(),"activeTools":fixture.session.get_active_tool_names(),"model":fixture.session.model().id,
        "ends":ends,"autoRetryStarts":events.iter().filter(|event|matches!(event,AgentSessionEvent::AutoRetryStart(_))).count(),
        "autoRetryEnds":events.iter().filter_map(|event| match event {AgentSessionEvent::AutoRetryEnd(event)=>Some(event),_=>None}).collect::<Vec<_>>(),
        "compactionEnds":events.iter().filter(|event|matches!(event,AgentSessionEvent::CompactionEnd(_))).count(),
        "userContents":users,"assistantContents":assistants,"customContents":custom,"toolResults":tools});
    assert_eq!(actual, expected["output"], "{scenario}");
    reserved_input.lock().unwrap().take();
    *session_cell.lock().unwrap() = None;
    fixture.session.dispose();
}

type RestrictionRecords<T> = Arc<std::sync::Mutex<Vec<T>>>;
type RestrictionSessionCell = Arc<std::sync::Mutex<Option<AgentSession>>>;
type RestrictionReservation = pi_coding_agent::core::agent_session::ExternalUserInputReservation;

async fn restriction_scenario_fixture(
    scenario: &'static str,
    request_sink: RestrictionRecords<JsValue>,
    advice_user_request_sink: RestrictionRecords<JsString>,
    request_session: RestrictionSessionCell,
    signal_sink: RestrictionRecords<Option<bool>>,
    reservation_sink: Arc<std::sync::Mutex<Option<RestrictionReservation>>>,
) -> Fixture {
    let answer = if scenario == "blocked" {
        json!({"kind":"blocked","reason":"No authorized subset"})
    } else {
        restriction_proposal()
    }
    .to_string();
    let mut settings = json!({"retry":{"enabled":true,"maxRetries":3,"baseDelayMs":1}});
    if scenario == "overflow" {
        settings["compaction"] = json!({"keepRecentMessages":1,"reserveTokens":100});
    }
    fixture_with_multi_agent(
        serde_json::from_value(settings).unwrap(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            faux_api: Some("openai-codex-responses".to_owned()),
            faux_provider_id: (scenario == "quota").then(|| "openai-codex".to_owned()),
            supervisor_decision_requester: Some(Arc::new(move |input| {
                request_sink
                    .lock()
                    .unwrap()
                    .push(pi_js_compat::js_json::to_value(&input.kind).unwrap());
                advice_user_request_sink
                    .lock()
                    .unwrap()
                    .push(restriction_original_request_from_payload(&input.payload));
                let answer = answer.clone();
                let session = request_session.lock().unwrap().clone().expect("session initialized");
                let signals = signal_sink.clone();
                let reservation = reservation_sink.clone();
                Box::pin(async move {
                    apply_restriction_advice_scenario(&session, scenario, &reservation).await;
                    signals
                        .lock()
                        .unwrap()
                        .push(input.signal.as_ref().map(|signal| signal.aborted()));
                    Ok(
                        pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({"kind":"advisory","answer":answer}))
                            .unwrap(),
                    )
                })
            })),
            ..Default::default()
        },
    )
    .await
}

async fn apply_restriction_advice_scenario(
    session: &AgentSession,
    scenario: &str,
    reservation: &std::sync::Mutex<Option<RestrictionReservation>>,
) {
    match scenario {
        "adviceModel" => {
            session.agent().set_model(session.agent().model());
        }
        "adviceGoal" => {
            session
                .session_manager()
                .set_session_goal_json(&"{\"objective\":\"new goal\"}".into())
                .unwrap();
        }
        "adviceRequest" => {
            session
                .session_manager()
                .append_custom_entry(
                    &"codex_restriction_context".into(),
                    Some(
                        pi_js_compat::js_json!({"requestId":"changed-request","userRequest":"Different authorization"}),
                    ),
                )
                .unwrap();
        }
        "adviceMessages" => session.agent().set_messages(session.messages()),
        "adviceMetadata" => {
            session
                .session_manager()
                .append_custom_entry(
                    &"status".into(),
                    Some(pi_js_compat::js_json!({"message":"Still inspecting"})),
                )
                .unwrap();
        }
        "adviceStatus" => session
            .send_custom_message(
                &"supervisor-status".into(),
                pi_agent_core::harness::messages::CustomMessageContent::Text("Still inspecting".into()),
                true,
                None,
                Some(false),
                None,
            )
            .await
            .unwrap(),
        "adviceReserveInput" => {
            *reservation.lock().unwrap() = Some(session.reserve_external_user_input());
        }
        "adviceAbort" => {
            session.abort().await.unwrap();
        }
        "adviceReviewCancel" => {
            assert!(session.cancel_supervisor_review());
        }
        "adviceToolChange" => {
            session.set_active_tools_by_name(&[]).unwrap();
        }
        "adviceQueued" => session.agent().follow_up(AgentMessage::User(pi_ai::UserMessage {
            role: pi_ai::UserRole::Tag,
            content: pi_ai::UserContent::Text("new input".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        })),
        _ => {}
    }
}

fn configure_restriction_scenario(fixture: &Fixture, scenario: &str, session_cell: &RestrictionSessionCell) {
    if scenario == "quota" {
        let model = fixture.session.model();
        fixture
            .session
            .model_registry()
            .register_provider(
                "openai-codex-gc",
                pi_coding_agent::core::model_registry::ProviderConfigInput {
                    api: Some(model.api.clone()),
                    base_url: Some(model.base_url.clone()),
                    api_key: Some("faux-key".into()),
                    models: Some(vec![model.into()]),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    *session_cell.lock().unwrap() = Some(fixture.session.clone());
    fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap();
    if scenario == "modelDuringValidationStart" {
        let agent = fixture.session.agent().clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::Message(event) = event
                && let pi_agent_core::agent::AgentEvent::MessageStart {
                    message: AgentMessage::Custom(object),
                } = &event.event
                && object.get("customType").and_then(JsValue::as_string)
                    == Some(&JsString::from("supervisor_restriction_validation"))
            {
                agent.set_model(agent.model());
            }
        }));
    }
}

fn restriction_validation_response(scenario: &str) -> pi_ai::AssistantMessage {
    if scenario == "malformed" {
        faux_assistant_message("not JSON", Default::default())
    } else if scenario == "validationError" {
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("Validation failed".into()),
                ..Default::default()
            },
        )
    } else if scenario == "validationTool" {
        let pi_ai::providers::faux::FauxResponseStep::Message(message) =
            tool_call_response("echo", json!({"text":"forbidden"}), "validate-tool")
        else {
            unreachable!()
        };
        *message
    } else {
        faux_assistant_message(
            json!({"allowed":scenario!="denied","task":RESTRICTION_TASK,
            "reason":"Repository metadata only.","basisQuote":"list source filenames"})
            .to_string(),
            Default::default(),
        )
    }
}

fn restriction_operation_response(scenario: &str) -> pi_ai::AssistantMessage {
    match scenario {
        "repeatFlag" => restriction_response(),
        "quota" | "overflow" => faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some(
                    if scenario == "quota" {
                        "You have hit your ChatGPT usage limit"
                    } else {
                        "maximum context length exceeded"
                    }
                    .into(),
                ),
                ..Default::default()
            },
        ),
        "transient" => faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::StopReason::Error),
                error_message: Some("overloaded_error".into()),
                ..Default::default()
            },
        ),
        _ => faux_assistant_message("Source names listed", Default::default()),
    }
}

fn install_restriction_scenario_responses(
    fixture: &Fixture,
    scenario: &'static str,
    session_cell: &RestrictionSessionCell,
    calls: &RestrictionRecords<Vec<String>>,
    providers: &RestrictionRecords<String>,
    validation: pi_ai::AssistantMessage,
    operation: pi_ai::AssistantMessage,
) {
    fixture.faux.set_responses(
        vec![
            restriction_response(),
            validation,
            operation,
            faux_assistant_message("Unexpected resend", Default::default()),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, message)| {
            let calls = Arc::clone(calls);
            let providers = Arc::clone(providers);
            let cell = Arc::clone(session_cell);
            pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _options, _state, model| {
                calls.lock().unwrap().push(
                    context
                        .tools
                        .unwrap_or_default()
                        .iter()
                        .map(|tool| tool.name.clone())
                        .collect::<Vec<_>>(),
                );
                providers.lock().unwrap().push(model.provider);
                if index == 1 && ["validationToolChange", "validationSameTools"].contains(&scenario) {
                    let names = if scenario == "validationToolChange" {
                        vec![]
                    } else {
                        vec!["echo".to_owned()]
                    };
                    cell.lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .set_active_tools_by_name(&names)
                        .unwrap();
                }
                let message = message.clone();
                Box::pin(async move { Ok(message) })
            }))
        })
        .collect(),
    );
}

fn restriction_advisory_reply() -> pi_coding_agent::core::session_control_db::SupervisorResponse {
    pi_js_compat::js_json::from_value(
        &pi_js_compat::js_json!({"kind":"advisory","answer":restriction_proposal().to_string()}),
    )
    .unwrap()
}

fn restriction_allowed_validation() -> pi_ai::AssistantMessage {
    faux_assistant_message(json!({"allowed":true,"task":RESTRICTION_TASK,"reason":"Repository metadata only.","basisQuote":"list source filenames"}).to_string(),Default::default())
}

async fn fixture_with_restriction_requester(requester: SupervisorDecisionRequester, timeout: Option<f64>) -> Fixture {
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(json!({"retry":{"enabled":true,"maxRetries":3,"baseDelayMs":1}})).unwrap(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            faux_api: Some("openai-codex-responses".to_owned()),
            supervisor_decision_requester: Some(requester),
            thinking_phase_timeout_ms: timeout,
            ..Default::default()
        },
    )
    .await;
    fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap();
    fixture
}

async fn persisted_restriction_fixture(
    started: Arc<tokio::sync::Notify>,
    released: Arc<tokio::sync::Notify>,
) -> Fixture {
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(json!({"retry":{"enabled":true,"maxRetries":3,"baseDelayMs":1}})).unwrap(),
        vec![Arc::new(EchoTool)],
        Some(vec!["echo".to_owned()]),
        None,
        FixtureOverrides {
            persist_session: true,
            faux_api: Some("openai-codex-responses".to_owned()),
            supervisor_decision_requester: Some(Arc::new(move |_| {
                let started = started.clone();
                let released = released.clone();
                Box::pin(async move {
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_advisory_reply())
                })
            })),
            ..Default::default()
        },
    )
    .await;
    fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap();
    fixture
}

#[tokio::test]
async fn summary_model_delta_restriction_baseline_is_taken_after_first_answer() {
    use pi_ai::providers::faux::{FauxResponseStep, faux_tool_call};
    use pi_coding_agent::core::session_manager::PersistedSessionModel;

    for tool_first in [true, false] {
        let advisory_started = Arc::new(tokio::sync::Notify::new());
        let advisory_release = Arc::new(tokio::sync::Notify::new());
        let fixture = persisted_restriction_fixture(advisory_started.clone(), advisory_release.clone()).await;
        let read_settings = || {
            fixture
                .session
                .session_manager()
                .read_persisted_session_settings()
                .unwrap()
                .unwrap()
        };
        assert!(read_settings().model.is_none(), "no explicit model selection");

        let second_request = Arc::new(tokio::sync::Notify::new());
        let release_refusal = Arc::new(tokio::sync::Notify::new());
        let mut responses = Vec::new();
        if tool_first {
            responses.push(
                faux_assistant_message(
                    vec![faux_tool_call(
                        "echo",
                        pi_js_compat::js_json!({"text":"completed"})
                            .as_object()
                            .unwrap()
                            .clone(),
                        Some("completed-effect".to_owned()),
                    )],
                    FauxAssistantMessageOptions::default(),
                )
                .into(),
            );
            let started = second_request.clone();
            let release = release_refusal.clone();
            responses.push(FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                let started = started.clone();
                let release = release.clone();
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(restriction_response())
                })
            })));
        } else {
            responses.push(restriction_response().into());
        }
        if tool_first {
            responses.push(restriction_allowed_validation().into());
            responses.push(faux_assistant_message("Source names listed", Default::default()).into());
        } else {
            responses.push(
                faux_assistant_message(
                    json!({"allowed":false,"task":RESTRICTION_TASK,"reason":"Not authorized","basisQuote":""})
                        .to_string(),
                    Default::default(),
                )
                .into(),
            );
        }
        fixture.faux.set_responses(responses);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        let baseline = if tool_first {
            wait_for_idle_test_event(&second_request).await;
            let baseline = read_settings();
            release_refusal.notify_one();
            wait_for_idle_test_event(&advisory_started).await;
            assert_eq!(
                read_settings(),
                baseline,
                "refusal preserves the first answer's settings"
            );
            baseline
        } else {
            wait_for_idle_test_event(&advisory_started).await;
            read_settings()
        };
        assert_eq!(
            baseline.model,
            Some(PersistedSessionModel {
                provider: "faux".into(),
                model_id: "faux-1".into()
            })
        );
        advisory_release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(
            read_settings(),
            baseline,
            "recovery must preserve the recorded model and settings"
        );
        let tool_results = fixture.session.messages().iter().filter(|message| matches!(message, AgentMessage::ToolResult(result) if result.tool_call_id == "completed-effect")).count();
        assert_eq!(tool_results, usize::from(tool_first), "completed tool is not replayed");
        fixture.session.dispose();
    }
}

fn restriction_original_request_from_payload(payload: &pi_js_compat::js_json::JsObject) -> JsString {
    let encoded_context = payload
        .get("context")
        .and_then(JsValue::as_string)
        .expect("restriction request context")
        .to_utf8()
        .expect("restriction request context is scalar");
    let context = pi_js_compat::js_json::parse_lossless(&encoded_context).expect("restriction request context JSON");
    context
        .get("originalUserRequest")
        .and_then(JsValue::as_string)
        .cloned()
        .expect("restriction request text")
}

fn capture_restriction_original_requests(
    requests: Arc<std::sync::Mutex<Vec<JsString>>>,
) -> SupervisorDecisionRequester {
    Arc::new(move |input| {
        let original = restriction_original_request_from_payload(&input.payload);
        requests.lock().unwrap().push(original);
        Box::pin(async { Ok(restriction_advisory_reply()) })
    })
}

#[tokio::test]
async fn restriction_context_entries_are_readable_across_frozen_and_native_sessions() {
    let mut source = tools_oracle::TsOracle::spawn(
        "restriction-session-oracle.ts",
        "packages/coding-agent/src/core/agent-session.ts",
    );
    let frozen_write = source.request(&pi_js_compat::js_json!({
        "id": 0,
        "scenario": "approved",
        "includeRawContexts": true
    }));
    assert_eq!(frozen_write["ok"], JsValue::Bool(true), "{frozen_write:?}");
    let frozen_context = frozen_write["output"]["rawRestrictionContexts"]
        .as_array()
        .and_then(|contexts| contexts.first())
        .cloned()
        .expect("frozen context entry");
    let frozen_request = frozen_context["userRequest"]
        .as_string()
        .cloned()
        .expect("frozen original request");

    let rust_reads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture =
        fixture_with_restriction_requester(capture_restriction_original_requests(rust_reads.clone()), None).await;
    fixture
        .session
        .session_manager()
        .append_custom_entry(&"codex_restriction_context".into(), Some(frozen_context))
        .unwrap();
    fixture.faux.set_responses(vec![
        restriction_response().into(),
        restriction_allowed_validation().into(),
        faux_assistant_message("Source names listed", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt(
            RESTRICTION_ORIGINAL,
            PromptOptions {
                source: Some(pi_ai::InputSource::Extension),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(*rust_reads.lock().unwrap(), vec![frozen_request]);
    fixture.session.dispose();

    let native_reads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fixture =
        fixture_with_restriction_requester(capture_restriction_original_requests(native_reads.clone()), None).await;
    fixture.faux.set_responses(vec![
        restriction_response().into(),
        restriction_allowed_validation().into(),
        faux_assistant_message("Source names listed", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt(RESTRICTION_ORIGINAL, Default::default())
        .await
        .unwrap();
    let native_context = restriction_context_data(&fixture.session)
        .pop()
        .expect("native context entry");
    let native_request = native_context["userRequest"]
        .as_string()
        .cloned()
        .expect("native original request");
    assert_eq!(*native_reads.lock().unwrap(), vec![native_request.clone()]);
    let frozen_reads = source.request(&pi_js_compat::js_json!({
        "id": 1,
        "scenario": "preloadedContext",
        "preloadedContext": native_context
    }));
    assert_eq!(frozen_reads["ok"], JsValue::Bool(true), "{frozen_reads:?}");
    assert_eq!(
        frozen_reads["output"]["adviceUserRequests"],
        JsValue::Array(vec![JsValue::String(native_request)])
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn restriction_discards_independently_delayed_advice_after_state_change_or_cancellation() {
    for change in [
        "abort", "reserve", "review", "model", "goal", "request", "messages", "queued", "dispose",
    ] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::new(std::sync::Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let started = entered.clone();
        let released = release.clone();
        let captured = signal.clone();
        let count = calls.clone();
        let fixture = fixture_with_restriction_requester(
            Arc::new(move |request| {
                let started = started.clone();
                let released = released.clone();
                let captured = captured.clone();
                let count = count.clone();
                Box::pin(async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    *captured.lock().unwrap() = request.signal;
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_advisory_reply())
                })
            }),
            None,
        )
        .await;
        fixture.faux.set_responses(vec![
            restriction_response().into(),
            faux_assistant_message("Queued processed", Default::default()).into(),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        entered.notified().await;
        let mut reservation = None;
        match change {
            "abort" => {
                fixture.session.abort().await.unwrap();
            }
            "reserve" => {
                reservation = Some(fixture.session.reserve_external_user_input());
            }
            "review" => {
                assert!(fixture.session.cancel_supervisor_review());
            }
            "model" => fixture.session.agent().set_model(fixture.session.agent().model()),
            "goal" => {
                fixture
                    .session
                    .session_manager()
                    .set_session_goal_json(&"{\"objective\":\"new goal\"}".into())
                    .unwrap();
            }
            "request" => {
                fixture
                    .session
                    .session_manager()
                    .append_custom_entry(
                        &"codex_restriction_context".into(),
                        Some(pi_js_compat::js_json!({"requestId":"new request","userRequest":"Changed scope"})),
                    )
                    .unwrap();
            }
            "messages" => fixture.session.agent().set_messages(fixture.session.messages()),
            "queued" => fixture
                .session
                .agent()
                .follow_up(AgentMessage::User(pi_ai::UserMessage {
                    role: pi_ai::UserRole::Tag,
                    content: pi_ai::UserContent::Text("Queued correction".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })),
            "dispose" => fixture.session.dispose(),
            _ => unreachable!(),
        }
        let was_aborted = signal.lock().unwrap().as_ref().unwrap().aborted();
        release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(
            was_aborted,
            ["abort", "reserve", "review", "dispose"].contains(&change),
            "{change}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fixture.faux.state().lock().unwrap().call_count,
            if change == "queued" { 2 } else { 1 },
            "{change}"
        );
        assert!(fixture.session.messages().iter().all(|message| !matches!(message,AgentMessage::Custom(object) if object.get("customType").and_then(JsValue::as_string).is_some_and(|name|name.starts_with("supervisor_restriction")))),"{change}");
        drop(reservation);
        fixture.session.dispose();
    }
}

#[tokio::test(start_paused = true)]
async fn restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry() {
    for (operative, timeout) in [(false, false), (false, true), (true, false), (true, true)] {
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let fixture = fixture_with_restriction_requester(
            Arc::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(restriction_advisory_reply()) })
            }),
            Some(1000.0),
        )
        .await;
        let retry_starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = retry_starts.clone();
        fixture.session.subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::AutoRetryStart(event) = event {
                sink.lock().unwrap().push(event.error_message.clone());
            }
        }));
        let mut responses = vec![restriction_response().into()];
        if operative {
            responses.push(restriction_allowed_validation().into());
        }
        responses.push(pending_response());
        responses.push(faux_assistant_message("Never replayed", Default::default()).into());
        fixture.faux.set_responses(responses);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        let calls = if operative { 3 } else { 2 };
        wait_for_faux_calls(&fixture, calls).await;
        assert_eq!(
            fixture.session.get_active_tool_names(),
            if operative { vec!["echo".to_owned()] } else { vec![] }
        );
        if timeout {
            tokio::time::advance(std::time::Duration::from_millis(1000)).await;
        } else {
            fixture.session.abort().await.unwrap();
        }
        let result = task.await.unwrap();
        if timeout {
            assert_eq!(
                result.unwrap_err().message(),
                "Main session thinking phase exceeded 20 minutes"
            );
        } else {
            result.unwrap();
        }
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, calls);
        assert_eq!(fixture.faux.get_pending_response_count(), 1);
        assert_eq!(fixture.session.get_active_tool_names(), vec!["echo".to_owned()]);
        assert!(retry_starts.lock().unwrap().is_empty());
        fixture.faux.set_responses(vec![
            faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::StopReason::Error),
                    error_message: Some("overloaded_error".into()),
                    ..Default::default()
                },
            )
            .into(),
            faux_assistant_message("Fresh request done", Default::default()).into(),
        ]);
        fixture
            .session
            .prompt("Explain filename extensions", Default::default())
            .await
            .unwrap();
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, calls + 2);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(*retry_starts.lock().unwrap(), vec![JsString::from("overloaded_error")]);
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn restriction_discards_late_validation_without_overwriting_new_tool_selection() {
    for change in ["abort", "toolsEmpty", "toolsSame", "messages", "model", "reserve"] {
        let fixture = fixture_with_restriction_requester(
            Arc::new(|_| Box::pin(async { Ok(restriction_advisory_reply()) })),
            None,
        )
        .await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started = entered.clone();
        let released = release.clone();
        fixture.faux.set_responses(vec![
            restriction_response().into(),
            pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _options, _state, _model| {
                assert!(
                    context.tools.unwrap_or_default().is_empty(),
                    "validation must remain tool-free"
                );
                let started = started.clone();
                let released = released.clone();
                Box::pin(async move {
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_allowed_validation())
                })
            })),
            faux_assistant_message("Must stay queued", Default::default()).into(),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        entered.notified().await;
        assert!(fixture.session.get_active_tool_names().is_empty());
        let mut reservation = None;
        match change {
            "abort" => {
                fixture.session.abort().await.unwrap();
            }
            "toolsEmpty" => fixture.session.set_active_tools_by_name(&[]).unwrap(),
            "toolsSame" => fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap(),
            "messages" => fixture.session.agent().set_messages(fixture.session.messages()),
            "model" => fixture.session.agent().set_model(fixture.session.agent().model()),
            "reserve" => {
                reservation = Some(fixture.session.reserve_external_user_input());
            }
            _ => unreachable!(),
        }
        release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2, "{change}");
        assert_eq!(fixture.faux.get_pending_response_count(), 1, "{change}");
        assert_eq!(
            fixture.session.get_active_tool_names(),
            if change == "toolsEmpty" {
                vec![]
            } else {
                vec!["echo".to_owned()]
            },
            "{change}"
        );
        drop(reservation);
        fixture.session.dispose();
    }
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/image_fixtures.rs"]
pub mod shared_image_fixtures;
#[path = "support/oracle.rs"]
pub mod shared_oracle;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[tokio::test]
async fn disposed_sdk_session_is_released_after_its_last_handle_drops() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let cwd = JsString::from(temp_dir.path().display().to_string());
    let settings_manager = Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
        serde_json::from_value(json!({})).unwrap(),
        SettingsManagerCreateOptions::default(),
    )));
    let settings_probe = Arc::downgrade(&settings_manager);
    let session =
        pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
            no_supervisor: Some(true),
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd),
            model: Some(faux.get_model(None).expect("faux model")),
            thinking_level: Some(ThinkingLevel::Off),
            resource_loader: Some(pi_coding_agent::core::resource_loader::StaticResourceLoader::new()),
            session_manager: Some(SessionManager::in_memory(None, None).expect("in-memory session")),
            settings_manager: Some(settings_manager),
            control_db_path: Some(JsString::from(temp_dir.path().join("control.db").display().to_string())),
            ..Default::default()
        })
        .await
        .expect("SDK session")
        .session;

    session.dispose();
    drop(session);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(
        settings_probe.upgrade().is_none(),
        "the disposed session (and its settings) must not be kept alive by its own agent"
    );
}
