//! Behavioral tests for `core/sdk.ts` and `core/agent-session-services.ts`.

use crate::shared_extensions as extensions_support;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use std::path::PathBuf;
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
use pi_coding_agent::core::sdk::CreateAgentSessionOptions;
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

#[tokio::test]
async fn create_agent_session_uses_explicit_model_and_persists_prompt() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    faux.set_responses(vec![
        faux_assistant_message("hello", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session");
    assert!(result.model_fallback_message.is_none());
    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    let file = result.session.session_file().expect("persisted session file");
    let content = std::fs::read_to_string(encode_node_utf8(&file)).expect("session file");
    assert!(
        content.contains("\"role\":\"user\""),
        "user message persisted: {content}"
    );
    assert!(
        content.contains("\"role\":\"assistant\""),
        "assistant message persisted: {content}"
    );
}

#[tokio::test]
async fn default_loader_factories_run_before_persisted_session_settings_restore_like_frozen() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let mut oracle = oracle::TsOracle::spawn("sdk-no-model-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({"id":100,"operation":"resource_order","root":root}));
    let mut settings = SettingsManager::in_memory(Default::default(), Default::default());
    settings.set_session_sandbox_profile(Some(SandboxProfileName::FullAccess));
    let settings = Arc::new(Mutex::new(settings));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_factory = Arc::clone(&seen);
    let factory_settings = Arc::clone(&settings);
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root.clone()),
        model_registry: Some(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap()),
        session_manager: Some(SessionManager::in_memory(Some(&root), None).unwrap()),
        settings_manager: Some(Arc::clone(&settings)),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: None,
            factory: Arc::new(move |_| {
                seen_factory
                    .lock()
                    .unwrap()
                    .push(factory_settings.lock().unwrap().get_session_sandbox_profile());
                Box::pin(async { Ok(()) })
            }),
        }],
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        json!({"id":100,"seen":seen.lock().unwrap().clone(),"final":settings.lock().unwrap().get_session_sandbox_profile()}),
        expected
    );
    result.session.dispose();
}

async fn prompt_with_restored_model(session: &AgentSession, faux: &FauxProviderHandle) -> String {
    let captured = Arc::new(Mutex::new(None));
    let request_model = Arc::clone(&captured);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |_, _, _, model| {
            *request_model.lock().unwrap() = Some(model.id);
            Box::pin(async {
                Ok(faux_assistant_message(
                    "Second answer",
                    FauxAssistantMessageOptions::default(),
                ))
            })
        },
    ))]);
    session
        .prompt("second question", PromptOptions::default())
        .await
        .unwrap();
    captured
        .lock()
        .unwrap()
        .take()
        .expect("restored session provider request")
}

#[tokio::test]
async fn transcript_model_overrides_settings_without_persisted_metadata() {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".into()),
        models: Some(
            ["preferred", "historical"]
                .into_iter()
                .map(|id| FauxModelDefinition {
                    id: id.into(),
                    name: None,
                    reasoning: None,
                    input: None,
                    cost: None,
                    context_window: None,
                    max_tokens: None,
                })
                .collect(),
        ),
        ..Default::default()
    });
    let registry = faux_runtime(&faux).await;
    let mut oracle = oracle::TsOracle::spawn("sdk-no-model-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    for (id, assistant) in [(101, false), (102, true)] {
        let expected = oracle.request(&json!({"id":id,"operation":"legacy_model","root":root,"assistant":assistant}));
        let settings = SettingsManager::in_memory(
            serde_json::from_value(json!({"defaultProvider":"faux","defaultModel":"preferred"})).unwrap(),
            Default::default(),
        );
        let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
        if assistant {
            let message = AssistantMessage::empty("faux", "faux", "historical", 1.0);
            manager
                .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(message)))
                .unwrap();
        } else {
            manager
                .append_model_change(&"faux".into(), &"historical".into())
                .unwrap();
        }
        let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
            cwd: Some(root.clone()),
            agent_dir: Some(root.clone()),
            model_registry: Some(registry.clone()),
            settings_manager: Some(Arc::new(Mutex::new(settings))),
            session_manager: Some(manager),
            resource_loader: Some(StaticResourceLoader::new()),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(result.session.model().id, "historical");
        assert!(result.model_fallback_message.is_none());
        let request_model = prompt_with_restored_model(&result.session, &faux).await;
        assert_eq!(request_model, "historical");
        assert_eq!(
            json!({"id":id,"model":result.session.model().id,"fallback":result.model_fallback_message,"requestModel":request_model}),
            expected
        );
        result.session.dispose();
    }
}

