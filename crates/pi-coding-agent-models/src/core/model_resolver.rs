//! Port of `packages/coding-agent/src/core/model-resolver.ts`.
//!
//! Model reference resolution: exact/canonical/fuzzy matching, `:thinking`
//! suffix parsing, scope globs, CLI flag resolution, and initial selection.
//! Console warnings go to stderr; `findInitialModel` returns the CLI error
//! instead of calling `process.exit`.

use indexmap::IndexMap;
use pi_agent_core::harness::ThinkingLevel;
use pi_ai::models::models_are_equal;
use pi_ai::types::Model;
use pi_js_compat::minimatch::{MinimatchOptions, minimatch};
use pi_js_compat::{js_format, js_json::JsString};

use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::model_registry::ModelRegistry;

/// Default model IDs for each known provider.
pub const DEFAULT_MODEL_PER_PROVIDER: &[(&str, &str)] = &[
    ("amazon-bedrock", "us.anthropic.claude-opus-4-6-v1"),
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
    ("github-copilot", "gpt-5.4"),
    ("openrouter", "moonshotai/kimi-k2.6"),
    ("vercel-ai-gateway", "zai/glm-5.1"),
    ("xai", "grok-4.20-0309-reasoning"),
    ("groq", "openai/gpt-oss-120b"),
    ("cerebras", "zai-glm-4.7"),
    ("zai", "glm-5.1"),
    ("zai-coding-cn", "glm-5.1"),
    ("mistral", "devstral-medium-latest"),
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
];

/// `defaultModelPerProvider[provider]`.
pub fn default_model_for_provider(provider: &str) -> Option<&'static str> {
    DEFAULT_MODEL_PER_PROVIDER
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, model)| *model)
}

/// One scoped model plus its optional thinking level.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopedModel {
    pub model: Model,
    /// Set when the pattern carried an explicit `:level` suffix.
    pub thinking_level: Option<ThinkingLevel>,
}

/// Result of [`parse_model_pattern`].
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedModelResult {
    pub model: Option<Model>,
    pub thinking_level: Option<ThinkingLevel>,
    pub warning: Option<JsString>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ParseModelPatternOptions {
    /// Defaults to true; CLI `--model` parsing sets it false.
    pub allow_invalid_thinking_level_fallback: Option<bool>,
}

/// A structured scope warning (`ModelScopeDiagnostic`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelScopeDiagnostic {
    pub diagnostic_type: &'static str,
    pub message: JsString,
    pub pattern: JsString,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolveModelScopeResult {
    pub scoped_models: Vec<ScopedModel>,
    pub diagnostics: Vec<ModelScopeDiagnostic>,
}

/// Borrowed structural surface used by the frozen resolver; no defaults or state.
/// ModelRegistry is the only production implementation; tests provide exact input lists.
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};

pub trait ModelResolverRegistry: Send + Sync {
    fn get_all(&self) -> Vec<Model>;
    fn get_available(&self) -> Result<Vec<Model>, NativeNodeError>;
    fn find(&self, provider: &str, model_id: &str) -> Option<Model>;
    fn has_configured_auth(&self, model: &Model) -> Result<bool, NativeNodeError>;
    fn is_model_disabled(&self, provider: &str, model_id: &str) -> bool;
    fn has_disabled_model_id(&self, model_id: &str) -> bool;
}
impl ModelResolverRegistry for ModelRegistry {
    fn get_all(&self) -> Vec<Model> {
        ModelRegistry::get_all(self)
    }
    fn get_available(&self) -> Result<Vec<Model>, NativeNodeError> {
        ModelRegistry::get_available(self)
    }
    fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
        ModelRegistry::find(self, provider, model_id)
    }
    fn has_configured_auth(&self, model: &Model) -> Result<bool, NativeNodeError> {
        ModelRegistry::has_configured_auth(self, model)
    }
    fn is_model_disabled(&self, provider: &str, model_id: &str) -> bool {
        ModelRegistry::is_model_disabled(self, provider, model_id)
    }
    fn has_disabled_model_id(&self, model_id: &str) -> bool {
        ModelRegistry::has_disabled_model_id(self, model_id)
    }
}

