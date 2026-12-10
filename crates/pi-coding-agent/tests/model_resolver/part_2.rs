use super::*;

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
    .unwrap();
    assert!(result.model.is_none());
    assert_eq!(
        result.fallback_message,
        Some("Could not restore a model: the session records none and no default model is set. Select a model.".into())
    );
}