#[tokio::test]
async fn unavailable_assistant_transcript_model_is_not_replaced_by_default() {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let faux = faux();
    let registry = faux_runtime(&faux).await;
    let settings = SettingsManager::in_memory(
        serde_json::from_value(json!({"defaultProvider":"faux","defaultModel":"faux-1"})).unwrap(),
        Default::default(),
    );
    let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
    let assistant = AssistantMessage::empty("faux", "faux", "retired", 1.0);
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(manager),
        resource_loader: Some(StaticResourceLoader::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(!result.session.has_model());
    assert_eq!(
        result.model_fallback_message,
        Some(JsString::from(
            "Could not restore model faux/retired: it is not in the model registry. Select a model."
        ))
    );
    result.session.dispose();
}

#[tokio::test]
async fn first_model_selection_has_no_previous_model() {
    use pi_coding_agent::core::extensions::types::ModelSelectEvent;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let faux = faux();
    let registry = faux_runtime(&faux).await;
    let previous = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&previous);
    // A transcript naming a retired model leaves the session without a model.
    let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
    let assistant = AssistantMessage::empty("faux", "faux", "retired", 1.0);
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root.clone()),
        model_registry: Some(registry),
        session_manager: Some(manager),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: None,
            factory: Arc::new(move |pi| {
                let seen = Arc::clone(&seen);
                let registered = pi.on_model_select(move |event: ModelSelectEvent, _ctx| {
                    seen.lock().unwrap().push(event.previous_model.map(|model| model.id));
                    Box::pin(async { Ok(None) })
                        as pi_coding_agent::core::extensions::BoxFuture<'static, Result<Option<()>, _>>
                });
                Box::pin(async move { registered.map_err(pi_coding_agent::core::extensions::types::HandlerError::new) })
            }),
        }],
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(!result.session.has_model());
    result
        .session
        .set_model(faux.get_model(None).expect("model"))
        .await
        .unwrap();
    assert_eq!(previous.lock().unwrap().clone(), vec![None::<String>]);
    result.session.dispose();
}

#[tokio::test]
async fn transcript_model_without_provider_auth_is_not_replaced_by_default() {
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let temp = tempfile::tempdir().unwrap();
    let root: JsString = temp.path().to_str().unwrap().into();
    let mut auth = serde_json::Map::new();
    auth.insert("openai".to_owned(), json!({"type":"api_key","key":"fixture"}));
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(auth)).unwrap();
    let transcript_model = registry
        .find("anthropic", "claude-sonnet-4-5")
        .expect("transcript model is in the catalog");
    let settings = SettingsManager::in_memory(
        serde_json::from_value(json!({"defaultProvider":"openai","defaultModel":"gpt-4o"})).unwrap(),
        Default::default(),
    );
    let mut manager = SessionManager::in_memory(Some(&root), None).unwrap();
    let assistant = AssistantMessage::empty(
        transcript_model.api.clone(),
        transcript_model.provider.clone(),
        transcript_model.id.clone(),
        1.0,
    );
    manager
        .append_message(pi_agent_core::agent::AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(root.clone()),
        agent_dir: Some(root),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(manager),
        resource_loader: Some(StaticResourceLoader::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(!result.session.has_model());
    assert_eq!(
        result.model_fallback_message,
        Some(JsString::from(
            "Could not restore model anthropic/claude-sonnet-4-5: its provider has no configured auth or is disabled. Select a model."
        ))
    );
    result.session.dispose();
}

#[tokio::test]
async fn no_auth_startup_and_restart_persistence_match_frozen() {
    use pi_coding_agent::core::agent_session_runtime::AgentSessionRuntime;
    use pi_coding_agent::core::agent_session_services::AgentSessionServices;
    use pi_coding_agent::core::settings_manager::SettingsManager;
    let source_root = tempfile::tempdir().unwrap();
    let native_root = tempfile::tempdir().unwrap();
    let mut oracle = oracle::TsOracle::spawn("sdk-no-model-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&json!({"id":99,"root":source_root.path()}));
    let cwd: JsString = native_root.path().to_str().unwrap().into();
    let auth_storage = AuthStorage::in_memory(serde_json::Map::new());
    let model_registry = ModelRegistry::in_memory(auth_storage.clone()).unwrap();
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        Default::default(),
    )));
    let resource_loader = StaticResourceLoader::new();
    let mut manager = SessionManager::create(
        &cwd,
        Some(&JsString::from(native_root.path().join("sessions").to_str().unwrap())),
        None,
    )
    .unwrap();
    manager
        .set_metadata_control_db_path(
            Some(&JsString::from(native_root.path().join("control.db").to_str().unwrap())),
            Default::default(),
        )
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        auth_storage: Some(auth_storage.clone()),
        model_registry: Some(model_registry.clone()),
        settings_manager: Some(Arc::clone(&settings_manager)),
        resource_loader: Some(resource_loader.clone()),
        session_manager: Some(manager),
        ..Default::default()
    })
    .await
    .unwrap();
    let entry_types = |session: &pi_coding_agent::core::AgentSession| {
        session
            .session_manager()
            .get_entries()
            .iter()
            .map(|entry| entry.entry_type().to_owned())
            .collect::<Vec<_>>()
    };
    let startup = json!({"model":{"provider":result.session.model().provider,"id":result.session.model().id},"message":result.model_fallback_message.as_ref().map(|message|message.replace(pi_coding_agent::config::get_package_dir().unwrap(),"<package>")),"entries":entry_types(&result.session)});
    let session = result.session.clone();
    let services = AgentSessionServices {
        cwd: cwd.clone(),
        agent_dir: cwd,
        auth_storage,
        model_registry,
        settings_manager,
        resource_loader,
        diagnostics: vec![],
    };
    let runtime = AgentSessionRuntime::new(
        result.session,
        services,
        Arc::new(|_| Box::pin(async { Err("factory must not run".into()) })),
        vec![],
        result.model_fallback_message,
    );
    runtime.set_before_process_restart(Some(Arc::new(|| {
        Box::pin(async { Err("stop after persistence".into()) })
    })));
    let error = runtime.restart(None, true).await.unwrap_err().message;
    let persisted = session
        .session_manager()
        .read_persisted_session_settings()
        .unwrap()
        .unwrap();
    let persisted = json!({"model":persisted.model.map(|model|json!({"provider":model.provider,"modelId":model.model_id})),"thinkingLevel":persisted.thinking_level});
    assert_eq!(
        json!({"id":99,"startup":startup,"persisted":persisted,"entries":entry_types(&session),"error":error}),
        expected
    );
}