/// Optional scope behavior matching `resolveModelScopeWithDiagnostics`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolveModelScopeOptions {
    pub include_unauthenticated: bool,
}

/// `isAlias`: no `-YYYYMMDD` suffix, or an explicit `-latest` alias.
fn is_alias(id: &str) -> bool {
    if id.ends_with("-latest") {
        return true;
    }
    !has_date_suffix(id)
}

fn has_date_suffix(id: &str) -> bool {
    let Some((_, suffix)) = id.rsplit_once('-') else {
        return false;
    };
    suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_digit())
}

fn parse_thinking_level(value: &JsString) -> Option<ThinkingLevel> {
    value.to_utf8().ok().as_deref().and_then(ThinkingLevel::parse)
}

/// Finds an exact model reference: canonical `provider/model`, explicit
/// `provider/model` split, then a bare model id. Ambiguous matches are rejected.
pub fn find_exact_model_reference_match(model_reference: &JsString, available_models: &[Model]) -> Option<Model> {
    let trimmed = model_reference.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.to_lowercase();

    let canonical: Vec<&Model> = available_models
        .iter()
        .filter(|model| js_format!("{}/{}", model.provider, model.id).to_lowercase() == normalized)
        .collect();
    match canonical.len() {
        1 => return Some(canonical[0].clone()),
        0 => {}
        _ => return None,
    }

    if let Some(slash_index) = trimmed.find_from('/', 0) {
        let provider = trimmed.slice(0, slash_index).trim();
        let model_id = trimmed.slice(slash_index + 1, trimmed.len()).trim();
        if !provider.is_empty() && !model_id.is_empty() {
            let provider_matches: Vec<&Model> = available_models
                .iter()
                .filter(|model| {
                    JsString::from(&model.provider).to_lowercase() == provider.to_lowercase()
                        && JsString::from(&model.id).to_lowercase() == model_id.to_lowercase()
                })
                .collect();
            match provider_matches.len() {
                1 => return Some(provider_matches[0].clone()),
                0 => {}
                _ => return None,
            }
        }
    }

    let id_matches: Vec<&Model> = available_models
        .iter()
        .filter(|model| JsString::from(&model.id).to_lowercase() == normalized)
        .collect();
    (id_matches.len() == 1).then(|| id_matches[0].clone())
}

/// Exact match first, then partial id/name matching with alias preference.
fn try_match_model(model_pattern: &JsString, available_models: &[Model]) -> Option<Model> {
    if let Some(exact) = find_exact_model_reference_match(model_pattern, available_models) {
        return Some(exact);
    }
    if let Some(slash_index) = model_pattern.find_from('/', 0) {
        let provider = model_pattern.slice(0, slash_index).to_lowercase();
        let provider_models: Vec<Model> = available_models
            .iter()
            .filter(|model| JsString::from(&model.provider).to_lowercase() == provider)
            .cloned()
            .collect();
        if !provider_models.is_empty()
            && let Some(match_in_provider) = try_match_model(
                &model_pattern.slice(slash_index + 1, model_pattern.len()),
                &provider_models,
            )
        {
            return Some(match_in_provider);
        }
    }
    let needle = model_pattern.to_lowercase();
    let exact_ids: Vec<&Model> = available_models
        .iter()
        .filter(|model| JsString::from(&model.id).to_lowercase() == needle)
        .collect();
    let matches: Vec<&Model> = if exact_ids.is_empty() {
        available_models
            .iter()
            .filter(|model| {
                JsString::from(&model.id).to_lowercase().contains(&needle)
                    || JsString::from(&model.name).to_lowercase().contains(&needle)
            })
            .collect()
    } else {
        exact_ids
    };
    if matches.is_empty() {
        return None;
    }
    let aliases: Vec<&Model> = matches.iter().copied().filter(|model| is_alias(&model.id)).collect();
    let mut candidates = if aliases.is_empty() {
        matches.into_iter().filter(|model| !is_alias(&model.id)).collect()
    } else {
        aliases
    };
    candidates.sort_by(|left, right| pi_js_compat::locale_compare(&right.id, &left.id));
    candidates.first().map(|model| (*model).clone())
}

