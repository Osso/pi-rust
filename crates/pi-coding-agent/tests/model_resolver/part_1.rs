use super::*;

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
    let mut runtime = stub(models, vec![]);
    runtime.available = Some(Vec::new());
    let authenticated = resolve_model_scope_with_diagnostics(&["sonnet".into()], &runtime, None).unwrap();
    assert!(authenticated.scoped_models.is_empty());

    let unfiltered = resolve_model_scope_with_diagnostics(
        &["sonnet".into()],
        &runtime,
        Some(ResolveModelScopeOptions {
            include_unauthenticated: true,
        }),
    )
    .unwrap();
    assert_eq!(unfiltered.scoped_models.len(), 1);
    assert_eq!(unfiltered.scoped_models[0].model.id, "claude-sonnet-4-5");

    let empty = resolve_model_scope_with_diagnostics(&[], &runtime, None).unwrap();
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
