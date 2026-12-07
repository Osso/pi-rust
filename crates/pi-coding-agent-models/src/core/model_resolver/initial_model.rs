//! Initial model selection for new and continued sessions.

use super::*;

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
/// Returns CLI resolution errors so the CLI owns process termination with exit status 1.
pub fn find_initial_model(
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