fn build_fallback_model(provider: &str, model_id: &str, available_models: &[Model]) -> Option<Model> {
    let provider_models: Vec<&Model> = available_models
        .iter()
        .filter(|model| model.provider == provider)
        .collect();
    if provider_models.is_empty() {
        return None;
    }
    let base = default_model_for_provider(provider)
        .and_then(|default_id| provider_models.iter().find(|model| model.id == default_id).copied())
        .unwrap_or(provider_models[0]);
    let mut fallback = base.clone();
    fallback.id = model_id.to_owned();
    fallback.name = model_id.into();
    Some(fallback)
}

/// Parses `pattern[:thinking]`, tolerating colons inside model ids.
pub fn parse_model_pattern(
    pattern: &JsString,
    available_models: &[Model],
    options: ParseModelPatternOptions,
) -> ParsedModelResult {
    if let Some(model) = try_match_model(pattern, available_models) {
        return ParsedModelResult {
            model: Some(model),
            thinking_level: None,
            warning: None,
        };
    }
    let Some(last_colon_index) = pattern.units().iter().rposition(|unit| *unit == b':' as u16) else {
        return ParsedModelResult {
            model: None,
            thinking_level: None,
            warning: None,
        };
    };
    let prefix = pattern.slice(0, last_colon_index);
    let suffix = pattern.slice(last_colon_index + 1, pattern.len());

    if let Some(level) = parse_thinking_level(&suffix) {
        let result = parse_model_pattern(&prefix, available_models, options);
        if result.model.is_some() {
            return ParsedModelResult {
                model: result.model,
                thinking_level: if result.warning.is_some() { None } else { Some(level) },
                warning: result.warning,
            };
        }
        return result;
    }

    if !options.allow_invalid_thinking_level_fallback.unwrap_or(true) {
        return ParsedModelResult {
            model: None,
            thinking_level: None,
            warning: None,
        };
    }
    let result = parse_model_pattern(&prefix, available_models, options);
    if result.model.is_some() {
        return ParsedModelResult {
            model: result.model,
            thinking_level: None,
            warning: Some(js_format!(
                "Invalid thinking level \"{}\" in pattern \"{}\". Using default instead.",
                suffix,
                pattern
            )),
        };
    }
    result
}

fn contains_glob_characters(pattern: &JsString) -> bool {
    ['*', '?', '['].iter().any(|unit| pattern.contains(*unit))
}

fn glob_matches(path: impl Into<JsString>, pattern: &JsString) -> bool {
    minimatch(
        path,
        pattern,
        &MinimatchOptions {
            nocase: true,
            ..Default::default()
        },
    )
}

fn matches_model_glob(reference: &JsString, pattern: &JsString) -> bool {
    glob_matches(reference.replace("/", "\0"), &pattern.replace("/", "\0"))
}

fn matching_glob_models<'a>(models: &'a [Model], pattern: &JsString) -> Vec<&'a Model> {
    models
        .iter()
        .filter(|model| {
            let model_id = JsString::from(model.id.as_str());
            matches_model_glob(&js_format!("{}/{}", model.provider, model.id), pattern)
                || matches_model_glob(&model_id, pattern)
        })
        .collect()
}

