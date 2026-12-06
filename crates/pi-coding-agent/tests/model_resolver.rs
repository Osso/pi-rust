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

#[test]
fn parse_simple_patterns() {
    assert_eq!(
        pattern("claude-sonnet-4-5", &all_models()).0.as_deref(),
        Some("claude-sonnet-4-5")
    );
    assert_eq!(pattern("sonnet", &all_models()).0.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(pattern("nonexistent", &all_models()), (None, None, None));
}

#[test]
fn parse_valid_thinking_levels() {
    assert_eq!(
        pattern("sonnet:high", &all_models()),
        (Some("claude-sonnet-4-5".to_owned()), Some(ThinkingLevel::High), None)
    );
    assert_eq!(
        pattern("gpt-4o:medium", &all_models()),
        (Some("gpt-4o".to_owned()), Some(ThinkingLevel::Medium), None)
    );
    for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"] {
        let result = pattern(&format!("sonnet:{level}"), &all_models());
        assert_eq!(result.0.as_deref(), Some("claude-sonnet-4-5"), "{level}");
        assert!(result.2.is_none(), "{level}");
    }
}

#[test]
fn parse_invalid_thinking_levels_warns() {
    let (model, thinking, warning) = pattern("sonnet:random", &all_models());
    assert_eq!(model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(thinking, None);
    let warning = warning.unwrap();
    assert!(warning.contains("Invalid thinking level"));
    assert!(warning.contains("random"));

    let (model, thinking, warning) = pattern("gpt-4o:invalid", &all_models());
    assert_eq!(model.as_deref(), Some("gpt-4o"));
    assert_eq!(thinking, None);
    assert!(warning.unwrap().contains("Invalid thinking level"));
}

#[test]
fn parse_openrouter_colon_ids() {
    assert_eq!(
        pattern("qwen/qwen3-coder:exacto", &all_models()),
        (Some("qwen/qwen3-coder:exacto".to_owned()), None, None)
    );
    let result = parse_model_pattern(
        &JsString::from("openrouter/qwen/qwen3-coder:exacto"),
        &all_models(),
        Default::default(),
    );
    assert_eq!(
        result.model.as_ref().map(|model| model.provider.as_str()),
        Some("openrouter")
    );
    assert_eq!(
        result.model.as_ref().map(|model| model.id.as_str()),
        Some("qwen/qwen3-coder:exacto")
    );
    assert_eq!(
        pattern("qwen/qwen3-coder:exacto:high", &all_models()),
        (
            Some("qwen/qwen3-coder:exacto".to_owned()),
            Some(ThinkingLevel::High),
            None
        )
    );
    assert_eq!(
        pattern("openrouter/qwen/qwen3-coder:exacto:high", &all_models()),
        (
            Some("qwen/qwen3-coder:exacto".to_owned()),
            Some(ThinkingLevel::High),
            None
        )
    );
    assert_eq!(
        pattern("openai/gpt-4o:extended", &all_models()),
        (Some("openai/gpt-4o:extended".to_owned()), None, None)
    );
}

#[test]
fn parse_invalid_thinking_levels_with_openrouter_ids() {
    let (model, thinking, warning) = pattern("qwen/qwen3-coder:exacto:random", &all_models());
    assert_eq!(model.as_deref(), Some("qwen/qwen3-coder:exacto"));
    assert_eq!(thinking, None);
    assert!(warning.unwrap().contains("random"));

    let (model, thinking, warning) = pattern("qwen/qwen3-coder:exacto:high:random", &all_models());
    assert_eq!(model.as_deref(), Some("qwen/qwen3-coder:exacto"));
    assert_eq!(thinking, None);
    assert!(warning.unwrap().contains("random"));
}

#[test]
fn parse_edge_cases() {
    assert!(pattern("", &all_models()).0.is_some());
    let (model, thinking, warning) = pattern("sonnet:", &all_models());
    assert_eq!(model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(thinking, None);
    assert!(warning.unwrap().contains("Invalid thinking level"));
}

#[test]
fn strict_mode_rejects_invalid_suffix() {
    let result = parse_model_pattern(
        &JsString::from("gpt-4o:extended"),
        &mock_models(),
        ParseModelPatternOptions {
            allow_invalid_thinking_level_fallback: Some(false),
        },
    );
    assert_eq!(result.model, None);
    assert_eq!(result.warning, None);
}

#[test]
fn exact_reference_rejects_ambiguity() {
    let models = vec![
        model("openai", "gpt-5.6-sol", "GPT 5.6 Sol"),
        model("openai-codex", "gpt-5.6-sol", "GPT 5.6 Sol"),
    ];
    assert!(find_exact_model_reference_match(&"gpt-5.6-sol".into(), &models).is_none());
    assert_eq!(
        find_exact_model_reference_match(&"openai-codex/gpt-5.6-sol".into(), &models).map(|model| model.provider),
        Some("openai-codex".to_owned())
    );
    assert!(find_exact_model_reference_match(&"   ".into(), &models).is_none());
}

#[test]
fn alias_preference_prefers_alias_over_dated_and_latest_alias_descending() {
    let models = vec![
        model("anthropic", "claude-sonnet-4-5-20250929", "Sonnet"),
        model("anthropic", "claude-sonnet-4-5", "Sonnet"),
        model("anthropic", "claude-sonnet-4-5-latest", "Sonnet"),
    ];
    let result = parse_model_pattern(&JsString::from("sonnet"), &models, Default::default());
    assert_eq!(
        result.model.map(|model| model.id),
        Some("claude-sonnet-4-5-latest".to_owned())
    );

    let dated_only = vec![
        model("anthropic", "claude-sonnet-4-5-20250929", "Sonnet"),
        model("anthropic", "claude-sonnet-4-5-20250101", "Sonnet"),
    ];
    let result = parse_model_pattern(&JsString::from("sonnet"), &dated_only, Default::default());
    assert_eq!(
        result.model.map(|model| model.id),
        Some("claude-sonnet-4-5-20250929".to_owned())
    );
}

#[test]
fn scope_diagnostics_match_the_source_order() {
    let result = resolve_model_scope_from_models(
        &[
            "sonnet:high".to_owned().into(),
            "gpt-4o:invalid".to_owned().into(),
            JsString::from("missing"),
        ],
        &all_models(),
    );
    assert_eq!(
        result
            .scoped_models
            .iter()
            .map(|scoped| scoped.model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["claude-sonnet-4-5", "gpt-4o"]
    );
    assert_eq!(result.scoped_models[0].thinking_level, Some(ThinkingLevel::High));
    assert_eq!(result.scoped_models[1].thinking_level, None);
    assert_eq!(result.diagnostics.len(), 2);
    assert_eq!(
        result.diagnostics[0].message,
        "Invalid thinking level \"invalid\" in pattern \"gpt-4o:invalid\". Using default instead."
    );
    assert_eq!(result.diagnostics[0].diagnostic_type, "warning");
    assert_eq!(result.diagnostics[0].pattern, "gpt-4o:invalid");
    assert_eq!(result.diagnostics[1].message, "No models match pattern \"missing\"");
    assert_eq!(result.diagnostics[1].diagnostic_type, "warning");
}

#[test]
fn scope_matches_bracketed_model_ids_before_glob_expansion() {
    let mut models = all_models();
    models.push(model("custom", "bracketed-model[1m]", "Bracketed Model"));

    let exact = resolve_model_scope_from_models(&["custom/bracketed-model[1m]".into()], &models);
    assert_eq!(exact.scoped_models.len(), 1);
    assert_eq!(exact.scoped_models[0].model.id, "bracketed-model[1m]");
    assert!(exact.diagnostics.is_empty());

    let with_thinking = resolve_model_scope_from_models(&["custom/bracketed-model[1m]:high".into()], &models);
    assert_eq!(with_thinking.scoped_models.len(), 1);
    assert_eq!(with_thinking.scoped_models[0].model.id, "bracketed-model[1m]");
    assert_eq!(with_thinking.scoped_models[0].thinking_level, Some(ThinkingLevel::High));
    assert!(with_thinking.diagnostics.is_empty());
}

#[test]
fn scope_globs_match_provider_and_bare_ids() {
    let models = all_models();
    let result = resolve_model_scope_from_models(&["*sonnet*".to_owned().into()], &models);
    assert_eq!(result.scoped_models.len(), 1);
    assert_eq!(result.scoped_models[0].model.id, "claude-sonnet-4-5");

    let result = resolve_model_scope_from_models(&["openrouter/*/*:high".to_owned().into()], &models);
    assert_eq!(result.scoped_models.len(), 2);
    assert!(
        result
            .scoped_models
            .iter()
            .all(|scoped| scoped.thinking_level == Some(ThinkingLevel::High))
    );

    let result = resolve_model_scope_from_models(&["nope/*".to_owned().into()], &models);
    assert!(result.scoped_models.is_empty());
    assert_eq!(result.diagnostics[0].message, "No models match pattern \"nope/*\"");
}

#[test]
fn scope_deduplicates_models() {
    let models = all_models();
    let result = resolve_model_scope_from_models(
        &["sonnet".to_owned().into(), "claude-sonnet-4-5".to_owned().into()],
        &models,
    );
    assert_eq!(result.scoped_models.len(), 1);
}

#[test]
fn scope_globs_treat_slashes_literally_and_match_literal_thinking_tags_first() {
    let models = vec![
        model("scope-fixture", "sonnet-simple", "Sonnet Simple"),
        model("scope-fixture", "vendor/sonnet-large", "Sonnet Large"),
        model("ollama", "qwen3:high", "Qwen High"),
        model("ollama", "qwen3:low", "Qwen Low"),
    ];
    let result = resolve_model_scope_from_models(&["*sonnet*".into()], &models);
    assert_eq!(
        result
            .scoped_models
            .iter()
            .map(|scoped| scoped.model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["sonnet-simple", "vendor/sonnet-large"]
    );
    let result = resolve_model_scope_from_models(&["scope-fixture/vendor/sonnet-?arge".into()], &models);
    assert_eq!(result.scoped_models[0].model.id, "vendor/sonnet-large");

    let literal = resolve_model_scope_from_models(&["ollama/qwen*:high".into()], &models);
    assert_eq!(literal.scoped_models.len(), 1);
    assert_eq!(literal.scoped_models[0].model.id, "qwen3:high");
    assert_eq!(literal.scoped_models[0].thinking_level, None);

    let level = resolve_model_scope_from_models(&["ollama/qwen*:medium".into()], &models);
    assert_eq!(level.scoped_models.len(), 2);
    assert!(
        level
            .scoped_models
            .iter()
            .all(|scoped| scoped.thinking_level == Some(ThinkingLevel::Medium))
    );

    let invalid = resolve_model_scope_from_models(&["*simple*:hgih".into()], &models);
    assert_eq!(invalid.scoped_models[0].thinking_level, None);
    assert_eq!(
        invalid.diagnostics[0].message,
        "Invalid thinking level \"hgih\" in pattern \"*simple*:hgih\". Using default instead."
    );
}

#[test]
fn scope_keeps_exact_duplicate_ids_ahead_of_longer_partial_matches() {
    let mut models = vec![];
    for provider in ["alpha-provider", "beta-provider"] {
        models.push(model(provider, "gpt-x", "GPT X"));
        models.push(model(provider, "gpt-x-pro", "GPT X Pro"));
    }
    let result = resolve_model_scope_from_models(&["gpt-x:high".into()], &models);
    assert_eq!(result.scoped_models.len(), 1);
    assert_eq!(result.scoped_models[0].model.id, "gpt-x");
    assert_eq!(result.scoped_models[0].thinking_level, Some(ThinkingLevel::High));
}

#[tokio::test]
async fn scope_can_include_unauthenticated_models_and_empty_patterns_skip_registry_queries() {
    let models = mock_models();
    let mut runtime = stub(models.clone(), vec![]);
    runtime.available = Some(Vec::new());
    let authenticated = resolve_model_scope_with_diagnostics(&["sonnet".into()], &runtime, None)
        .await
        .unwrap();
    assert!(authenticated.scoped_models.is_empty());

    let unfiltered = resolve_model_scope_with_diagnostics(
        &["sonnet".into()],
        &runtime,
        Some(ResolveModelScopeOptions {
            include_unauthenticated: true,
        }),
    )
    .await
    .unwrap();
    assert_eq!(unfiltered.scoped_models.len(), 1);
    assert_eq!(unfiltered.scoped_models[0].model.id, "claude-sonnet-4-5");

    let empty = resolve_model_scope_with_diagnostics(&[], &runtime, None).await.unwrap();
    assert!(empty.scoped_models.is_empty());
    assert!(empty.diagnostics.is_empty());
}

#[test]
fn defaults_match_the_source_catalog() {
    assert_eq!(default_model_for_provider("openai"), Some("gpt-5.5"));
    assert_eq!(default_model_for_provider("openai-codex"), Some("gpt-5.5"));
    assert_eq!(default_model_for_provider("openai-codex-gc"), Some("gpt-5.5"));
    assert_eq!(default_model_for_provider("zai"), Some("glm-5.1"));
    assert_eq!(default_model_for_provider("minimax"), Some("MiniMax-M2.7"));
    assert_eq!(default_model_for_provider("minimax-cn"), Some("MiniMax-M2.7"));
    assert_eq!(default_model_for_provider("cerebras"), Some("zai-glm-4.7"));
    assert_eq!(default_model_for_provider("ant-ling"), Some("Ring-2.6-1T"));
    assert_eq!(default_model_for_provider("vercel-ai-gateway"), Some("zai/glm-5.1"));
    assert_eq!(default_model_for_provider("openai-codex-team"), Some("gpt-5.5"));
    for provider in [
        "amazon-bedrock",
        "azure-openai-responses",
        "github-copilot",
        "mistral",
        "radius",
        "baseten",
        "qwen-token-plan",
        "qwen-token-plan-cn",
        "qwen-token-plan-individual",
    ] {
        assert_eq!(default_model_for_provider(provider), None);
    }
    assert_eq!(
        DEFAULT_MODEL_PER_PROVIDER,
        &[
            ("ant-ling", "Ring-2.6-1T"),
            ("openai-codex", "gpt-5.5"),
            ("openai-codex-gc", "gpt-5.5"),
            ("openai-codex-team", "gpt-5.5"),
            ("anthropic", "claude-opus-4-8"),
            ("openai", "gpt-5.5"),
            ("nvidia", "nvidia/nemotron-3-super-120b-a12b"),
            ("deepseek", "deepseek-v4-pro"),
            ("google", "gemini-3.1-pro-preview"),
            ("google-vertex", "gemini-3.1-pro-preview"),
            ("openrouter", "moonshotai/kimi-k2.6"),
            ("vercel-ai-gateway", "zai/glm-5.1"),
            ("xai", "grok-4.20-0309-reasoning"),
            ("groq", "openai/gpt-oss-120b"),
            ("cerebras", "zai-glm-4.7"),
            ("zai", "glm-5.1"),
            ("zai-coding-cn", "glm-5.1"),
            ("minimax", "MiniMax-M2.7"),
            ("minimax-cn", "MiniMax-M2.7"),
            ("moonshotai", "kimi-k2.6"),
            ("moonshotai-cn", "kimi-k2.6"),
            ("huggingface", "moonshotai/Kimi-K2.6"),
            ("fireworks", "accounts/fireworks/models/kimi-k2p6"),
            ("together", "moonshotai/Kimi-K2.6"),
            ("opencode", "kimi-k2.6"),
            ("opencode-go", "kimi-k2.6"),
            ("kimi-coding", "kimi-for-coding"),
            ("cloudflare-workers-ai", "@cf/moonshotai/kimi-k2.6"),
            ("cloudflare-ai-gateway", "workers-ai/@cf/moonshotai/kimi-k2.6"),
            ("xiaomi", "mimo-v2.5-pro"),
            ("xiaomi-token-plan-cn", "mimo-v2.5-pro"),
            ("xiaomi-token-plan-ams", "mimo-v2.5-pro"),
            ("xiaomi-token-plan-sgp", "mimo-v2.5-pro"),
        ]
    );
}

#[tokio::test]
async fn full_registry_resolves_authenticated_default_and_unconfigured_explicit_cli_model() {
    use pi_coding_agent::core::{auth_storage::AuthStorage, model_registry::ModelRegistry};
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory([(
        "anthropic",
        serde_json::json!({"type":"api_key","key":"fixture"}),
    )]))
    .unwrap();
    let initial = find_initial_model(
        &FindInitialModelOptions {
            default_provider: Some("anthropic".into()),
            default_model_id: Some("claude-opus-4-8".into()),
            ..Default::default()
        },
        &registry,
    )
    .await
    .unwrap();
    assert_eq!(initial.model, registry.find("anthropic", "claude-opus-4-8"));
    assert!(initial.model.is_some());
    let explicit = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some("openai".into()),
            cli_model: Some("gpt-5.5".into()),
            cli_thinking: None,
            inline_api_key: false,
        },
        &registry,
    )
    .unwrap();
    assert_eq!(explicit.model, registry.find("openai", "gpt-5.5"));
    assert!(explicit.model.is_some());
    assert!(!registry.has_configured_auth(explicit.model.as_ref().unwrap()).unwrap());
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

#[test]
fn cli_resolves_provider_id_without_provider_flag() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, thinking, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("openai/gpt-4o".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openai"));
    assert_eq!(id.as_deref(), Some("gpt-4o"));
    assert_eq!(thinking, None);
    assert_eq!(error, None);
}

#[test]
fn cli_resolves_fuzzy_patterns_within_provider() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_provider: Some("openai".to_owned()),
            cli_model: Some("4o".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openai"));
    assert_eq!(id.as_deref(), Some("gpt-4o"));
    assert_eq!(error, None);
}

#[test]
fn cli_parses_thinking_suffix() {
    let runtime = stub(all_models(), vec![]);
    let (_, id, thinking, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("sonnet:high".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(id.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(thinking, Some(ThinkingLevel::High));
    assert_eq!(error, None);
}

#[test]
fn cli_prefers_exact_id_over_provider_inference() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("openai/gpt-4o:extended".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openrouter"));
    assert_eq!(id.as_deref(), Some("openai/gpt-4o:extended"));
    assert_eq!(error, None);
}

#[test]
fn cli_keeps_invalid_suffix_as_part_of_the_id() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_provider: Some("openai".to_owned()),
            cli_model: Some("gpt-4o:extended".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openai"));
    assert_eq!(id.as_deref(), Some("gpt-4o:extended"));
    assert_eq!(error, None);
}

#[test]
fn cli_allows_custom_ids_without_double_prefixing() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_provider: Some("openrouter".to_owned()),
            cli_model: Some("openrouter/openai/ghost-model".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openrouter"));
    assert_eq!(id.as_deref(), Some("openai/ghost-model"));
    assert_eq!(error, None);
}

#[test]
fn cli_custom_model_inherits_configured_provider_default() {
    let default_id = default_model_for_provider("openai").expect("OpenAI has a configured default");
    let first = model("openai", "gpt-4o", "GPT-4o");
    let mut default = model("openai", default_id, "OpenAI default");
    default.base_url = "https://default.example.test/v1".into();
    default.context_window = 256000.0;
    default.max_tokens = 32768.0;
    let runtime = stub(vec![first.clone(), default.clone()], vec![]);

    for known in [&first, &default] {
        let result = resolve_cli_model(
            &ResolveCliModelOptions {
                cli_provider: Some("openai".into()),
                cli_model: Some(known.id.as_str().into()),
                ..Default::default()
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(result.error, None);
        assert_eq!(result.model.as_ref(), Some(known));
    }

    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some("openai".into()),
            cli_model: Some("fixture-unlisted".into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(result.error, None);
    let resolved = result.model.unwrap();
    assert_eq!(resolved.id, "fixture-unlisted");
    assert_eq!(resolved.name, "fixture-unlisted");
    assert_eq!(resolved.provider, "openai");
    assert_eq!(resolved.base_url, "https://default.example.test/v1");
    assert_eq!(resolved.context_window, 256000.0);
    assert_eq!(resolved.max_tokens, 32768.0);
}

#[test]
fn cli_custom_model_inherits_first_provider_model_when_default_is_missing() {
    let default_id = default_model_for_provider("openai").expect("OpenAI has a configured default");
    let unrelated = model("openai-codex", default_id, "Codex default");
    let mut first = model("openai", "gpt-4o-mini", "GPT-4o Mini");
    first.base_url = "https://first.example.test/v1".into();
    first.context_window = 64000.0;
    first.max_tokens = 4096.0;
    let later = model("openai", "gpt-4o", "GPT-4o");
    let runtime = stub(vec![unrelated, first, later], vec![]);

    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some("openai".into()),
            cli_model: Some("fixture-unlisted".into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(result.error, None);
    let resolved = result.model.unwrap();
    assert_eq!(resolved.id, "fixture-unlisted");
    assert_eq!(resolved.name, "fixture-unlisted");
    assert_eq!(resolved.provider, "openai");
    assert_eq!(resolved.base_url, "https://first.example.test/v1");
    assert_eq!(resolved.context_window, 64000.0);
    assert_eq!(resolved.max_tokens, 4096.0);
}

#[test]
fn cli_reports_no_models() {
    let runtime = stub(Vec::new(), vec![]);
    let (model, _, _, error) = cli(
        ResolveCliModelOptions {
            cli_provider: Some("openai".to_owned()),
            cli_model: Some("gpt-4o".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(model, None);
    assert!(error.unwrap().contains("No models available"));
}

#[test]
fn cli_prefers_the_only_authenticated_exact_provider() {
    let models = vec![
        model("openai", "gpt-5.6-sol", "GPT 5.6 Sol"),
        model("openai-codex", "gpt-5.6-sol", "GPT 5.6 Sol"),
    ];
    let runtime = stub(models, vec!["openai-codex"]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("gpt-5.6-sol".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openai-codex"));
    assert_eq!(id.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(error, None);
}

#[test]
fn cli_requires_a_provider_for_ambiguous_unauthed_exact_ids() {
    let models = vec![
        model("openai", "gpt-5.6-sol", "GPT 5.6 Sol"),
        model("openai-codex", "gpt-5.6-sol", "GPT 5.6 Sol"),
    ];
    let runtime = stub(models, vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("gpt-5.6-sol".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider, None);
    assert_eq!(id, None);
    let error = error.unwrap();
    assert!(error.contains("Model \"gpt-5.6-sol\" is ambiguous across providers"));
    assert!(error.contains("openai/gpt-5.6-sol"));
    assert!(error.contains("openai-codex/gpt-5.6-sol"));
    assert!(error.contains("Use --provider or provider/model"));
}

#[test]
fn cli_prefers_provider_split_over_gateway_model_id() {
    let mut models = all_models();
    models.push(model("zai", "glm-5", "GLM-5"));
    models.push(model("vercel-ai-gateway", "zai/glm-5", "GLM-5"));
    let runtime = stub(models, vec!["zai", "vercel-ai-gateway"]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("zai/glm-5".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("zai"));
    assert_eq!(id.as_deref(), Some("glm-5"));
    assert_eq!(error, None);
}

#[test]
fn cli_prefers_authenticated_raw_id_over_unauthenticated_inferred_provider() {
    let mut models = all_models();
    models.push(model(
        "commandcode",
        "xiaomi/mimo-v2.5-pro",
        "Xiaomi MiMo via Commandcode",
    ));
    models.push(model("xiaomi", "mimo-v2.5-pro", "Xiaomi MiMo"));
    let runtime = stub(models, vec!["commandcode"]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("xiaomi/mimo-v2.5-pro".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("commandcode"));
    assert_eq!(id.as_deref(), Some("xiaomi/mimo-v2.5-pro"));
    assert_eq!(error, None);
}

#[test]
fn cli_resolves_provider_prefixed_fuzzy_patterns() {
    let runtime = stub(all_models(), vec![]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("openrouter/qwen".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("openrouter"));
    assert_eq!(id.as_deref(), Some("qwen/qwen3-coder:exacto"));
    assert_eq!(error, None);
}

#[test]
fn cli_prefers_fuzzy_matches_on_authenticated_providers() {
    let mut models = vec![model("openrouter", "anthropic/claude-sonnet-5", "Claude Sonnet 5")];
    models.extend(mock_models());
    let runtime = stub(models, vec!["anthropic"]);
    let (provider, id, thinking, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("sonnet:high".into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("anthropic"));
    assert_eq!(id.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(thinking, Some(ThinkingLevel::High));
    assert_eq!(error, None);
}

#[test]
fn cli_requires_a_unique_authenticated_provider_for_bare_exact_ids_with_thinking() {
    let shared = |provider: &str| model(provider, "gpt-5.6-sol", "GPT 5.6 Sol");
    let models = vec![shared("openai"), shared("openai-codex")];
    let both = stub(models.clone(), vec!["openai", "openai-codex"]);
    let ambiguous = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("gpt-5.6-sol:high".into()),
            ..Default::default()
        },
        &both,
    )
    .unwrap();
    assert!(ambiguous.model.is_none());
    assert!(ambiguous.error.unwrap().contains("is ambiguous across providers"));

    let one = stub(models, vec!["openai-codex"]);
    let selected = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("gpt-5.6-sol:high".into()),
            ..Default::default()
        },
        &one,
    )
    .unwrap();
    assert_eq!(selected.model.unwrap().provider, "openai-codex");
    assert_eq!(selected.thinking_level, Some(ThinkingLevel::High));
}

#[test]
fn cli_inline_api_key_does_not_use_configured_auth_to_choose_a_provider() {
    let shared = |provider: &str| model(provider, "gpt-5.6-sol", "GPT 5.6 Sol");
    let runtime = stub(vec![shared("openai"), shared("openai-codex")], vec!["openai-codex"]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("gpt-5.6-sol".into()),
            inline_api_key: true,
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();

    assert!(result.model.is_none());
    let error = result.error.unwrap().to_utf8().expect("resolver error is UTF-8");
    assert!(error.contains("is ambiguous across providers"));
    assert!(error.contains("--api-key does not choose a provider."));
}

#[test]
fn cli_disambiguates_a_raw_id_that_starts_with_a_known_provider() {
    let mut models = vec![model("openai", "gpt-4o", "GPT-4o")];
    models.push(model("openrouter", "openai/gpt-4o:extended", "Gateway model"));
    models.push(model(
        "custom-gateway",
        "openai/gpt-4o:extended",
        "Custom gateway model",
    ));
    let runtime = stub(models, vec!["custom-gateway"]);
    let (provider, id, _, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("openai/gpt-4o:extended".into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("custom-gateway"));
    assert_eq!(id.as_deref(), Some("openai/gpt-4o:extended"));
    assert_eq!(error, None);
}

#[test]
fn cli_preserves_thinking_level_when_falling_back_to_authenticated_raw_id() {
    let mut models = vec![model("commandcode", "xiaomi/mimo-v2.5-pro", "MiMo gateway")];
    models.push(model("xiaomi", "mimo-v2.5-pro", "MiMo"));
    let runtime = stub(models, vec!["commandcode"]);
    let (provider, id, thinking, error) = cli(
        ResolveCliModelOptions {
            cli_model: Some("xiaomi/mimo-v2.5-pro:high".into()),
            ..Default::default()
        },
        &runtime,
    );
    assert_eq!(provider.as_deref(), Some("commandcode"));
    assert_eq!(id.as_deref(), Some("xiaomi/mimo-v2.5-pro"));
    assert_eq!(thinking, Some(ThinkingLevel::High));
    assert_eq!(error, None);
}

#[test]
fn cli_reports_disabled_explicit_models_as_not_found() {
    let mut runtime = stub(vec![model("openai", "gpt-4o", "GPT-4o")], vec!["openai"]);
    runtime
        .disabled_models
        .push(("anthropic".to_owned(), "claude-sonnet-4-5".to_owned()));
    runtime.disabled_model_ids.push("claude-sonnet-4-5".to_owned());

    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some("anthropic".to_owned()),
            cli_model: Some("claude-sonnet-4-5".into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert!(result.model.is_none());
    assert_eq!(
        result.error.unwrap(),
        "Model \"anthropic/claude-sonnet-4-5\" not found. Use --list-models to see available models."
    );
}

#[test]
fn cli_empty_provider_still_reports_a_disabled_prefixed_model() {
    let mut runtime = stub(
        vec![model("openrouter", "anthropic/claude-sonnet-4-6", "Gateway Sonnet")],
        vec!["openrouter"],
    );
    runtime
        .disabled_models
        .push(("anthropic".to_owned(), "claude-sonnet-4-6".to_owned()));

    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some(String::new()),
            cli_model: Some("anthropic/claude-sonnet-4-6".into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert!(result.model.is_none());
    assert_eq!(
        result.error.unwrap(),
        "Model \"anthropic/claude-sonnet-4-6\" not found. Use --list-models to see available models."
    );
}

#[test]
fn cli_reports_a_disabled_base_model_with_a_thinking_suffix_as_not_found() {
    let mut runtime = stub(
        vec![
            model("openai", "gpt-4o", "GPT-4o"),
            model("openai", "gpt-4o-mini", "Mini"),
        ],
        vec!["openai"],
    );
    runtime.disabled_models.push(("openai".to_owned(), "gpt-4o".to_owned()));
    runtime.disabled_model_ids.push("gpt-4o".to_owned());

    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("openai/gpt-4o:high".into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert!(result.model.is_none());
    assert_eq!(
        result.error.unwrap(),
        "Model \"openai/gpt-4o:high\" not found. Use --list-models to see available models."
    );
}

fn neuralwatt_models() -> Vec<Model> {
    let mut models = all_models();
    models.push(model("neuralwatt", "some-base-model", "Some Base Model"));
    models
}

#[test]
fn cli_strips_thinking_suffix_from_custom_model_id() {
    let runtime = stub(neuralwatt_models(), vec![]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("neuralwatt/zai-org/GLM-5.1-FP8:high".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.provider, "neuralwatt");
    assert_eq!(model.id, "zai-org/GLM-5.1-FP8");
    assert!(model.reasoning);
    assert_eq!(result.thinking_level, Some(ThinkingLevel::High));
    assert_eq!(result.error, None);
}

#[test]
fn cli_custom_model_without_suffix_works() {
    let runtime = stub(neuralwatt_models(), vec![]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("neuralwatt/zai-org/GLM-5.1-FP8".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.id, "zai-org/GLM-5.1-FP8");
    assert_eq!(result.thinking_level, None);
}

#[test]
fn cli_all_valid_thinking_levels_work_in_fallback_path() {
    let runtime = stub(neuralwatt_models(), vec![]);
    for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"] {
        let result = resolve_cli_model(
            &ResolveCliModelOptions {
                cli_model: Some(format!("neuralwatt/zai-org/GLM-5.1-FP8:{level}").into()),
                ..Default::default()
            },
            &runtime,
        )
        .unwrap();
        assert_eq!(
            result.model.as_ref().map(|model| model.id.as_str()),
            Some("zai-org/GLM-5.1-FP8")
        );
        assert_eq!(
            result.thinking_level,
            Some(match level {
                "off" => ThinkingLevel::Off,
                "minimal" => ThinkingLevel::Minimal,
                "low" => ThinkingLevel::Low,
                "medium" => ThinkingLevel::Medium,
                "high" => ThinkingLevel::High,
                "xhigh" => ThinkingLevel::XHigh,
                "max" => ThinkingLevel::Max,
                _ => ThinkingLevel::Ultra,
            })
        );
    }
}

#[test]
fn cli_invalid_suffix_on_custom_model_stays_in_id() {
    let runtime = stub(neuralwatt_models(), vec![]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("neuralwatt/zai-org/GLM-5.1-FP8:banana".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(result.model.unwrap().id, "zai-org/GLM-5.1-FP8:banana");
    assert_eq!(result.thinking_level, None);
}

#[test]
fn cli_explicit_provider_strips_custom_model_thinking_suffix() {
    let runtime = stub(neuralwatt_models(), vec![]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_provider: Some("neuralwatt".to_owned()),
            cli_model: Some("zai-org/GLM-5.1-FP8:high".to_owned().into()),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(result.model.unwrap().id, "zai-org/GLM-5.1-FP8");
    assert_eq!(result.thinking_level, Some(ThinkingLevel::High));
}

#[test]
fn cli_explicit_thinking_keeps_suffix_in_id() {
    let runtime = stub(neuralwatt_models(), vec![]);
    let result = resolve_cli_model(
        &ResolveCliModelOptions {
            cli_model: Some("neuralwatt/zai-org/GLM-5.1-FP8:high".to_owned().into()),
            cli_thinking: Some(ThinkingLevel::Medium),
            ..Default::default()
        },
        &runtime,
    )
    .unwrap();
    assert_eq!(result.model.unwrap().id, "zai-org/GLM-5.1-FP8:high");
    assert_eq!(result.thinking_level, None);
}

fn scoped(model: Model, thinking: Option<ThinkingLevel>) -> ScopedModel {
    ScopedModel {
        model,
        thinking_level: thinking,
    }
}

#[tokio::test]
async fn initial_model_prefers_openai_codex_over_openai() {
    let openai = model("openai", "gpt-5.5", "GPT-5.5");
    let codex = model("openai-codex", "gpt-5.5", "GPT-5.5");
    let runtime = stub(vec![openai, codex], vec!["openai", "openai-codex"]);
    let result = find_initial_model(
        &FindInitialModelOptions {
            scoped_models: Vec::new(),
            is_continuing: false,
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.provider, "openai-codex");
    assert_eq!(model.id, "gpt-5.5");
}

#[tokio::test]
async fn initial_model_accepts_explicit_provider_custom_ids() {
    let runtime = stub(all_models(), vec![]);
    let result = find_initial_model(
        &FindInitialModelOptions {
            cli_provider: Some("openrouter".to_owned()),
            cli_model: Some("openrouter/openai/ghost-model".to_owned().into()),
            scoped_models: Vec::new(),
            is_continuing: false,
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.provider, "openrouter");
    assert_eq!(model.id, "openai/ghost-model");
}

#[tokio::test]
async fn initial_model_selects_ai_gateway_default() {
    let gateway = model("vercel-ai-gateway", "anthropic/claude-opus-4-6", "Claude Opus 4.6");
    let runtime = stub(vec![gateway], vec!["vercel-ai-gateway"]);
    let result = find_initial_model(
        &FindInitialModelOptions {
            scoped_models: Vec::new(),
            is_continuing: false,
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.provider, "vercel-ai-gateway");
    assert_eq!(model.id, "anthropic/claude-opus-4-6");
}

#[tokio::test]
async fn initial_model_ignores_unauthenticated_saved_default() {
    let saved = model("deepseek", "deepseek-v4-flash", "DeepSeek V4 Flash");
    let local = model("spark-two", "deepseek-v4-flash", "DeepSeek V4 Flash");
    // `find` finds the saved default but its provider has no auth; the
    // available snapshot (local model) wins.
    struct LocalRuntime {
        saved: Model,
        local: Model,
    }
    impl ModelResolverRegistry for LocalRuntime {
        fn get_all(&self) -> Vec<Model> {
            vec![self.saved.clone(), self.local.clone()]
        }
        fn get_available(&self) -> Result<Vec<Model>, pi_js_compat::node_error::NativeNodeError> {
            Ok(vec![self.local.clone()])
        }
        fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
            (provider == self.saved.provider && model_id == self.saved.id).then(|| self.saved.clone())
        }
        fn has_configured_auth(&self, model: &Model) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
            let provider = model.provider.as_str();
            Ok(provider == "spark-two")
        }

        fn is_model_disabled(&self, _provider: &str, _model_id: &str) -> bool {
            false
        }

        fn has_disabled_model_id(&self, _model_id: &str) -> bool {
            false
        }
    }
    let runtime = LocalRuntime { saved, local };
    let result = find_initial_model(
        &FindInitialModelOptions {
            scoped_models: Vec::new(),
            is_continuing: false,
            default_provider: Some("deepseek".to_owned()),
            default_model_id: Some("deepseek-v4-flash".to_owned()),
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    let model = result.model.unwrap();
    assert_eq!(model.provider, "spark-two");
    assert_eq!(model.id, "deepseek-v4-flash");
}

#[tokio::test]
async fn initial_model_uses_first_scoped_model_unless_continuing() {
    let runtime = stub(all_models(), vec![]);
    let sonnet = model("anthropic", "claude-sonnet-4-5", "Claude Sonnet 4.5");
    let result = find_initial_model(
        &FindInitialModelOptions {
            scoped_models: vec![scoped(sonnet.clone(), Some(ThinkingLevel::High))],
            is_continuing: false,
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    assert_eq!(result.model.unwrap().id, "claude-sonnet-4-5");
    assert_eq!(result.thinking_level, ThinkingLevel::High);

    let result = find_initial_model(
        &FindInitialModelOptions {
            scoped_models: vec![scoped(sonnet, None)],
            is_continuing: true,
            ..Default::default()
        },
        &runtime,
    )
    .await
    .unwrap();
    assert!(result.model.is_none());
    assert_eq!(
        result.fallback_message,
        Some("Could not restore a model: the session records none and no default model is set. Select a model.".into())
    );
}