#[tokio::test]
async fn create_agent_session_keeps_running_without_models() {
    let temp = tempfile::tempdir().expect("temp dir");
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session without a model");
    assert_eq!(
        result.model_fallback_message.as_ref(),
        Some(pi_coding_agent::core::auth_guidance::format_no_models_available_message().unwrap()).as_ref()
    );
    assert_eq!(result.session.model().id, "unknown");
    assert_eq!(
        result.session.thinking_level(),
        pi_agent_core::harness::types::ThinkingLevel::Off
    );
    let error = result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect_err("prompt requires a model");
    assert_eq!(
        error.message(),
        &pi_coding_agent::core::auth_guidance::format_no_model_selected_message().unwrap()
    );
    let error = result
        .session
        .compact(None)
        .await
        .expect_err("compaction requires a model");
    assert_eq!(
        error.message(),
        &pi_coding_agent::core::auth_guidance::format_no_model_selected_message().unwrap()
    );
}

#[tokio::test]
async fn services_and_from_services_create_a_working_session() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    faux.set_responses(vec![
        faux_assistant_message(
            vec![
                pi_ai::providers::faux::faux_text("service hello"),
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
    let services = create_agent_session_services(CreateAgentSessionServicesOptions {
        cwd: JsString::from(temp.path().display().to_string()),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        settings_manager: None,
        model_registry: Some(runtime),
        auth_storage: None,
        extension_flag_values: None,
        resource_loader_options: None,
        resource_loader: Some(StaticResourceLoader::new()),
        resource_loader_reload_options: None,
    })
    .await
    .expect("services");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = create_agent_session_from_services(CreateAgentSessionFromServicesOptions {
        no_supervisor: None,
        services,
        session_manager,
        model: Some(model),
        thinking_level: None,
        scoped_models: Vec::new(),
        tools: None,
        exclude_tools: None,
        no_tools: None,
        permission_prompt_tool: None,
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        custom_tools: Vec::new(),
        base_tools: Vec::new(),
        multi_agent_store: None,
        on_shared_channel_message_delivered: None,
        session_start_event: None,
    })
    .await
    .expect("session");
    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");
    assert_eq!(result.session.messages().len(), 3);
}

#[tokio::test]
async fn excluded_tools_are_removed_from_initial_active_names() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        no_tools: Some(pi_coding_agent::core::sdk::NoTools::All),
        ..Default::default()
    })
    .await
    .expect("session");
    assert_eq!(result.session.get_active_tool_names(), vec!["end_turn".to_owned()]);
}

#[tokio::test]
async fn create_agent_session_propagates_path_resolution_errors() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");

    let cwd_error = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from("file://otherhost/project")),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime.clone()),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await;
    assert!(cwd_error.is_err(), "cwd resolve errors must propagate");

    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let agent_dir_error = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from("file://otherhost/agent")),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await;
    assert!(agent_dir_error.is_err(), "agent dir resolve errors must propagate");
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
    let mut message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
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

#[tokio::test]
async fn sdk_provider_diagnostics_correlate_requests_and_preserve_caller_callbacks() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", false, false, false).await;
    let notifications = Arc::new(AtomicUsize::new(0));
    let notifications_for_callback = Arc::clone(&notifications);
    for _ in 0..2 {
        let notifications = Arc::clone(&notifications_for_callback);
        let mut options = SimpleStreamOptions::default();
        options.stream.on_diagnostic = Some(Arc::new(move |_, _| {
            notifications.fetch_add(1, Ordering::SeqCst);
            Ok(Box::pin(async { Ok(()) }))
        }));
        options.stream.request.headers = Some(
            [("Authorization".to_owned(), Some(DIAGNOSTICS_SENSITIVE.into()))]
                .into_iter()
                .collect(),
        );
        let stream = (fixture.session.agent().stream_fn())(
            fixture.model.clone(),
            Context {
                system_prompt: None,
                messages: vec![],
                tools: None,
            },
            options,
        )
        .await
        .expect("diagnostics stream");
        let message = stream.result().await.expect("provider error result");
        assert!(
            message
                .error_message
                .as_ref()
                .is_some_and(|text| encode_node_utf8(text).contains(DIAGNOSTICS_SENSITIVE))
        );
    }
    assert_eq!(notifications.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["logicalRequestNumber"], 1);
    assert_eq!(records[1]["logicalRequestNumber"], 2);
    assert_eq!(records[0]["phase"], "error");
    assert_eq!(records[0]["provider"], fixture.model.provider);
    assert_eq!(records[0]["model"], fixture.model.id);
    assert_eq!(records[0]["sessionId"], encode_node_utf8(&fixture.session_id));
    assert_eq!(records[0]["upstreamErrorCode"], "server_error");
}

