use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput, ResolvedRequestAuth};
use pi_js_compat::{
    js_json,
    js_json::{JsString, JsValue},
};

const PROVIDER: &str = "registry-model-input";

fn model_definition() -> JsValue {
    js_json!({"id":"one","name":"One","reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":128,"maxTokens":32})
}

fn provider_config() -> ProviderConfigInput {
    ProviderConfigInput {
        api: Some("openai-completions".into()),
        base_url: Some("https://provider.invalid".into()),
        api_key: Some("fixture-key".into()),
        models: Some(vec![js_json::from_value(&model_definition()).unwrap()]),
        ..Default::default()
    }
}

#[test]
fn rejected_model_endpoint_does_not_poison_registered_config_or_refresh() {
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    registry.register_provider(PROVIDER, provider_config()).unwrap();
    let mut invalid = provider_config();
    invalid.name = Some("Rejected update".into());
    invalid.models.as_mut().unwrap()[0].base_url = Some("".into());
    let error = registry.register_provider(PROVIDER, invalid).unwrap_err();
    assert_eq!(
        error.message,
        "Provider registry-model-input: \"baseUrl\" is required when defining models."
    );
    assert_eq!(registry.get_provider_display_name(PROVIDER), PROVIDER);
    registry.refresh().unwrap();
    assert_eq!(
        registry.find(PROVIDER, "one").unwrap().base_url,
        "https://provider.invalid"
    );
}

#[tokio::test]
async fn headers_only_update_keeps_the_registered_api_key() {
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    registry.register_provider(PROVIDER, provider_config()).unwrap();
    registry
        .register_provider(
            PROVIDER,
            ProviderConfigInput {
                headers: Some([("x-proxy".to_owned(), "enabled".into())].into()),
                ..Default::default()
            },
        )
        .unwrap();

    let model = registry.find(PROVIDER, "one").unwrap();
    assert!(registry.get_available().unwrap().contains(&model));
    let ResolvedRequestAuth::Ok { api_key, headers, .. } = registry.get_api_key_and_headers(&model).await.unwrap()
    else {
        panic!("merged registration must retain request auth");
    };
    assert_eq!(api_key.as_ref(), Some(&JsString::from("fixture-key")));
    assert_eq!(headers.unwrap().get("x-proxy"), Some(&Some(JsString::from("enabled"))));
}

#[test]
fn refresh_keeps_the_api_providers_of_other_registries() {
    use pi_coding_agent::core::auth_storage::AuthStorage;
    use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput};

    let registry_with_api = |api: &str| {
        let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
        let config = ProviderConfigInput {
            api: Some(api.into()),
            stream_simple: Some(std::sync::Arc::new(|_, _, _| {
                Err(pi_ai::request::CallbackError::new("not called"))
            })),
            ..Default::default()
        };
        registry.register_provider("shared-name", config).unwrap();
        registry
    };
    let refreshed = registry_with_api("refreshed-registry-api");
    let _other = registry_with_api("other-registry-api");

    refreshed.refresh().unwrap();
    assert!(pi_ai::compat::get_api_provider("other-registry-api").is_some());
    assert!(pi_ai::compat::get_api_provider("refreshed-registry-api").is_some());

    refreshed.unregister_provider("shared-name").unwrap();
    assert!(pi_ai::compat::get_api_provider("refreshed-registry-api").is_none());
    assert!(pi_ai::compat::get_api_provider("other-registry-api").is_some());
}
