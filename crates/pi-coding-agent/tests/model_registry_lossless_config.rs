use pi_coding_agent::core::{
    auth_storage::AuthStorage,
    model_registry::{ModelRegistry, ProviderConfigInput},
};
use pi_js_compat::{
    js_json,
    js_json::{JsString, JsValue},
};

#[test]
fn opaque_model_input_rejects_unpaired_identifiers_without_replacement() {
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory([] as [(&str, JsValue); 0])).unwrap();
    let model = registry.find("anthropic", "claude-opus-4-8").unwrap();
    for (field, prefix, unit) in [("provider", "anthropic", 0xd800), ("id", "claude-opus-4-8", 0xdc00)] {
        let raw = JsString::from(prefix) + JsString::from_utf16(vec![unit]);
        let mut value = js_json::to_value(&model).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert(field.into(), JsValue::String(raw.clone()));
        assert!(
            js_json::from_value::<pi_ai::types::Model>(&value).is_err(),
            "opaque scalar approval rejects {field}"
        );
        assert_eq!(value.get(field).and_then(JsValue::as_string), Some(&raw));
    }
    assert_eq!(registry.find("anthropic", "claude-opus-4-8"), Some(model));
}

#[tokio::test]
async fn unregister_removes_registered_models_and_auth_without_touching_builtins() {
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory([] as [(&str, JsValue); 0])).unwrap();
    let builtin = registry.find("anthropic", "claude-opus-4-8").unwrap();
    let mut custom = builtin.clone();
    custom.id = "q15-registered".into();
    custom.provider = "q15-registration".into();
    registry
        .register_provider(
            "q15-registration",
            ProviderConfigInput {
                api: Some(custom.api.clone()),
                base_url: Some(custom.base_url.clone()),
                api_key: Some("registered-key".into()),
                models: Some(vec![custom.clone().into()]),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        registry.find("q15-registration", "q15-registered"),
        Some(custom.clone())
    );
    assert!(registry.has_configured_auth(&custom).unwrap());
    assert_eq!(
        registry.get_api_key_for_provider("q15-registration").await.unwrap(),
        Some("registered-key".into())
    );
    registry.unregister_provider("q15-registration").unwrap();
    assert!(registry.find("q15-registration", "q15-registered").is_none());
    assert!(!registry.has_configured_auth(&custom).unwrap());
    assert_eq!(
        registry.get_api_key_for_provider("q15-registration").await.unwrap(),
        None
    );
    assert_eq!(registry.find("anthropic", "claude-opus-4-8"), Some(builtin));
}