#[tokio::test]
async fn sdk_provider_diagnostics_record_provider_retry_without_its_reason() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", true, false, false).await;
    let retries = Arc::new(AtomicUsize::new(0));
    let retries_for_callback = Arc::clone(&retries);
    let mut options = SimpleStreamOptions::default();
    options.stream.on_retry = Some(Arc::new(move |_, _| {
        retries_for_callback.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let stream = (fixture.session.agent().stream_fn())(
        fixture.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        options,
    )
    .await
    .expect("diagnostics stream");
    stream.result().await.expect("provider error result");
    assert_eq!(retries.load(Ordering::SeqCst), 1);
    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["phase"], "retry");
    assert_eq!(records[1]["retryLayer"], "provider");
    assert_eq!(records[1]["attempt"], 2);
    assert_eq!(records[1]["maxAttempts"], 3);
    assert_eq!(records[1]["delayMs"], 7);
    assert_eq!(records[1]["logicalRequestNumber"], 1);
}

#[tokio::test(start_paused = true)]
async fn sdk_provider_diagnostics_log_summary_retries_without_session_notices() {
    use pi_coding_agent::core::agent_session::{AgentSessionEvent, NavigateTreeOptions};

    let fixture = provider_diagnostics_fixture("openai-codex-responses", true, false, false).await;
    let session = &fixture.session;
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": false},
        "compaction": {"keepRecentMessages": 1}
    }))
    .expect("test settings");
    session.settings_manager().apply_overrides(&settings);

    let notices = Arc::new(AtomicUsize::new(0));
    let notices_for_listener = Arc::clone(&notices);
    session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::ProviderStreamRetry(_)) {
            notices_for_listener.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let take_notice_count = || notices.swap(0, Ordering::SeqCst);
    for prompt in ["Identify the log files.", "List the errors found."] {
        session.prompt(prompt, PromptOptions::default()).await.expect("prompt");
    }
    let prompt_notices = take_notice_count();
    let first_message = session
        .session_manager()
        .get_branch(None)
        .into_iter()
        .find_map(|entry| entry.as_message().map(|message| message.id.clone()))
        .expect("first prompt entry");

    let provider_failure = JsString::from(format!(
        "An error occurred. You can retry your request. {DIAGNOSTICS_SENSITIVE}"
    ));
    let compact_error = session.compact(None).await.expect_err("compaction provider error");
    assert_eq!(
        compact_error.message(),
        &(JsString::from("Summarization failed: ") + &provider_failure)
    );
    let compaction_notices = take_notice_count();
    let branch_error = session
        .navigate_tree(
            &first_message,
            NavigateTreeOptions {
                summarize: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect_err("branch summary provider error");
    assert_eq!(branch_error.message(), &provider_failure);
    let branch_notices = take_notice_count();

    let diagnostics = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    let retry_requests: Vec<_> = diagnostics
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("diagnostic record"))
        .filter(|record| record["retryLayer"] == "provider")
        .map(|record| record["logicalRequestNumber"].as_u64().expect("logical request number"))
        .collect();
    let request_count = fixture.calls.load(Ordering::SeqCst) as u64;
    assert_eq!(retry_requests, (1..=request_count).collect::<Vec<_>>());
    assert_eq!(
        [prompt_notices, compaction_notices, branch_notices],
        [2, 0, 0],
        "retry notices from ordinary prompts, manual compaction, and branch summarization"
    );
}

#[tokio::test]
async fn sdk_provider_diagnostics_session_retry_matches_frozen_sdk() {
    let fixture = provider_diagnostics_fixture("openai-codex-responses", false, false, true).await;
    fixture
        .session
        .prompt(DIAGNOSTICS_SENSITIVE, PromptOptions::default())
        .await
        .expect("provider errors should remain in the session state");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
    let final_error_preserved = serde_json::to_value(fixture.session.messages())
        .expect("session messages")
        .as_array()
        .and_then(|messages| messages.last())
        .is_some_and(|message| {
            message["stopReason"] == "error"
                && message["errorMessage"]
                    .as_str()
                    .is_some_and(|error| error.contains(DIAGNOSTICS_SENSITIVE))
        });
    assert!(final_error_preserved);

    let text = std::fs::read_to_string(&fixture.file).expect("diagnostics JSONL");
    assert!(!text.contains(DIAGNOSTICS_SENSITIVE));
    let native_records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic record"))
        .collect();
    assert_eq!(
        native_records
            .iter()
            .map(|record| record["phase"].as_str().expect("diagnostic phase"))
            .collect::<Vec<_>>(),
        ["error", "retry", "error"]
    );

    let mut oracle = oracle::TsOracle::spawn(
        "sdk-provider-diagnostics-oracle.ts",
        "packages/coding-agent/src/core/sdk.ts",
    );
    let source = oracle.request(&json!({}));
    assert_eq!(source["calls"], 2);
    assert_eq!(source["finalErrorContainsSensitive"], true);
    let source_records = source["records"].as_array().expect("source records").clone();
    let normalize = |mut records: Vec<serde_json::Value>| {
        for record in &mut records {
            let record = record.as_object_mut().expect("diagnostic records are objects");
            record.remove("timestamp");
            record.remove("sessionId");
        }
        records
    };
    assert_eq!(normalize(native_records), normalize(source_records));
}

#[tokio::test]
async fn sdk_provider_diagnostics_skip_other_apis_and_contain_write_failures() {
    let unsupported = provider_diagnostics_fixture("openai-completions", false, false, false).await;
    let stream = (unsupported.session.agent().stream_fn())(
        unsupported.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("unsupported diagnostics stream");
    stream.result().await.expect("provider error result");
    assert!(!unsupported.file.exists());
    drop(unsupported);

    let blocked = provider_diagnostics_fixture("openai-codex-responses", false, true, false).await;
    let stream = (blocked.session.agent().stream_fn())(
        blocked.model.clone(),
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("blocked diagnostics stream");
    let message = stream.result().await.expect("provider error result");
    assert!(
        message
            .error_message
            .as_ref()
            .is_some_and(|text| encode_node_utf8(text).contains(DIAGNOSTICS_SENSITIVE))
    );
    assert!(!blocked.file.exists());
}

use crate::shared_oracle as oracle;

#[tokio::test]
async fn stream_function_merges_auth_request_environment_headers_and_cwd_like_frozen() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let faux = faux();
    let auth = AuthStorage::in_memory(serde_json::Map::from_iter([(
        "faux".to_owned(),
        json!({"type":"api_key","key":"faux-key","env":{"AUTH":"auth","SHARED":"auth"}}),
    )]));
    let registry = ModelRegistry::in_memory(auth).unwrap();
    scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    let mut model = faux.get_model(None).unwrap();
    model.base_url = "https://opencode.ai/v1".into();
    model.headers = Some(
        [
            ("x-auth".to_owned(), "auth".into()),
            ("x-conflict".to_owned(), "auth".into()),
        ]
        .into_iter()
        .collect(),
    );
    let captured = Arc::new(Mutex::new(None));
    let captured_options = Arc::clone(&captured);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |_, options, _, _| {
            *captured_options.lock().unwrap() = options;
            Box::pin(async { Ok(faux_assistant_message("ok", Default::default())) })
        },
    ))]);
    let session = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model: Some(model.clone()),
        model_registry: Some(registry),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(Default::default(), Default::default()),
        ))),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    let request = json!({"id":1,"cwd":cwd,"options":{"sessionId":"wire-session","cwd":"ignored-cwd","headers":{"x-conflict":"request","x-request":"request"},"env":{"SHARED":"request","REQUEST":"request"}}});
    let mut oracle = oracle::TsOracle::spawn("sdk-stream-options-oracle.ts", "packages/coding-agent/src/core/sdk.ts");
    let expected = oracle.request(&request);
    let mut options = SimpleStreamOptions::default();
    options.stream.session_id = Some("wire-session".into());
    options.stream.cwd = Some("ignored-cwd".into());
    options.stream.request.headers = Some(
        [
            ("x-conflict".to_owned(), Some("request".into())),
            ("x-request".to_owned(), Some("request".into())),
        ]
        .into_iter()
        .collect(),
    );
    options.stream.request.env = Some(
        [
            ("SHARED".to_owned(), "request".into()),
            ("REQUEST".to_owned(), "request".into()),
        ]
        .into_iter()
        .collect(),
    );
    let stream = (session.agent().stream_fn())(
        model,
        Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        options,
    )
    .await
    .unwrap();
    stream.result().await.unwrap();
    let options = captured.lock().unwrap().clone().unwrap();
    assert_eq!(
        json!({"id":1,"cwd":options.stream.cwd,"headers":options.stream.request.headers,"env":options.stream.request.env,"apiKey":options.stream.request.api_key}),
        expected
    );
}

