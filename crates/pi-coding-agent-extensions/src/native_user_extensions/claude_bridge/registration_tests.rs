use super::*;
use crate::core::extensions::ExtensionRegistry;
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions, ResourceLoader};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};

fn register(registry: &mut ExtensionRegistry) {
    register_with_ownership(registry, Arc::new(ownership::Ownership::default()));
}

#[tokio::test]
async fn claude_bridge_usage_events_are_claimed_without_overwriting_an_earlier_claim() {
    use crate::core::event_bus::{EventBus, EventBusController, EventRequest};
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".pi")).unwrap();
    std::fs::write(
        dir.path().join(".pi/claude-bridge.json"),
        r#"{"provider":{"accountProfiles":[]}}"#,
    )
    .unwrap();
    let mut registry = ExtensionRegistry::new();
    register(&mut registry);
    let bus = Arc::new(EventBusController::new());
    let loaded = registry
        .load_extensions(
            &["<native:pi-claude-bridge>".into()],
            &JsString::from(dir.path().to_str().unwrap()),
            Some(bus.clone()),
            None,
        )
        .await
        .unwrap();
    assert!(loaded.errors.is_empty());
    let mut all = EventRequest::new(JsValue::Null);
    assert!(
        bus.emit_request(&"claude-bridge:usage-all-request".into(), &mut all)
            .is_empty()
    );
    let response = all.response.expect("usage-all handler claims request").await.unwrap();
    assert_eq!(response, JsValue::Array(Vec::new()));
    let mut single = EventRequest::new(JsValue::object([("args", JsValue::String("reset".into()))]));
    bus.emit_request(&"claude-bridge:usage-request".into(), &mut single);
    assert!(
        single.response.is_some(),
        "single usage request is claimed synchronously"
    );
    let mut claimed = EventRequest::new(JsValue::Null);
    claimed.response = Some(Box::pin(async { Ok(JsValue::String("previous claim".into())) }));
    bus.emit_request(&"claude-bridge:usage-all-request".into(), &mut claimed);
    assert_eq!(
        claimed.response.unwrap().await.unwrap(),
        JsValue::String("previous claim".into())
    );
}

#[tokio::test]
async fn claude_bridge_later_instances_defer_provider_registration_without_replacing_parent() {
    let dir = tempfile::tempdir().unwrap();
    let ownership = Arc::new(ownership::Ownership::default());
    let mut registry = ExtensionRegistry::new();
    registry.register_hidden(
        "<fixture:ownership>",
        Arc::new(move |pi| {
            let result = activate_with_ownership(pi, ownership.clone());
            Box::pin(async { result })
        }),
    );
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let first = registry
        .load_extensions(&["<fixture:ownership>".into()], &cwd, None, None)
        .await
        .unwrap();
    assert!(first.errors.is_empty());
    let pending = first.runtime.pending_provider_registrations();
    assert_eq!(pending.len(), 1);
    let parent_stream = pending[0].config.stream_simple.clone().unwrap();
    let second = registry
        .load_extensions(&["<fixture:ownership>".into()], &cwd, None, None)
        .await
        .unwrap();
    assert!(second.errors.is_empty());
    assert!(
        second.runtime.pending_provider_registrations().is_empty(),
        "a later instance must wait for its session registry"
    );
    let runner = lifecycle_tests::runner(dir.path(), second.clone(), None);
    let models = runner.create_context().model_registry().unwrap();
    models
        .register_provider("claude-bridge", pending[0].config.clone())
        .unwrap();
    let mut start = crate::core::extensions::types::ExtensionEvent::SessionStart(
        crate::core::extensions::types::SessionStartEvent {
            reason: crate::core::extensions::types::SessionStartReason::Startup,
            previous_session_file: None,
        },
    );
    runner.emit(&mut start).await;
    let config = models.get_provider("claude-bridge").unwrap();
    assert!(config.stream_simple.is_some(), "parent provider remains registered");
    let independent = registry
        .load_extensions(&["<fixture:ownership>".into()], &cwd, None, None)
        .await
        .unwrap();
    let runner = lifecycle_tests::runner(dir.path(), independent, None);
    assert!(
        runner
            .create_context()
            .model_registry()
            .unwrap()
            .get_provider("claude-bridge")
            .is_none()
    );
    runner.emit(&mut start).await;
    let independent = runner
        .create_context()
        .model_registry()
        .unwrap()
        .get_provider("claude-bridge")
        .expect("child independent registry receives its own provider");
    assert!(independent.stream_simple.is_some());
    drop(parent_stream);
}