/// Resolves scope patterns against a fixed model list.
pub fn resolve_model_scope_from_models(patterns: &[JsString], models: &[Model]) -> ResolveModelScopeResult {
    let mut scoped_models: Vec<ScopedModel> = Vec::new();
    let mut diagnostics: Vec<ModelScopeDiagnostic> = Vec::new();

    for pattern in patterns {
        if contains_glob_characters(pattern) {
            let colon_index = pattern.units().iter().rposition(|unit| *unit == b':' as u16);
            let suffix = colon_index.map(|colon| pattern.slice(colon + 1, pattern.len()));
            let level_suffix = suffix.as_ref().and_then(parse_thinking_level);
            let exact_model = find_exact_model_reference_match(pattern, models);
            let exact_base = if exact_model.is_none() && level_suffix.is_some() {
                colon_index
                    .map(|colon| pattern.slice(0, colon))
                    .and_then(|base| find_exact_model_reference_match(&base, models))
            } else {
                None
            };
            let mut thinking_level = if exact_base.is_some() { level_suffix } else { None };
            let mut matching = if let Some(model) = exact_model.as_ref() {
                vec![model]
            } else if let Some(model) = exact_base.as_ref() {
                vec![model]
            } else {
                matching_glob_models(models, pattern)
            };
            if matching.is_empty()
                && let (Some(colon), Some(suffix)) = (colon_index, suffix.as_ref())
            {
                matching = matching_glob_models(models, &pattern.slice(0, colon));
                if !matching.is_empty() {
                    thinking_level = level_suffix;
                    if thinking_level.is_none() {
                        diagnostics.push(ModelScopeDiagnostic {
                            diagnostic_type: "warning",
                            message: js_format!(
                                "Invalid thinking level \"{}\" in pattern \"{}\". Using default instead.",
                                suffix,
                                pattern
                            ),
                            pattern: pattern.clone(),
                        });
                    }
                }
            }
            if matching.is_empty() {
                diagnostics.push(no_match_diagnostic(pattern));
                continue;
            }
            for model in matching {
                push_unique(&mut scoped_models, model.clone(), thinking_level);
            }
            continue;
        }

        let parsed = parse_model_pattern(pattern, models, ParseModelPatternOptions::default());
        if let Some(warning) = parsed.warning {
            diagnostics.push(ModelScopeDiagnostic {
                diagnostic_type: "warning",
                message: warning,
                pattern: pattern.clone(),
            });
        }
        match parsed.model {
            Some(model) => push_unique(&mut scoped_models, model, parsed.thinking_level),
            None => diagnostics.push(no_match_diagnostic(pattern)),
        }
    }

    ResolveModelScopeResult {
        scoped_models,
        diagnostics,
    }
}

fn no_match_diagnostic(pattern: &JsString) -> ModelScopeDiagnostic {
    ModelScopeDiagnostic {
        diagnostic_type: "warning",
        message: js_format!("No models match pattern \"{}\"", pattern),
        pattern: pattern.to_owned(),
    }
}

fn push_unique(scoped_models: &mut Vec<ScopedModel>, model: Model, thinking_level: Option<ThinkingLevel>) {
    if scoped_models
        .iter()
        .any(|scoped| models_are_equal(Some(&scoped.model), Some(&model)))
    {
        return;
    }
    scoped_models.push(ScopedModel { model, thinking_level });
}

/// Resolves scope patterns against available models, or the full catalog when requested.
pub async fn resolve_model_scope_with_diagnostics(
    patterns: &[JsString],
    registry: &dyn ModelResolverRegistry,
    options: Option<ResolveModelScopeOptions>,
) -> Result<ResolveModelScopeResult, NativeNodeError> {
    if patterns.is_empty() {
        return Ok(ResolveModelScopeResult::default());
    }
    let models = if options.is_some_and(|options| options.include_unauthenticated) {
        registry.get_all()
    } else {
        registry.get_available()?
    };
    Ok(resolve_model_scope_from_models(patterns, &models))
}

/// Resolves scope patterns without printing; startup owns diagnostic presentation.
pub async fn resolve_model_scope(
    patterns: &[JsString],
    registry: &dyn ModelResolverRegistry,
    options: Option<ResolveModelScopeOptions>,
) -> Result<Vec<ScopedModel>, NativeNodeError> {
    Ok(resolve_model_scope_with_diagnostics(patterns, registry, options)
        .await?
        .scoped_models)
}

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