#[tokio::test]
async fn pool_members_use_the_sdk_auth_headers_and_session_path() {
    use pi_ai::request::SimpleStreamOptions;

    const API: &str = "sdk-pool-fixture-api";
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let registry = create_header_pool_registry(temp.path(), API);
    let captured: Arc<Mutex<Vec<CapturedPoolRequest>>> = Arc::new(Mutex::new(Vec::new()));
    register_header_pool_capture(&registry, API, &captured);
    let pool = registry.find("pool", "flash").unwrap();
    let session_manager = SessionManager::in_memory(Some(&cwd), None).unwrap();
    let session = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: Some(pool.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;

    let mut options = SimpleStreamOptions::default();
    options.stream.session_id = Some("pool-session".into());
    options.stream.request.headers = Some([("x-caller".to_owned(), Some("caller".into()))].into());
    options.stream.request.env = Some(
        [
            ("SHARED".to_owned(), "caller".into()),
            ("CALLER".to_owned(), "caller".into()),
        ]
        .into(),
    );
    let stream = (session.agent().stream_fn())(
        pool,
        pi_ai::types::Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        options,
    )
    .await
    .unwrap();
    let result = stream.result().await.unwrap();

    assert_eq!(result.provider, "pool-second");
    let calls = captured.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "pool-first");
    assert_eq!(calls[0].1.as_ref(), Some(&JsString::from("first-key")));
    assert_eq!(calls[1].0, "pool-second");
    assert_eq!(calls[1].1.as_ref(), Some(&JsString::from("second-key")));
    for call in calls.iter() {
        assert_eq!(
            call.2.as_ref().and_then(|headers| headers.get("x-caller")),
            Some(&Some("caller".into()))
        );
        assert!(call.2.as_ref().is_some_and(|headers| headers.contains_key("x-member")));
        assert_eq!(
            call.3.as_ref().and_then(|env| env.get("SHARED")),
            Some(&JsString::from("caller"))
        );
        assert!(call.3.as_ref().is_some_and(|env| env.contains_key("MEMBER")));
        assert_eq!(
            call.3.as_ref().and_then(|env| env.get("CALLER")),
            Some(&JsString::from("caller"))
        );
        assert_eq!(call.4.as_ref(), Some(&JsString::from("pool-session")));
    }
    drop(calls);
    session.dispose();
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
                        options.stream.session_id.clone(),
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

#[tokio::test]
async fn sdk_pool_uses_provider_retry_delay_cap_before_member_selection() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (_temp, _pool, session) = retry_cap_pool_session("sdk-pool-prompt-retry-cap-api", &calls).await;

    session.prompt("first request", PromptOptions::default()).await.unwrap();
    let first_prompt_calls = calls.lock().unwrap().clone();
    assert_eq!(first_prompt_calls.first().map(String::as_str), Some("pool-first"));
    assert_eq!(
        first_prompt_calls
            .iter()
            .filter(|provider| provider.as_str() == "pool-first")
            .count(),
        1
    );
    assert!(first_prompt_calls.iter().any(|provider| provider == "pool-second"));

    tokio::time::sleep(std::time::Duration::from_millis(70)).await;
    session
        .prompt("request after cooldown", PromptOptions::default())
        .await
        .unwrap();
    let calls_after_cooldown = calls.lock().unwrap();
    assert!(calls_after_cooldown.len() > first_prompt_calls.len());
    assert_eq!(
        calls_after_cooldown
            .iter()
            .filter(|provider| provider.as_str() == "pool-first")
            .count(),
        1
    );
    assert!(
        calls_after_cooldown[first_prompt_calls.len()..]
            .iter()
            .all(|provider| provider == "pool-second")
    );
    drop(calls_after_cooldown);
    session.dispose();
}

