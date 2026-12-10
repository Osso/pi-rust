//! Ports `packages/coding-agent/test/model-resolver.test.ts`.

use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::Model;
use pi_coding_agent::core::model_resolver::{
    DEFAULT_MODEL_PER_PROVIDER, FindInitialModelOptions, ModelResolverRegistry, ParseModelPatternOptions,
    ResolveCliModelOptions, ResolveModelScopeOptions, ScopedModel, default_model_for_provider,
    find_exact_model_reference_match, find_initial_model, parse_model_pattern, resolve_cli_model,
    resolve_model_scope_from_models, resolve_model_scope_with_diagnostics,
};
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn model(provider: &str, id: &str, name: &str) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": name,
        "api": "anthropic-messages",
        "provider": provider,
        "baseUrl": "https://example.test/v1",
        "reasoning": true,
        "input": ["text"],
        "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 1},
        "contextWindow": 128000,
        "maxTokens": 8192,
    }))
    .unwrap()
}

fn mock_models() -> Vec<Model> {
    vec![
        model("anthropic", "claude-sonnet-4-5", "Claude Sonnet 4.5"),
        model("openai", "gpt-4o", "GPT-4o"),
    ]
}

fn openrouter_models() -> Vec<Model> {
    vec![
        model("openrouter", "qwen/qwen3-coder:exacto", "Qwen3 Coder Exacto"),
        model("openrouter", "openai/gpt-4o:extended", "GPT-4o Extended"),
    ]
}

fn all_models() -> Vec<Model> {
    let mut models = mock_models();
    models.extend(openrouter_models());
    models
}

fn pattern(pattern: &str, models: &[Model]) -> (Option<String>, Option<ThinkingLevel>, Option<JsString>) {
    let result = parse_model_pattern(&JsString::from(pattern), models, ParseModelPatternOptions::default());
    (
        result.model.map(|model| model.id),
        result.thinking_level,
        result.warning,
    )
}

struct StubRuntime {
    models: Vec<Model>,
    available: Option<Vec<Model>>,
    authenticated: Vec<&'static str>,
    disabled_models: Vec<(String, String)>,
    disabled_model_ids: Vec<String>,
}

impl ModelResolverRegistry for StubRuntime {
    fn get_all(&self) -> Vec<Model> {
        self.models.clone()
    }

    fn get_available(&self) -> Result<Vec<Model>, pi_js_compat::node_error::NativeNodeError> {
        Ok(self.available.clone().unwrap_or_else(|| self.models.clone()))
    }

    fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
        self.models
            .iter()
            .find(|model| model.provider == provider && model.id == model_id)
            .cloned()
    }

    fn has_configured_auth(&self, model: &Model) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        let provider = model.provider.as_str();
        Ok(self.authenticated.contains(&provider))
    }

    fn is_model_disabled(&self, provider: &str, model_id: &str) -> bool {
        self.disabled_models
            .iter()
            .any(|(disabled_provider, disabled_id)| disabled_provider == provider && disabled_id == model_id)
    }

    fn has_disabled_model_id(&self, model_id: &str) -> bool {
        self.disabled_model_ids
            .iter()
            .any(|disabled_id| disabled_id == model_id)
    }
}

fn stub(models: Vec<Model>, authenticated: Vec<&'static str>) -> StubRuntime {
    StubRuntime {
        models,
        available: None,
        authenticated,
        disabled_models: Vec::new(),
        disabled_model_ids: Vec::new(),
    }
}

fn cli(
    options: ResolveCliModelOptions,
    runtime: &dyn ModelResolverRegistry,
) -> (Option<String>, Option<String>, Option<ThinkingLevel>, Option<JsString>) {
    let result = resolve_cli_model(&options, runtime).unwrap();
    (
        result.model.as_ref().map(|model| model.provider.clone()),
        result.model.map(|model| model.id),
        result.thinking_level,
        result.error,
    )
}

fn neuralwatt_models() -> Vec<Model> {
    let mut models = all_models();
    models.push(model("neuralwatt", "some-base-model", "Some Base Model"));
    models
}

fn scoped(model: Model, thinking: Option<ThinkingLevel>) -> ScopedModel {
    ScopedModel {
        model,
        thinking_level: thinking,
    }
}

#[path = "model_resolver/part_1.rs"]
mod part_1;

#[path = "model_resolver/part_2.rs"]
mod part_2;
