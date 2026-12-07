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
use pi_js_compat::minimatch::{Minimatch, MinimatchOptions, compile_minimatch};
use pi_js_compat::{js_format, js_json::JsString};

use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::model_registry::ModelRegistry;

mod cli_model;
mod initial_model;
mod scope;

pub use cli_model::{ResolveCliModelOptions, ResolveCliModelResult, resolve_cli_model};
pub use initial_model::{FindInitialModelOptions, InitialModelResult, find_initial_model};
pub use scope::{resolve_model_scope, resolve_model_scope_from_models, resolve_model_scope_with_diagnostics};

/// Default model IDs for each known provider.
pub const DEFAULT_MODEL_PER_PROVIDER: &[(&str, &str)] = &[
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

/// Borrowed structural surface used by the resolver; no defaults or state.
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

    let mut canonical = available_models
        .iter()
        .filter(|model| js_format!("{}/{}", model.provider, model.id).to_lowercase() == normalized);
    if let Some(first) = canonical.next() {
        return canonical.next().is_none().then(|| first.clone());
    }

    if let Some(slash_index) = trimmed.find_from('/', 0) {
        let provider = trimmed.slice(0, slash_index).trim().to_lowercase();
        let model_id = trimmed.slice(slash_index + 1, trimmed.len()).trim().to_lowercase();
        if !provider.is_empty() && !model_id.is_empty() {
            let mut matches = available_models.iter().filter(|model| {
                JsString::from(&model.provider).to_lowercase() == provider
                    && JsString::from(&model.id).to_lowercase() == model_id
            });
            if let Some(first) = matches.next() {
                return matches.next().is_none().then(|| first.clone());
            }
        }
    }

    let mut matches = available_models
        .iter()
        .filter(|model| JsString::from(&model.id).to_lowercase() == normalized);
    let first = matches.next()?;
    matches.next().is_none().then(|| first.clone())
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
    let exact_ids = available_models
        .iter()
        .filter(|model| JsString::from(&model.id).to_lowercase() == needle);
    if let Some(best) = preferred_model(exact_ids) {
        return Some(best.clone());
    }
    let partial = available_models.iter().filter(|model| {
        JsString::from(&model.id).to_lowercase().contains(&needle) || model.name.to_lowercase().contains(&needle)
    });
    preferred_model(partial).cloned()
}

fn preferred_model<'a>(matches: impl Iterator<Item = &'a Model>) -> Option<&'a Model> {
    matches.reduce(|best, candidate| {
        let rank = is_alias(&candidate.id)
            .cmp(&is_alias(&best.id))
            .then_with(|| pi_js_compat::locale_compare(&candidate.id, &best.id));
        if rank.is_gt() { candidate } else { best }
    })
}

fn build_fallback_model(provider: &str, model_id: &str, available_models: &[Model]) -> Option<Model> {
    let mut provider_models = available_models.iter().filter(|model| model.provider == provider);
    let first = provider_models.clone().next()?;
    let base = default_model_for_provider(provider)
        .and_then(|default_id| provider_models.find(|model| model.id == default_id))
        .unwrap_or(first);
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