/// Frozen SDK `streamFn` defaults a pool request's `maxRetryDelayMs` from settings, so callers that bypass
/// the Agent (manual compaction) also treat an over-cap member retry as exhausted.
#[tokio::test]
async fn sdk_stream_fn_applies_the_pool_retry_cap_without_caller_options() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let calls = Arc::new(Mutex::new(Vec::new()));
    let (_temp, pool, session) = retry_cap_pool_session("sdk-pool-stream-retry-cap-api", &calls).await;
    let stream_fn = session.agent().stream_fn();
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    for _ in 0..2 {
        let stream = stream_fn(pool.clone(), context.clone(), SimpleStreamOptions::default())
            .await
            .unwrap();
        stream.result().await.unwrap();
        // Past the 40 ms throttle cooldown; only the over-cap exhaustion cooldown still skips pool-first.
        tokio::time::sleep(std::time::Duration::from_millis(70)).await;
    }
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-second"]);
    session.dispose();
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
                            AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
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
                        message.model = model.id.clone();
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

#[tokio::test]
async fn stream_function_forwards_websocket_connect_timeout_from_settings() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let captured = Arc::new(Mutex::new(None));
    let captured_options = Arc::clone(&captured);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |_context, options, _state, _model| {
            *captured_options.lock().unwrap() = options;
            Box::pin(async { Ok(faux_assistant_message("ok", FauxAssistantMessageOptions::default())) })
        },
    ))]);
    let mut settings = serde_json::Map::new();
    settings.insert("websocketConnectTimeoutMs".to_owned(), json!(1234));
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(
                settings
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Default::default(),
            ),
        ))),
        ..Default::default()
    })
    .await
    .expect("session");

    let stream = (result.session.agent().stream_fn())(
        model,
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await
    .expect("stream acquisition");
    stream.result().await.expect("stream result");
    assert_eq!(
        captured
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|options| options.stream.websocket_connect_timeout_ms),
        Some(1234.0)
    );
}

#[tokio::test]
async fn stream_function_fails_when_the_websocket_connect_timeout_setting_is_invalid() {
    use pi_ai::request::SimpleStreamOptions;
    use pi_ai::types::Context;

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let mut settings = serde_json::Map::new();
    settings.insert("websocketConnectTimeoutMs".to_owned(), json!("bad"));
    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model.clone()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        settings_manager: Some(Arc::new(Mutex::new(
            pi_coding_agent::core::settings_manager::SettingsManager::in_memory(
                settings
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Default::default(),
            ),
        ))),
        ..Default::default()
    })
    .await
    .expect("session");

    let stream = (result.session.agent().stream_fn())(
        model,
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .await;
    let failure = stream.err().expect("invalid setting must reject acquisition");
    assert_eq!(failure.message(), "Invalid websocketConnectTimeoutMs setting: bad");
}