fn not_found_cli_model(display: JsString, warning: Option<JsString>) -> ResolveCliModelResult {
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
        return Ok(not_found_cli_model(display, None));
    }
    let available_models = registry.get_all();
    if available_models.is_empty() {
        return Ok(ResolveCliModelResult {
            error: Some("No models available. Check your installation or add models to models.json.".into()),
            ..Default::default()
        });
    }

    let (mut provider, mut pattern, inferred_provider) =
        match resolve_cli_provider_pattern(cli_model, cli_provider, &available_models) {
            Ok(resolved) => resolved,
            Err(error) => {
                return Ok(ResolveCliModelResult {
                    error: Some(error),
                    ..Default::default()
                });
            }
        };

    if provider.is_none()
        && let Some(result) = resolve_unscoped_exact_cli_model(
            cli_model,
            &available_models,
            registry,
            options.inline_api_key,
            &mut provider,
        )?
    {
        return Ok(result);
    }

    if cli_provider.is_some()
        && let Some(provider) = &provider
    {
        let prefix = js_format!("{}/", provider);
        if starts_with_case_insensitive(cli_model, &prefix) {
            pattern = cli_model.slice(prefix.len(), cli_model.len());
        }
    }

    let parsed = parse_cli_model_candidates(
        &pattern,
        provider.as_deref(),
        &available_models,
        registry,
        options.inline_api_key,
    )?;
    let warning = parsed.warning.clone();
    if let Some(model) = parsed.model {
        if inferred_provider
            && let Some(raw_match) = select_authenticated_raw_cli_model(
                cli_model,
                parsed.thinking_level,
                &model,
                &available_models,
                registry,
                options.inline_api_key,
            )?
        {
            return Ok(ResolveCliModelResult {
                model: Some(raw_match),
                thinking_level: parsed.thinking_level,
                warning: None,
                error: None,
            });
        }
        return Ok(ResolveCliModelResult {
            model: Some(model),
            thinking_level: parsed.thinking_level,
            warning,
            error: None,
        });
    }

    if inferred_provider
        && let Some(result) =
            resolve_inferred_provider_fallback(cli_model, &available_models, registry, options.inline_api_key)?
    {
        return Ok(result);
    }

    if let Some(provider) = &provider
        && let Some(result) = resolve_custom_cli_model(provider, &pattern, &available_models, options, warning.as_ref())
    {
        return Ok(result);
    }

    let display = match &provider {
        Some(provider) => js_format!("{}/{}", provider, pattern),
        None => cli_model.clone(),
    };
    Ok(not_found_cli_model(display, warning))
}

