//! Behavioral tests for `core/sdk.ts` and `core/agent-session-services.ts`.

use crate::shared_extensions as extensions_support;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Model, ModelCost, ModelProperties,
    ProviderDiagnosticEvent, ProviderDiagnosticFailureKind, ProviderDiagnosticPhase, ProviderDiagnosticTransport,
    ProviderEnv, ProviderHeaders, ProviderRetryEvent, StopReason, Transport,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use pi_coding_agent::core::agent_session::{AgentSession, PromptOptions};
use pi_coding_agent::core::agent_session_services::{
    CreateAgentSessionFromServicesOptions, CreateAgentSessionServicesOptions, create_agent_session_from_services,
    create_agent_session_services,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput, ProviderModelInput};
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, CreateAgentSessionResult, create_agent_session};
use pi_coding_agent::core::session_manager::SessionManager;
use serde_json::json;

async fn faux_runtime(faux: &FauxProviderHandle) -> ModelRegistry {
    let mut data = serde_json::Map::new();
    data.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(data)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

fn faux() -> FauxProviderHandle {
    faux_provider(RegisterFauxProviderOptions {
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
    })
}

async fn create_session_without_model_credentials(root: &Path) -> CreateAgentSessionResult {
    let cwd = JsString::from(root.to_str().expect("session directory"));
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("session manager");
    create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model_registry: Some(model_registry),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session without model credentials")
}

const DIAGNOSTICS_SENSITIVE: &str = "secret-prompt-body-cookie-authorization-token";
static DIAGNOSTICS_PROVIDER_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

struct ProviderDiagnosticsFixture {
    session: AgentSession,
    model: Model,
    file: PathBuf,
    session_id: JsString,
    calls: Arc<AtomicUsize>,
    _provider_guard: tokio::sync::MutexGuard<'static, ()>,
    _directory: tempfile::TempDir,
}

fn diagnostics_model(api: &str) -> Model {
    Model {
        id: "capture-model".to_owned(),
        name: "Capture Model".into(),
        api: api.to_owned(),
        provider: "diagnostics-capture".to_owned(),
        base_url: "https://capture.invalid/v1".into(),
        reasoning: false,
        thinking_level_map: None,
        input: vec![pi_ai::types::Modality::Text],
        cost: ModelCost::default(),
        context_window: 128_000.0,
        auto_compaction_threshold: None,
        max_tokens: 4_096.0,
        headers: None,
        compat: None,
        properties: ModelProperties::default(),
    }
}

fn diagnostics_error_event() -> ProviderDiagnosticEvent {
    ProviderDiagnosticEvent {
        phase: ProviderDiagnosticPhase::Error,
        timestamp: 1_791_525_600_000.0,
        elapsed_ms: 42.0,
        transport: ProviderDiagnosticTransport::Websocket,
        attempt: 1.0,
        max_attempts: None,
        failure_kind: ProviderDiagnosticFailureKind::Api,
        http_status: None,
        retry_after_ms: None,
        upstream_error_code: Some("server_error".to_owned()),
        request_id: Some("13b5c7b6-a625-40c7-bcd5-295dd5895a75".to_owned()),
    }
}

fn diagnostics_error_stream(model: Model) -> AssistantMessageEventStream {
    let mut message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id, 1.0);
    message.stop_reason = StopReason::Error;
    message.error_message =
        Some(format!("An error occurred. You can retry your request. {DIAGNOSTICS_SENSITIVE}").into());
    let (sender, stream) = create_assistant_message_event_stream();
    sender.push(AssistantMessageEvent::Start {
        partial: message.clone(),
    });
    sender.push(AssistantMessageEvent::Error {
        reason: ErrorReason::Error,
        error: message,
    });
    stream
}

