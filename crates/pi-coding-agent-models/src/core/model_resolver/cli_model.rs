//! CLI `--provider`/`--model` resolution, including authentication checks, provider inference and custom model fallbacks.

use super::*;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolveCliModelResult {
    pub model: Option<Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub warning: Option<JsString>,
    /// Set when `model` is `None` because resolution failed.
    pub error: Option<JsString>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolveCliModelOptions {
    pub cli_provider: Option<String>,
    pub cli_model: Option<JsString>,
    pub cli_thinking: Option<ThinkingLevel>,
    pub inline_api_key: bool,
}

fn has_cli_selection_auth(
    model: &Model,
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<bool, NativeNodeError> {
    if inline_api_key {
        return Ok(false);
    }
    registry.has_configured_auth(model)
}

fn choose_exact_model(
    cli_model: &JsString,
    exact_matches: &[Model],
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<(Option<Model>, Option<JsString>), NativeNodeError> {
    if exact_matches.len() <= 1 {
        return Ok((exact_matches.first().cloned(), None));
    }
    let mut authenticated = Vec::new();
    for model in exact_matches {
        if has_cli_selection_auth(model, registry, inline_api_key)? {
            authenticated.push(model.clone());
        }
    }
    if authenticated.len() == 1 {
        return Ok((authenticated.pop(), None));
    }
    let mut names: Vec<String> = exact_matches
        .iter()
        .map(|model| format!("{}/{}", model.provider, model.id))
        .collect();
    names.sort_by(|left, right| pi_js_compat::locale_compare(left, right));
    let names: Vec<JsString> = names.into_iter().map(JsString::from).collect();
    let hint = if inline_api_key {
        "--api-key does not choose a provider."
    } else if authenticated.is_empty() {
        "No matching provider is authenticated."
    } else {
        "More than one matching provider is authenticated."
    };
    Ok((
        None,
        Some(js_format!(
            "Model \"{}\" is ambiguous across providers: {}. {} Use --provider or provider/model.",
            cli_model,
            JsString::join(names, ", "),
            hint
        )),
    ))
}

fn not_found_cli_model(display: &JsString, warning: Option<JsString>) -> ResolveCliModelResult {
    ResolveCliModelResult {
        model: None,
        thinking_level: None,
        warning,
        error: Some(js_format!(
            "Model \"{}\" not found. Use --list-models to see available models.",
            display
        )),
    }
}

fn disabled_model_ids(model_id: &JsString) -> Vec<JsString> {
    let Some(colon) = model_id.units().iter().rposition(|unit| *unit == b':' as u16) else {
        return vec![model_id.clone()];
    };
    if parse_thinking_level(&model_id.slice(colon + 1, model_id.len())).is_none() {
        return vec![model_id.clone()];
    }
    vec![model_id.clone(), model_id.slice(0, colon)]
}

fn is_disabled_thinking_base_id(provider: &str, model_id: &JsString, registry: &dyn ModelResolverRegistry) -> bool {
    let Some(colon) = model_id.units().iter().rposition(|unit| *unit == b':' as u16) else {
        return false;
    };
    if parse_thinking_level(&model_id.slice(colon + 1, model_id.len())).is_none() {
        return false;
    }
    let base_id = model_id.slice(0, colon);
    let Ok(base_id) = base_id.to_utf8() else {
        return false;
    };
    if !registry.is_model_disabled(provider, &base_id) {
        return false;
    }
    let provider = JsString::from(provider).to_lowercase();
    let literal_id = model_id.to_lowercase();
    // A literal `<base>:<level>` model keeps its own enablement.
    !registry.get_all().iter().any(|model| {
        JsString::from(&model.provider).to_lowercase() == provider
            && JsString::from(&model.id).to_lowercase() == literal_id
    })
}

fn starts_with_case_insensitive(value: &JsString, prefix: &JsString) -> bool {
    value.to_lowercase().starts_with(prefix.to_lowercase())
}

fn find_disabled_explicit_cli_model(
    cli_provider: Option<&str>,
    cli_model: &JsString,
    registry: &dyn ModelResolverRegistry,
) -> Option<JsString> {
    let (provider, model_id) = if let Some(provider) = cli_provider {
        let prefix = js_format!("{}/", provider);
        if starts_with_case_insensitive(cli_model, &prefix) {
            (provider.to_owned(), cli_model.slice(prefix.len(), cli_model.len()))
        } else {
            (provider.to_owned(), cli_model.clone())
        }
    } else {
        let slash = cli_model.find_from('/', 0)?;
        let provider = cli_model.slice(0, slash).to_utf8().ok()?;
        (provider, cli_model.slice(slash + 1, cli_model.len()))
    };
    if provider.is_empty() {
        return None;
    }
    let model_id = model_id.to_utf8().ok()?;
    let disabled = registry.is_model_disabled(&provider, &model_id)
        || is_disabled_thinking_base_id(&provider, &JsString::from(&model_id), registry);
    disabled.then(|| js_format!("{}/{}", provider.to_lowercase(), model_id))
}

/// Resolves a single model from CLI flags (`--provider`, `--model`, `--thinking`).
pub fn resolve_cli_model(
    options: &ResolveCliModelOptions,
    registry: &dyn ModelResolverRegistry,
) -> Result<ResolveCliModelResult, NativeNodeError> {
    let Some(cli_model) = options.cli_model.as_ref().filter(|model| !model.is_empty()) else {
        return Ok(ResolveCliModelResult::default());
    };
    // JS truthiness: an empty `--provider ''` counts as no provider everywhere below.
    let cli_provider = options.cli_provider.as_deref().filter(|provider| !provider.is_empty());
    if let Some(display) = find_disabled_explicit_cli_model(cli_provider, cli_model, registry) {
        return Ok(not_found_cli_model(&display, None));
    }
    let available_models = registry.get_all();
    if available_models.is_empty() {
        return Ok(cli_model_error(
            "No models available. Check your installation or add models to models.json.".into(),
        ));
    }

    resolve_available_cli_model(cli_model, cli_provider, &available_models, options, registry)
}

struct CliModelPattern {
    provider: Option<String>,
    pattern: JsString,
    inferred_provider: bool,
}

fn resolve_available_cli_model(
    cli_model: &JsString,
    cli_provider: Option<&str>,
    available_models: &[Model],
    options: &ResolveCliModelOptions,
    registry: &dyn ModelResolverRegistry,
) -> Result<ResolveCliModelResult, NativeNodeError> {
    let mut lookup = match resolve_cli_provider_pattern(cli_model, cli_provider, available_models) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(cli_model_error(error)),
    };
    if lookup.provider.is_none() {
        let (result, provider) =
            resolve_unscoped_exact_cli_model(cli_model, available_models, registry, options.inline_api_key)?;
        if let Some(result) = result {
            return Ok(result);
        }
        lookup.provider = provider;
    }
    if cli_provider.is_some()
        && let Some(provider) = &lookup.provider
        && let Some(stripped) = strip_provider_prefix(cli_model, provider)
    {
        lookup.pattern = stripped;
    }
    resolve_cli_candidates(cli_model, &lookup, available_models, options, registry)
}

fn resolve_cli_candidates(
    cli_model: &JsString,
    lookup: &CliModelPattern,
    available_models: &[Model],
    options: &ResolveCliModelOptions,
    registry: &dyn ModelResolverRegistry,
) -> Result<ResolveCliModelResult, NativeNodeError> {
    let parsed = parse_cli_model_candidates(
        &lookup.pattern,
        lookup.provider.as_deref(),
        available_models,
        registry,
        options.inline_api_key,
    )?;
    let warning = parsed.warning.clone();
    let Some(model) = parsed.model else {
        return resolve_cli_fallbacks(cli_model, lookup, available_models, options, registry, warning);
    };
    let raw_match = if lookup.inferred_provider {
        select_authenticated_raw_cli_model(
            cli_model,
            parsed.thinking_level,
            &model,
            available_models,
            registry,
            options.inline_api_key,
        )?
    } else {
        None
    };
    // An authenticated exact raw-id match replaces the parsed model and drops its warning.
    let (model, warning) = match raw_match {
        Some(raw_match) => (raw_match, None),
        None => (model, warning),
    };
    Ok(ResolveCliModelResult {
        model: Some(model),
        thinking_level: parsed.thinking_level,
        warning,
        error: None,
    })
}

fn resolve_cli_fallbacks(
    cli_model: &JsString,
    lookup: &CliModelPattern,
    available_models: &[Model],
    options: &ResolveCliModelOptions,
    registry: &dyn ModelResolverRegistry,
    warning: Option<JsString>,
) -> Result<ResolveCliModelResult, NativeNodeError> {
    if lookup.inferred_provider
        && let Some(result) =
            resolve_inferred_provider_fallback(cli_model, available_models, registry, options.inline_api_key)?
    {
        return Ok(result);
    }
    if let Some(provider) = &lookup.provider
        && let Some(result) =
            resolve_custom_cli_model(provider, &lookup.pattern, available_models, options, warning.as_ref())
    {
        return Ok(result);
    }
    let display = match &lookup.provider {
        Some(provider) => js_format!("{}/{}", provider, lookup.pattern),
        None => cli_model.clone(),
    };
    Ok(not_found_cli_model(&display, warning))
}

fn cli_model_error(error: JsString) -> ResolveCliModelResult {
    ResolveCliModelResult {
        error: Some(error),
        ..Default::default()
    }
}

/// The model pattern after a case-insensitive `<provider>/` prefix, when `cli_model` has one.
fn strip_provider_prefix(cli_model: &JsString, provider: &str) -> Option<JsString> {
    let prefix = js_format!("{}/", provider);
    starts_with_case_insensitive(cli_model, &prefix).then(|| cli_model.slice(prefix.len(), cli_model.len()))
}

fn resolve_cli_provider_pattern(
    cli_model: &JsString,
    cli_provider: Option<&str>,
    available_models: &[Model],
) -> Result<CliModelPattern, JsString> {
    let mut provider_map = IndexMap::new();
    for model in available_models {
        provider_map.insert(JsString::from(&model.provider).to_lowercase(), model.provider.clone());
    }
    let mut provider = cli_provider.and_then(|requested| find_provider(&provider_map, requested));
    if let Some(requested) = cli_provider.filter(|_| provider.is_none()) {
        return Err(
            format!("Unknown provider \"{requested}\". Use --list-models to see available providers/models.").into(),
        );
    }

    let mut pattern = cli_model.clone();
    let mut inferred_provider = false;
    if provider.is_none()
        && let Some(slash_index) = cli_model.find_from('/', 0)
    {
        let maybe_provider = cli_model.slice(0, slash_index);
        if let Some(canonical) = find_provider(&provider_map, &maybe_provider) {
            provider = Some(canonical);
            pattern = cli_model.slice(slash_index + 1, cli_model.len());
            inferred_provider = true;
        }
    }

    Ok(CliModelPattern {
        provider,
        pattern,
        inferred_provider,
    })
}

fn find_exact_cli_models(available_models: &[Model], id: &JsString) -> Vec<Model> {
    available_models
        .iter()
        .filter(|model| {
            JsString::from(&model.id).to_lowercase() == *id
                || js_format!("{}/{}", model.provider, model.id).to_lowercase() == *id
        })
        .cloned()
        .collect()
}

fn resolve_unscoped_exact_cli_model(
    cli_model: &JsString,
    available_models: &[Model],
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<(Option<ResolveCliModelResult>, Option<String>), NativeNodeError> {
    let lower = cli_model.to_lowercase();
    let mut exact_matches = find_exact_cli_models(available_models, &lower);
    let colon = lower.units().iter().rposition(|unit| *unit == b':' as u16);
    let by_base_id = exact_matches.is_empty()
        && colon.is_some_and(|colon| parse_thinking_level(&lower.slice(colon + 1, lower.len())).is_some());
    if by_base_id && let Some(colon) = colon {
        exact_matches = find_exact_cli_models(available_models, &lower.slice(0, colon));
    }
    let (choice, choice_error) = choose_exact_model(cli_model, &exact_matches, registry, inline_api_key)?;
    if let Some(model) = choice {
        if by_base_id {
            return Ok((None, Some(model.provider)));
        }
        let result = ResolveCliModelResult {
            model: Some(model),
            ..Default::default()
        };
        return Ok((Some(result), None));
    }
    if let Some(error) = choice_error {
        return Ok((Some(cli_model_error(error)), None));
    }
    for id in disabled_model_ids(cli_model) {
        if let Ok(id) = id.to_utf8()
            && registry.has_disabled_model_id(&id)
        {
            return Ok((Some(not_found_cli_model(cli_model, None)), None));
        }
    }
    Ok((None, None))
}

fn parse_cli_model_candidates(
    pattern: &JsString,
    provider: Option<&str>,
    available_models: &[Model],
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<ParsedModelResult, NativeNodeError> {
    let candidates: Vec<Model> = match provider {
        Some(provider) => available_models
            .iter()
            .filter(|model| model.provider == provider)
            .cloned()
            .collect(),
        None => available_models.to_vec(),
    };
    let parse = |models: &[Model]| {
        parse_model_pattern(
            pattern,
            models,
            ParseModelPatternOptions {
                allow_invalid_thinking_level_fallback: Some(false),
            },
        )
    };
    let parsed = if provider.is_none() {
        let mut authenticated = Vec::new();
        for model in &candidates {
            if has_cli_selection_auth(model, registry, inline_api_key)? {
                authenticated.push(model.clone());
            }
        }
        let usable = parse(&authenticated);
        if usable.model.is_some() {
            usable
        } else {
            parse(&candidates)
        }
    } else {
        parse(&candidates)
    };
    Ok(parsed)
}

fn select_authenticated_raw_cli_model(
    cli_model: &JsString,
    thinking_level: Option<ThinkingLevel>,
    model: &Model,
    available_models: &[Model],
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<Option<Model>, NativeNodeError> {
    let raw_id = if thinking_level.is_some() {
        cli_model
            .units()
            .iter()
            .rposition(|unit| *unit == b':' as u16)
            .map_or_else(|| cli_model.clone(), |colon| cli_model.slice(0, colon))
    } else {
        cli_model.clone()
    };
    let raw_id = raw_id.to_lowercase();
    let raw_exact_matches: Vec<&Model> = available_models
        .iter()
        .filter(|candidate| {
            JsString::from(&candidate.id).to_lowercase() == raw_id && !models_are_equal(Some(candidate), Some(model))
        })
        .collect();
    if !raw_exact_matches.is_empty() && !has_cli_selection_auth(model, registry, inline_api_key)? {
        let mut authenticated = Vec::new();
        for candidate in &raw_exact_matches {
            if has_cli_selection_auth(candidate, registry, inline_api_key)? {
                authenticated.push(candidate);
            }
        }
        if authenticated.len() == 1 {
            return Ok(Some((*authenticated[0]).clone()));
        }
    }
    Ok(None)
}

fn resolve_inferred_provider_fallback(
    cli_model: &JsString,
    available_models: &[Model],
    registry: &dyn ModelResolverRegistry,
    inline_api_key: bool,
) -> Result<Option<ResolveCliModelResult>, NativeNodeError> {
    let lower = cli_model.to_lowercase();
    let exact_matches = find_exact_cli_models(available_models, &lower);
    let (choice, choice_error) = choose_exact_model(cli_model, &exact_matches, registry, inline_api_key)?;
    if choice.is_some() || choice_error.is_some() {
        return Ok(Some(ResolveCliModelResult {
            model: choice,
            warning: None,
            thinking_level: None,
            error: choice_error,
        }));
    }
    let fallback = parse_model_pattern(
        cli_model,
        available_models,
        ParseModelPatternOptions {
            allow_invalid_thinking_level_fallback: Some(false),
        },
    );
    if let Some(model) = fallback.model {
        return Ok(Some(ResolveCliModelResult {
            model: Some(model),
            thinking_level: fallback.thinking_level,
            warning: fallback.warning,
            error: None,
        }));
    }
    Ok(None)
}

fn resolve_custom_cli_model(
    provider: &str,
    pattern: &JsString,
    available_models: &[Model],
    options: &ResolveCliModelOptions,
    warning: Option<&JsString>,
) -> Option<ResolveCliModelResult> {
    let (fallback_pattern, fallback_thinking) = split_fallback_thinking(pattern, options.cli_thinking.is_none());
    if let Some(fallback_model) = build_fallback_model(
        provider,
        &match fallback_pattern.to_utf8() {
            Ok(id) => id,
            Err(_) => {
                return Some(ResolveCliModelResult {
                    error: Some("Model ID contains unpaired UTF-16 units".into()),
                    ..Default::default()
                });
            }
        },
        available_models,
    ) {
        let requested_thinking = options.cli_thinking.or(fallback_thinking);
        let mut model = fallback_model;
        if requested_thinking.is_some_and(|level| level != ThinkingLevel::Off) {
            model.reasoning = true;
        }
        let fallback_warning = if let Some(warning) = warning {
            js_format!(
                "{} Model \"{}\" not found for provider \"{}\". Using custom model id.",
                warning,
                fallback_pattern,
                provider
            )
        } else {
            js_format!(
                "Model \"{}\" not found for provider \"{}\". Using custom model id.",
                fallback_pattern,
                provider
            )
        };
        return Some(ResolveCliModelResult {
            model: Some(model),
            thinking_level: fallback_thinking,
            warning: Some(fallback_warning),
            error: None,
        });
    }
    None
}

fn find_provider(provider_map: &IndexMap<JsString, String>, requested: impl Into<JsString>) -> Option<String> {
    provider_map.get(&requested.into().to_lowercase()).cloned()
}

fn split_fallback_thinking(pattern: &JsString, allow_suffix: bool) -> (JsString, Option<ThinkingLevel>) {
    if !allow_suffix {
        return (pattern.clone(), None);
    }
    let Some(last_colon) = pattern.units().iter().rposition(|unit| *unit == b':' as u16) else {
        return (pattern.clone(), None);
    };
    let suffix = pattern.slice(last_colon + 1, pattern.len());
    match parse_thinking_level(&suffix) {
        Some(level) => (pattern.slice(0, last_colon), Some(level)),
        None => (pattern.clone(), None),
    }
}
