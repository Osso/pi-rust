use pi_ai::types::Model;
use pi_coding_agent::core::model_resolver::{FindInitialModelOptions, ModelResolverRegistry, find_initial_model};
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn model(provider: &str, id: &str, name: &str, reasoning: bool) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": name,
        "api": "anthropic-messages",
        "provider": provider,
        "baseUrl": "https://example.test/v1",
        "reasoning": reasoning,
        "input": ["text"],
        "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 1},
        "contextWindow": 128000,
        "maxTokens": 8192,
    }))
    .unwrap()
}

struct StubRuntime {
    models: Vec<Model>,
    available: Vec<Model>,
    authenticated: Vec<String>,
}

impl ModelResolverRegistry for StubRuntime {
    fn get_all(&self) -> Vec<Model> {
        self.models.clone()
    }

    fn get_available(&self) -> Result<Vec<Model>, pi_js_compat::node_error::NativeNodeError> {
        Ok(self.available.clone())
    }

    fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
        self.models
            .iter()
            .find(|model| model.provider == provider && model.id == model_id)
            .cloned()
    }

    fn has_configured_auth(&self, model: &Model) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        let provider = model.provider.as_str();
        Ok(self.authenticated.iter().any(|authenticated| authenticated == provider))
    }

    fn is_model_disabled(&self, _provider: &str, _model_id: &str) -> bool {
        false
    }

    fn has_disabled_model_id(&self, _model_id: &str) -> bool {
        false
    }
}

#[tokio::test]
async fn continuing_session_does_not_choose_an_arbitrary_available_model() {
    let available_model = model("opencode-go", "kimi-k2.6", "Kimi K2.6", true);
    let registry = StubRuntime {
        models: vec![available_model.clone()],
        available: vec![available_model],
        authenticated: vec!["opencode-go".to_owned()],
    };
    for (default_provider, default_model_id, expected_message) in [
        (
            None,
            None,
            "Could not restore a model: the session records none and no default model is set. Select a model.",
        ),
        (
            Some("proxy".to_owned()),
            Some("gpt-6.2-sol".to_owned()),
            "Could not restore a model: the session records none and the default model proxy/gpt-6.2-sol is not available. Select a model.",
        ),
    ] {
        let result = find_initial_model(
            &FindInitialModelOptions {
                is_continuing: true,
                default_provider,
                default_model_id,
                ..Default::default()
            },
            &registry,
        )
        .await
        .unwrap();
        assert!(result.model.is_none());
        assert_eq!(result.fallback_message, Some(JsString::from(expected_message)));
    }

    let result = find_initial_model(
        &FindInitialModelOptions {
            is_continuing: true,
            default_provider: Some("opencode-go".into()),
            default_model_id: Some("kimi-k2.6".into()),
            ..Default::default()
        },
        &registry,
    )
    .await
    .unwrap();
    assert_eq!(result.model, registry.available.first().cloned());
    assert!(result.fallback_message.is_none());
}