fn resolve_cli_provider_pattern(
    cli_model: &JsString,
    cli_provider: Option<&str>,
    available_models: &[Model],
) -> Result<(Option<String>, JsString, bool), JsString> {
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

    Ok((provider, pattern, inferred_provider))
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
    provider: &mut Option<String>,
) -> Result<Option<ResolveCliModelResult>, NativeNodeError> {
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
        if !by_base_id {
            return Ok(Some(ResolveCliModelResult {
                model: Some(model),
                ..Default::default()
            }));
        }
        *provider = Some(model.provider);
    } else if let Some(error) = choice_error {
        return Ok(Some(ResolveCliModelResult {
            error: Some(error),
            ..Default::default()
        }));
    } else {
        for id in disabled_model_ids(cli_model) {
            if let Ok(id) = id.to_utf8()
                && registry.has_disabled_model_id(&id)
            {
                return Ok(Some(not_found_cli_model(cli_model.clone(), None)));
            }
        }
    }
    Ok(None)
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
            .map(|colon| cli_model.slice(0, colon))
            .unwrap_or_else(|| cli_model.clone())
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
        let fallback_warning = match warning {
            Some(warning) => js_format!(
                "{} Model \"{}\" not found for provider \"{}\". Using custom model id.",
                warning,
                fallback_pattern,
                provider
            ),
            None => js_format!(
                "Model \"{}\" not found for provider \"{}\". Using custom model id.",
                fallback_pattern,
                provider
            ),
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

#[derive(Debug, Clone, Default)]
pub struct FindInitialModelOptions {
    pub cli_provider: Option<String>,
    pub cli_model: Option<JsString>,
    pub scoped_models: Vec<ScopedModel>,
    pub is_continuing: bool,
    pub default_provider: Option<String>,
    pub default_model_id: Option<String>,
    pub default_thinking_level: Option<ThinkingLevel>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InitialModelResult {
    pub model: Option<Model>,
    pub thinking_level: ThinkingLevel,
    pub fallback_message: Option<JsString>,
}

fn continuing_session_fallback_message(options: &FindInitialModelOptions) -> JsString {
    let configured_default = options
        .default_provider
        .as_deref()
        .filter(|provider| !provider.is_empty())
        .zip(
            options
                .default_model_id
                .as_deref()
                .filter(|model_id| !model_id.is_empty()),
        );
    let reason = match configured_default {
        Some((provider, model_id)) => format!("the default model {provider}/{model_id} is not available"),
        None => "no default model is set".to_owned(),
    };
    JsString::from(format!(
        "Could not restore a model: the session records none and {reason}. Select a model."
    ))
}

/// Picks a CLI, scoped, or saved-default model; only new sessions may use any available model.
///
/// The TypeScript source calls `process.exit(1)` on a CLI resolution error;
/// Rust returns that message as `Err` so the CLI owns process termination.
pub async fn find_initial_model(
    options: &FindInitialModelOptions,
    registry: &dyn ModelResolverRegistry,
) -> Result<InitialModelResult, NativeNodeError> {
    if let (Some(cli_provider), Some(cli_model)) = (
        options.cli_provider.as_ref().filter(|provider| !provider.is_empty()),
        options.cli_model.as_ref().filter(|model| !model.is_empty()),
    ) {
        let resolved = resolve_cli_model(
            &ResolveCliModelOptions {
                cli_provider: Some(cli_provider.clone()),
                cli_model: Some(cli_model.clone()),
                cli_thinking: None,
                inline_api_key: false,
            },
            registry,
        )?;
        if let Some(error) = resolved.error {
            return Err(NativeNodeError::from_constructor(NativeErrorClass::Error, error));
        }
        if let Some(model) = resolved.model {
            return Ok(InitialModelResult {
                model: Some(model),
                thinking_level: DEFAULT_THINKING_LEVEL,
                fallback_message: None,
            });
        }
    }

    if let Some(first) = options.scoped_models.first()
        && !options.is_continuing
    {
        return Ok(InitialModelResult {
            model: Some(first.model.clone()),
            thinking_level: first
                .thinking_level
                .or(options.default_thinking_level)
                .unwrap_or(DEFAULT_THINKING_LEVEL),
            fallback_message: None,
        });
    }

    if let (Some(provider), Some(model_id)) = (&options.default_provider, &options.default_model_id)
        && let Some(found) = registry.find(provider, model_id)
        && registry.has_configured_auth(&found)?
    {
        return Ok(InitialModelResult {
            model: Some(found),
            thinking_level: options.default_thinking_level.unwrap_or(DEFAULT_THINKING_LEVEL),
            fallback_message: None,
        });
    }

    if options.is_continuing {
        return Ok(InitialModelResult {
            model: None,
            thinking_level: DEFAULT_THINKING_LEVEL,
            fallback_message: Some(continuing_session_fallback_message(options)),
        });
    }

    let available = registry.get_available()?;
    if let Some(model) = preferred_available_model(&available) {
        return Ok(InitialModelResult {
            model: Some(model),
            thinking_level: DEFAULT_THINKING_LEVEL,
            fallback_message: None,
        });
    }

    Ok(InitialModelResult {
        model: None,
        thinking_level: DEFAULT_THINKING_LEVEL,
        fallback_message: None,
    })
}

fn preferred_available_model(available: &[Model]) -> Option<Model> {
    for (provider, default_id) in DEFAULT_MODEL_PER_PROVIDER {
        if let Some(found) = available
            .iter()
            .find(|model| model.provider == *provider && model.id == *default_id)
        {
            return Some(found.clone());
        }
    }
    available.first().cloned()
}
