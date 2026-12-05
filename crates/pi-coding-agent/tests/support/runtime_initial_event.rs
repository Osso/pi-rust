use super::*;
use pi_coding_agent::core::extensions::types::{SessionStartEvent, SessionStartReason};

#[tokio::test]
async fn convenience_factory_emits_the_requested_session_start_event() {
    use pi_coding_agent::core::agent_session_runtime::{DefaultRuntimeFactoryOptions, default_runtime_factory};
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().to_str().unwrap();
    let extension_runtime = create_extension_runtime();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    let extension = load_extension(&extension_runtime, cwd, "/fixture/initial-event.rs", move |api| {
        api.on_session_start(handler!(SessionStartEvent, [recorded], |event, _ctx| {
            recorded.lock().unwrap().push(event);
            Ok(None)
        }))
        .unwrap();
    })
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    });
    let model = faux_provider(RegisterFauxProviderOptions::default())
        .get_model(None)
        .unwrap();
    let factory = default_runtime_factory(DefaultRuntimeFactoryOptions {
        resource_loader: loader,
        model: Some(model),
        thinking_level: Some(ThinkingLevel::Off),
        scoped_models: Vec::new(),
        tools: Some(Vec::new()),
        exclude_tools: None,
        no_tools: None,
        permission_prompt_tool: None,
        custom_tools: Vec::new(),
        base_tools: Vec::new(),
    });
    let cwd = JsString::from(cwd);
    let event = SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: Some("previous.jsonl".into()),
    };
    let manager = SessionManager::in_memory(Some(&cwd), None).unwrap();
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, manager, None, Some(event.clone()))
        .await
        .unwrap();
    runtime
        .session()
        .bind_extensions(pi_coding_agent::core::agent_session::ExtensionBindings::default())
        .await
        .unwrap();
    assert_eq!(*events.lock().unwrap(), vec![event]);
    runtime.dispose().await.unwrap();
}