#[tokio::test]
async fn claude_bridge_models_need_a_login_and_use_bridge_url_without_upstream_compat() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let mut registry = ExtensionRegistry::new();
    register(&mut registry);
    let loaded = registry
        .load_extensions(&["<native:pi-claude-bridge>".into()], &cwd, None, None)
        .await
        .unwrap();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    let runner = lifecycle_tests::runner(dir.path(), loaded, None);
    let registry = runner.create_context().model_registry().unwrap();
    let bridge_models = |registry: &crate::core::model_registry::ModelRegistry| {
        let available = registry.get_available().unwrap();
        available
            .into_iter()
            .filter(|model| model.provider == "claude-bridge")
            .count()
    };
    assert_eq!(bridge_models(&registry), 0, "no login: no bridge model is available");
    registry
        .auth_storage()
        .set("claude-bridge:default", credentials::test_login("fixture", 4e12))
        .unwrap();
    let available = registry.get_available().unwrap();

    let actual = ["claude-fable-5-2", "claude-sonnet-4-6"].map(|id| {
        let model = available
            .iter()
            .find(|model| model.provider == "claude-bridge" && model.id == id)
            .expect("bridge model must be available");
        let wire = pi_js_compat::js_json::to_value(model).unwrap();
        (wire.get("baseUrl").cloned(), wire.get("compat").cloned())
    });
    let expected = (Some(JsValue::String("claude-bridge".into())), None);
    assert_eq!(actual, [expected.clone(), expected]);
}

#[tokio::test]
async fn claude_bridge_settings_package_loads_hidden_native_factory_and_registers_models() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("pi/agent");
    let package = dir.path().join("Repos/pi-claude-bridge");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(agent.join("settings.json"), r#"{"packages":["../../Repos/pi-claude-bridge"],"enabledModels":["claude-bridge/claude-opus-5-5","claude-bridge/claude-haiku-5-5"]}"#).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"pi-claude-bridge","pi":{"extensions":["./src/index.ts"]}}"#,
    )
    .unwrap();
    std::fs::write(package.join("src/index.ts"), "").unwrap();
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let agent_dir = JsString::from(agent.to_str().unwrap());
    let settings = SettingsManager::create(
        &cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(true),
        },
    )
    .unwrap();
    let mut registry = ExtensionRegistry::new();
    register(&mut registry);
    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd,
        agent_dir,
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        extension_registry: Some(Arc::new(registry)),
        ..Default::default()
    })
    .unwrap();
    loader.reload().await.unwrap();
    let result = loader.get_extensions();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.extensions.len(), 1);
    let registrations = result.runtime.pending_provider_registrations();
    let provider = registrations
        .iter()
        .find(|p| p.name == "claude-bridge")
        .expect("native provider registered during activation");
    let models = provider.config.models.as_ref().unwrap();
    for id in ["claude-opus-5-5", "claude-haiku-5-5"] {
        assert!(models.iter().any(|m| m.id == id));
    }
    assert!(provider.config.stream_simple.is_some());
}

#[tokio::test]
async fn claude_bridge_accounts_are_offered_by_login_after_a_registry_reset() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".pi")).unwrap();
    std::fs::write(
        dir.path().join(".pi/claude-bridge.json"),
        r#"{"provider":{"accountProfiles":["login-work","login-gc"]}}"#,
    )
    .unwrap();
    let mut registry = ExtensionRegistry::new();
    register(&mut registry);
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let loaded = registry
        .load_extensions(&["<native:pi-claude-bridge>".into()], &cwd, None, None)
        .await
        .unwrap();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    let login_ids = || {
        pi_ai::oauth::get_oauth_providers()
            .iter()
            .map(|provider| (provider.id().to_owned(), provider.name().to_owned()))
            .filter(|(id, _)| id.starts_with("claude-bridge:login-"))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        (
            "claude-bridge:login-work".to_owned(),
            "Claude subscription (claude-bridge login-work)".to_owned(),
        ),
        (
            "claude-bridge:login-gc".to_owned(),
            "Claude subscription (claude-bridge login-gc)".to_owned(),
        ),
    ];
    assert_eq!(login_ids(), expected);

    for id in ["claude-bridge:login-work", "claude-bridge:login-gc"] {
        pi_ai::oauth::unregister_oauth_provider(id);
    }
    assert!(login_ids().is_empty());
    let runner = lifecycle_tests::runner(dir.path(), loaded, None);
    let mut start = crate::core::extensions::types::ExtensionEvent::SessionStart(
        crate::core::extensions::types::SessionStartEvent {
            reason: crate::core::extensions::types::SessionStartReason::Startup,
            previous_session_file: None,
        },
    );
    runner.emit(&mut start).await;
    assert_eq!(login_ids(), expected);
}