#[tokio::test]
async fn create_agent_session_forwards_observer_coordination_options() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let store = std::sync::Arc::new(pi_coding_agent::core::multi_agent_store::MultiAgentStore::new(
        pi_coding_agent::core::multi_agent_store::MultiAgentStoreOptions::default(),
    ));
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        multi_agent_store: Some(store),
        disable_runtime_coordination_inbound: true,
        ..Default::default()
    })
    .await
    .expect("session");
    assert!(result.session.runtime_coordination_inbound_disabled());
}

#[tokio::test]
async fn create_agent_session_forwards_multi_agent_identity_to_extensions() {
    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        multi_agent_agent_id: Some(JsString::from("agent_child")),
        multi_agent_parent_session_id: Some(JsString::from("parent-session")),
        multi_agent_requires_agent_id: true,
        multi_agent_runtime_role: Some(pi_coding_agent::core::agent_session::MultiAgentRuntimeRole::Child),
        ..Default::default()
    })
    .await
    .expect("session");
    let context = result.session.extension_runner().create_context();
    assert_eq!(
        context.multi_agent_agent_id().expect("agent id"),
        Some(JsString::from("agent_child".to_owned()))
    );
    assert_eq!(
        context.multi_agent_parent_session_id().expect("parent session"),
        Some(JsString::from("parent-session".to_owned()))
    );
    assert!(context.multi_agent_requires_agent_id().expect("requires agent id"));
}

#[tokio::test]
async fn session_role_controls_spawn_agent_delegation_prompt() {
    use pi_coding_agent::core::agent_session::MultiAgentRuntimeRole;
    use pi_coding_agent::core::extensions::types::ToolDefinition;
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};

    for (agent_id, requires_id) in [(None, false), (Some("child"), false), (None, true)] {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_str().unwrap();
        let faux = faux();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir(&agent_dir).unwrap();
        let manager = SessionManager::in_memory(Some(&cwd.into()), None).unwrap();
        let spawn_tool = ToolDefinition {
            name: "spawn_agent".into(),
            label: "Spawn Agent".into(),
            description: "Spawn a fixture agent".into(),
            parameters: json!({"type":"object","properties":{}}),
            prompt_snippet: None,
            prompt_guidelines: None,
            approval_required: None,
            approval_kind: None,
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute: Arc::new(|_, _, _, _, _| {
                Box::pin(async { Ok(pi_coding_agent::core::tools::result::text_result("ok", JsValue::Null)) })
            }),
            render_call: None,
            render_result: None,
        };
        let child = agent_id.is_some() || requires_id;
        let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
            cwd: Some(cwd.into()),
            agent_dir: Some(agent_dir.to_str().unwrap().into()),
            model_registry: Some(faux_runtime(&faux).await),
            model: faux.get_model(None),
            resource_loader: Some(StaticResourceLoader::new()),
            session_manager: Some(manager),
            custom_tool_definitions: vec![spawn_tool],
            tools: Some(vec!["spawn_agent".into()]),
            multi_agent_agent_id: agent_id.map(JsString::from),
            multi_agent_requires_agent_id: requires_id,
            multi_agent_runtime_role: child.then_some(MultiAgentRuntimeRole::Child),
            multi_agent_store: child.then(|| Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(result.session.get_active_tool_names(), ["spawn_agent", "end_turn"]);
        let prompt = result.session.system_prompt();
        assert!(prompt.contains("agentType \"explore\""));
        for agent in ["implement", "verifier", "documentation-update", "reviewer"] {
            assert_eq!(prompt.contains(format!("agentType \"{agent}\"")), !child);
        }
        assert_eq!(prompt.contains("still use a verifier"), !child);
        result.session.dispose();
    }
}