fn register_diagnostics_provider(
    registry: &ModelRegistry,
    model: &Model,
    provider_retry: bool,
    calls: Arc<AtomicUsize>,
) {
    registry
        .register_provider(
            &model.provider,
            ProviderConfigInput {
                api: Some(model.api.clone()),
                api_key: Some(DIAGNOSTICS_SENSITIVE.into()),
                base_url: Some(model.base_url.clone()),
                models: Some(vec![ProviderModelInput::from(model.clone())]),
                stream_simple: Some(Arc::new(move |model, _context, options| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let options = options.unwrap_or_default();
                    if let Some(callback) = &options.stream.on_diagnostic {
                        let future = callback(diagnostics_error_event(), model.clone())?;
                        tokio::spawn(async move {
                            let _ = future.await;
                        });
                    }
                    if provider_retry && let Some(callback) = &options.stream.on_retry {
                        callback(
                            ProviderRetryEvent {
                                attempt: 2.0,
                                max_attempts: Some(3.0),
                                delay_ms: Some(7.0),
                                reason: DIAGNOSTICS_SENSITIVE.into(),
                                fallback_transport: Some(Transport::Auto),
                            },
                            &model,
                        )?;
                    }
                    Ok(diagnostics_error_stream(model))
                })),
                ..Default::default()
            },
        )
        .expect("register diagnostics provider");
}

async fn provider_diagnostics_fixture(
    api: &str,
    provider_retry: bool,
    fail_log: bool,
    session_retry: bool,
) -> ProviderDiagnosticsFixture {
    let provider_guard = DIAGNOSTICS_PROVIDER_LOCK.lock().await;
    let directory = tempfile::tempdir().expect("temporary diagnostics directory");
    let cwd_path = directory.path().join("project");
    let agent_path = directory.path().join("agent");
    std::fs::create_dir_all(&cwd_path).expect("project directory");
    std::fs::create_dir_all(&agent_path).expect("agent directory");
    if fail_log {
        std::fs::write(agent_path.join("logs"), DIAGNOSTICS_SENSITIVE).expect("blocking logs file");
    }
    let cwd = JsString::from(cwd_path.to_str().expect("project path must be UTF-8"));
    let agent_dir = JsString::from(agent_path.to_str().expect("agent path must be UTF-8"));
    let model = diagnostics_model(api);
    let auth = AuthStorage::in_memory(serde_json::Map::from_iter([(
        model.provider.clone(),
        json!({"type":"api_key","key":DIAGNOSTICS_SENSITIVE}),
    )]));
    let registry = ModelRegistry::in_memory(auth).expect("diagnostics registry");
    let calls = Arc::new(AtomicUsize::new(0));
    register_diagnostics_provider(&registry, &model, provider_retry, Arc::clone(&calls));
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("diagnostics session manager");
    let session_id = session_manager.get_session_id().to_owned();
    let settings = if session_retry {
        serde_json::from_value(json!({"retry":{"enabled":true,"maxRetries":1,"baseDelayMs":0}}))
            .expect("retry settings")
    } else {
        Default::default()
    };
    let session = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd),
        agent_dir: Some(agent_dir.clone()),
        model: Some(model.clone()),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(settings, Default::default()),
        ))),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        no_supervisor: Some(true),
        no_tools: Some(pi_coding_agent::core::sdk::NoTools::All),
        ..Default::default()
    })
    .await
    .expect("diagnostics session")
    .session;
    let file = agent_path.join("logs/provider-diagnostics/codex.jsonl");
    ProviderDiagnosticsFixture {
        session,
        model,
        file,
        session_id,
        calls,
        _provider_guard: provider_guard,
        _directory: directory,
    }
}

fn register_header_pool_capture(registry: &ModelRegistry, api: &str, captured: &Arc<Mutex<Vec<CapturedPoolRequest>>>) {
    let capture_calls = Arc::clone(captured);
    registry
        .register_provider(
            "sdk-pool-capture",
            ProviderConfigInput {
                api: Some(api.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, options| {
                    let options = options.unwrap_or_default();
                    capture_calls.lock().unwrap().push((
                        model.provider.clone(),
                        options.stream.request.api_key.clone(),
                        options.stream.request.headers.clone(),
                        options.stream.request.env.clone(),
                        options.stream.session_id,
                    ));
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
}

type CapturedPoolRequest = (
    String,
    Option<JsString>,
    Option<ProviderHeaders>,
    Option<ProviderEnv>,
    Option<JsString>,
);

fn create_header_pool_registry(directory: &std::path::Path, api: &str) -> ModelRegistry {
    let models_path = directory.join("models.json");
    std::fs::write(
        &models_path,
        json!({
            "providers": {
                "pool-first": {
                    "api": api,
                    "baseUrl": "https://first.example.test/v1",
                    "headers": {"x-member": "first-header"},
                    "models": [{"id": "first-model"}]
                },
                "pool-second": {
                    "api": api,
                    "baseUrl": "https://second.example.test/v1",
                    "headers": {"x-member": "second-header"},
                    "models": [{"id": "second-model"}]
                }
            },
            "pools": {"flash": ["pool-first/first-model", "pool-second/second-model"]}
        })
        .to_string(),
    )
    .unwrap();
    let auth_storage = AuthStorage::in_memory(serde_json::Map::from_iter([
        (
            "pool-first".to_owned(),
            json!({"type":"api_key","key":"first-key","env":{"MEMBER":"first","SHARED":"member"}}),
        ),
        (
            "pool-second".to_owned(),
            json!({"type":"api_key","key":"second-key","env":{"MEMBER":"second","SHARED":"member"}}),
        ),
    ]));
    ModelRegistry::create(auth_storage, Some(models_path.to_str().unwrap().into())).unwrap()
}

async fn retry_cap_pool_session(
    api: &str,
    calls: &Arc<Mutex<Vec<String>>>,
) -> (
    tempfile::TempDir,
    Model,
    pi_coding_agent::core::agent_session::AgentSession,
) {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let models_path = temp.path().join("models.json");
    std::fs::write(
        &models_path,
        json!({
            "providers": {
                "pool-first": {
                    "api": api,
                    "baseUrl": "https://first.example.test/v1",
                    "models": [{"id": "first-model"}]
                },
                "pool-second": {
                    "api": api,
                    "baseUrl": "https://second.example.test/v1",
                    "models": [{"id": "second-model"}]
                }
            },
            "pools": {"retry-cap": ["pool-first/first-model", "pool-second/second-model"]}
        })
        .to_string(),
    )
    .unwrap();
    let auth_storage = AuthStorage::in_memory(serde_json::Map::from_iter([
        ("pool-first".to_owned(), json!({"type":"api_key","key":"first-key"})),
        ("pool-second".to_owned(), json!({"type":"api_key","key":"second-key"})),
    ]));
    let registry = ModelRegistry::create(auth_storage, Some(models_path.to_str().unwrap().into())).unwrap();
    register_retry_cap_pool(&registry, api, calls);
    let pool = registry.find("pool", "retry-cap").unwrap();
    let settings = SettingsManager::in_memory(
        serde_json::from_value(json!({"retry":{"provider":{"maxRetryDelayMs":20}}})).unwrap(),
        Default::default(),
    );
    let session = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: Some(pool.clone()),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    (temp, pool, session)
}

fn register_retry_cap_pool(registry: &ModelRegistry, api: &str, calls: &Arc<Mutex<Vec<String>>>) {
    let capture_calls = Arc::clone(calls);
    registry
        .register_provider(
            "sdk-pool-retry-cap-fixture",
            ProviderConfigInput {
                api: Some(api.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    capture_calls.lock().unwrap().push(model.provider.clone());
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        let mut message =
                            AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id, 1.0);
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("429 rate limit reached".into());
                        message.retry_after_ms = Some(40.0);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        let mut message = faux_assistant_message("ok", FauxAssistantMessageOptions::default());
                        message.api = model.api.clone();
                        message.provider = model.provider.clone();
                        message.model = model.id;
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
}

async fn ordered_header_extension(
    extension_runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    extension_cwd: &str,
    model: &Model,
    observed: &Arc<Mutex<Vec<String>>>,
    before_request_models: &Arc<Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::Extension {
    use pi_coding_agent::core::extensions::{
        AfterProviderResponseEvent, BeforeProviderRequestEvent, BoxFuture, ExtensionContext, HandlerError,
    };
    let observed = observed.clone();
    let before_request_models = Arc::clone(before_request_models);
    let model = model.clone();
    extensions_support::extension(
        extension_runtime,
        extension_cwd,
        "<inline:ordered-custom>",
        move |api| {
            let before_request_models = Arc::clone(&before_request_models);
            api.on_before_provider_request(move |event: BeforeProviderRequestEvent, _context: ExtensionContext| {
                let before_request_models = Arc::clone(&before_request_models);
                Box::pin(async move {
                    before_request_models
                        .lock()
                        .unwrap()
                        .push(format!("{}:{}", event.model.provider, event.model.id));
                    Ok(Some(event.payload))
                }) as BoxFuture<'static, Result<Option<JsValue>, HandlerError>>
            })
            .unwrap();
            api.register_provider(
                "ordered-custom",
                ProviderConfigInput {
                    // Frozen model-registry.ts:887–889 requires provider baseUrl,
                    // even when every model already carries its own baseUrl.
                    base_url: Some(model.base_url.clone()),
                    api: Some(model.api.clone()),
                    api_key: Some(JsString::from("private-fixture-key")),
                    models: Some(vec![model.into()]),
                    stream_simple: Some(Arc::new(|model, _context, options| {
                        let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
                        tokio::spawn(async move {
                            let options = options.expect("SDK stream options");
                            let on_payload = options.stream.request.on_payload.as_ref().expect("SDK on_payload hook");
                            on_payload(JsValue::from(json!({"fixture": true})), model.clone())
                                .await
                                .expect("before provider request hook");
                            let response = pi_ai::types::ProviderResponse {
                                status: 201.0,
                                headers: [
                                    ("z-first".to_owned(), "last alphabetically".to_owned()),
                                    ("a-second".to_owned(), "first alphabetically".to_owned()),
                                ]
                                .into_iter()
                                .collect(),
                            };
                            let on_response = options
                                .stream
                                .request
                                .on_response
                                .as_ref()
                                .expect("SDK on_response hook");
                            on_response(response, model).await.unwrap();
                            let message = faux_assistant_message("ordered", FauxAssistantMessageOptions::default());
                            sender.push(pi_ai::types::AssistantMessageEvent::Done {
                                reason: pi_ai::types::DoneReason::Stop,
                                message: message.clone(),
                            });
                            sender.end(Some(message));
                        });
                        Ok(stream)
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
            api.on_after_provider_response(move |event: AfterProviderResponseEvent, _context: ExtensionContext| {
                let observed = observed.clone();
                Box::pin(async move {
                    observed
                        .lock()
                        .unwrap()
                        .push(serde_json::to_string(&event.headers).unwrap());
                    // The generic event is also the RPC/JSON emission boundary.
                    let wire = serde_json::to_string(
                        &pi_coding_agent::core::extensions::ExtensionEvent::AfterProviderResponse(event),
                    )
                    .unwrap();
                    observed.lock().unwrap().push(wire);
                    Ok(None)
                })
                    as pi_coding_agent::core::extensions::BoxFuture<
                        'static,
                        Result<Option<()>, pi_coding_agent::core::extensions::HandlerError>,
                    >
            })
            .unwrap();
        },
    )
    .await
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[ignore = "child process probe"]
#[tokio::test]
async fn empty_agent_dir_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let cwd = std::env::var("PI_SDK_PROBE_CWD").expect("probe cwd");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(cwd.as_str())),
        agent_dir: Some(JsString::default()),
        resource_loader: Some(StaticResourceLoader::new()),
        ..Default::default()
    })
    .await
    .expect("session");
    println!(
        "SESSION_DIR={}",
        encode_node_utf8(result.session.session_manager().get_session_dir())
    );
}

#[path = "sdk/part_1.rs"]
mod part_1;

#[path = "sdk/part_2.rs"]
mod part_2;