#[tokio::test]
async fn create_agent_session_wires_extension_provider_hooks() {
    use pi_coding_agent::core::extensions::{
        AfterProviderResponseEvent, BoxFuture, ContextEvent, ContextEventResult, ExtensionContext, HandlerError,
        LoadExtensionsResult,
    };

    let temp = tempfile::tempdir().expect("temp dir");
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_context = Arc::new(Mutex::new(Vec::<String>::new()));

    let context_recorder = Arc::clone(&seen_context);
    faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
        move |context, _options, _state, _model| {
            let recorder = Arc::clone(&context_recorder);
            Box::pin(async move {
                let serialized = serde_json::to_string(&context.messages).expect("context serializes");
                recorder.lock().unwrap().push(serialized);
                Ok(faux_assistant_message("hooked", FauxAssistantMessageOptions::default()))
            })
        },
    ))]);

    let extension_runtime = extensions_support::runtime();
    let extension_cwd = temp.path().display().to_string();
    let extension = {
        let logs = Arc::clone(&logs);
        extensions_support::extension(&extension_runtime, &extension_cwd, "<inline:hooks>", move |api| {
            let response_logs = Arc::clone(&logs);
            api.on_after_provider_response(move |event: AfterProviderResponseEvent, _context: ExtensionContext| {
                let logs = Arc::clone(&response_logs);
                Box::pin(async move {
                    logs.lock().unwrap().push(format!("response:{}", event.status));
                    Ok(None)
                }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
            })
            .expect("response handler");

            let context_logs = Arc::clone(&logs);
            api.on_context(move |event: ContextEvent, _context: ExtensionContext| {
                let logs = Arc::clone(&context_logs);
                Box::pin(async move {
                    logs.lock().unwrap().push(format!("context:{}", event.messages.len()));
                    let mut messages = event.messages;
                    messages.push(extensions_support::custom_message_with("custom", "hook", "injected", 7));
                    Ok(Some(ContextEventResult {
                        messages: Some(messages),
                    }))
                }) as BoxFuture<'static, Result<Option<ContextEventResult>, HandlerError>>
            })
            .expect("context handler");
        })
        .await
    };

    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    });
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut session_manager = SessionManager::create(
        &JsString::from(&temp.path().display().to_string()),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .expect("session manager");
    let control_db = temp.path().join("control.db").display().to_string();
    session_manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(temp.path().display().to_string())),
        agent_dir: Some(JsString::from(temp.path().display().to_string())),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(loader),
        session_manager: Some(session_manager),
        ..Default::default()
    })
    .await
    .expect("session");

    result
        .session
        .prompt("hi", PromptOptions::default())
        .await
        .expect("prompt");

    let logs = logs.lock().unwrap().clone();
    assert!(
        logs.iter().any(|entry| entry == "response:200"),
        "after_provider_response must observe the provider status: {logs:?}"
    );
    assert!(
        logs.iter().any(|entry| entry == "context:1"),
        "transformContext must see the user message: {logs:?}"
    );
    let contexts = seen_context.lock().unwrap().clone();
    assert!(
        contexts.iter().any(|context| context.contains("injected")),
        "the context patch must reach the provider request: {contexts:?}"
    );
}

#[tokio::test]
async fn custom_provider_response_preserves_header_order_through_sdk_and_json() {
    use pi_coding_agent::core::extensions::LoadExtensionsResult;

    let temp = tempfile::tempdir().unwrap();
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let mut model = faux.get_model(None).unwrap();
    model.provider = "ordered-custom".to_owned();
    let expected_model = format!("{}:{}", model.provider, model.id);
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let before_request_models = Arc::new(Mutex::new(Vec::<String>::new()));
    let extension_runtime = extensions_support::runtime();
    let extension_cwd = temp.path().display().to_string();
    let extension = ordered_header_extension(
        &extension_runtime,
        &extension_cwd,
        &model,
        &observed,
        &before_request_models,
    )
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    });
    let session_dir = temp.path().join("sessions").display().to_string();
    let mut manager = SessionManager::create(
        &JsString::from(&extension_cwd),
        Some(&JsString::from(&session_dir)),
        None,
    )
    .unwrap();
    manager
        .set_metadata_control_db_path(
            Some(&JsString::from(&temp.path().join("control.db").display().to_string())),
            Default::default(),
        )
        .unwrap();
    let result = pi_coding_agent::core::sdk::create_agent_session(CreateAgentSessionOptions {
        cwd: Some(JsString::from(extension_cwd.clone())),
        agent_dir: Some(JsString::from(extension_cwd)),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(loader),
        session_manager: Some(manager),
        ..Default::default()
    })
    .await
    .unwrap();
    result.session.prompt("hi", PromptOptions::default()).await.unwrap();
    let received_models = before_request_models.lock().unwrap().clone();
    assert!(
        !received_models.is_empty(),
        "SDK must emit before_provider_request through onPayload",
    );
    assert!(
        received_models.iter().all(|model| model == &expected_model),
        "onPayload must forward the provider model to before_provider_request: {received_models:?}",
    );
    let observed = observed.lock().unwrap();
    assert!(!observed.is_empty());
    // JSON.stringify({"z-first": ..., "a-second": ...}) in pinned TS preserves this order.
    assert_eq!(
        observed[0],
        r#"{"z-first":"last alphabetically","a-second":"first alphabetically"}"#
    );
    assert!(observed[1].contains(&format!(r#""headers":{}"#, observed[0])));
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
#[path = "support/oracle.rs"]
pub mod shared_oracle;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

/// Frozen `options.agentDir ? resolvePath(...) : getDefaultAgentDir()`: an empty string is the default.
#[test]
fn empty_agent_dir_option_uses_the_default_agent_directory() {
    let agent = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let output = env_probe::run_probe(
        "empty_agent_dir_probe_child",
        &[
            ("PI_CODING_AGENT_DIR", agent.path().as_os_str().to_owned()),
            ("PI_SDK_PROBE_CWD", project.path().as_os_str().to_owned()),
            ("PI_CODING_AGENT_STATE_DIR", agent.path().join("state").into_os_string()),
            ("HOME", agent.path().as_os_str().to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let session_dir = stdout
        .lines()
        .find_map(|line| line.split_once("SESSION_DIR=").map(|(_, dir)| dir))
        .expect("probe prints the session dir");
    assert!(
        session_dir.starts_with(&agent.path().join("sessions").display().to_string()),
        "{session_dir}"
    );
}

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
