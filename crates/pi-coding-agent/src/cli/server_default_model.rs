//! The model and effort that new sessions of this host start with (global settings).

use pi_ai::models::get_supported_thinking_levels;
use pi_ai::types::Model;
use pi_js_compat::js_json::{JsString, JsValue};

use super::args::parse_thinking_level;
use super::server_command::CommandContext;
use crate::core::auth_storage::AuthStorage;
use crate::core::model_registry::ModelRegistry;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

/// A refusal with its protocol error code.
type Refusal = (&'static str, JsString);

struct DefaultModelChange {
    model: Option<(String, String)>,
    thinking_level: Option<String>,
}

pub(super) async fn get(context: &CommandContext<'_>) -> Result<(), JsString> {
    let data = tokio::task::spawn_blocking(|| describe(&load_settings()?, &load_registry()?))
        .await
        .map_err(error_text)??;
    context.respond(data);
    Ok(())
}

pub(super) async fn set(context: &CommandContext<'_>) -> Result<(), JsString> {
    let change = match read_change(context) {
        Ok(change) => change,
        Err((code, message)) => {
            context.fail(code, message);
            return Ok(());
        }
    };
    let saved = tokio::task::spawn_blocking(move || save(&change))
        .await
        .map_err(error_text)?;
    match saved {
        Ok(data) => {
            #[cfg(target_os = "linux")]
            if context.state.file_manager_pilot {
                let socket = pi_coding_agent_base::server_wire::socket_path().map_err(error_text)?;
                super::server_daemon::project_models::publish_preferences(&socket).map_err(error_text)?;
            }
            context.respond(data);
        }
        Err((code, message)) => context.fail(code, message),
    }
    Ok(())
}

fn read_change(context: &CommandContext<'_>) -> Result<DefaultModelChange, Refusal> {
    let field = |key: &str| match context.frame.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_string()
            .and_then(|text| text.to_utf8().ok())
            .filter(|text| !text.is_empty())
            .map(Some)
            .ok_or_else(|| invalid(&format!("{key} must be a non-empty string"))),
    };
    let model = match (field("provider")?, field("modelId")?) {
        (Some(provider), Some(id)) => Some((provider, id)),
        (None, None) => None,
        _ => return Err(invalid("provider and modelId must be given together")),
    };
    let thinking_level = field("thinkingLevel")?;
    if model.is_none() && thinking_level.is_none() {
        return Err(invalid("Give provider and modelId, thinkingLevel, or all three"));
    }
    Ok(DefaultModelChange { model, thinking_level })
}

fn save(change: &DefaultModelChange) -> Result<JsValue, Refusal> {
    let failed = |message: JsString| ("internal", message);
    let registry = load_registry().map_err(failed)?;
    let mut settings = load_settings().map_err(failed)?;
    let level = change
        .thinking_level
        .as_deref()
        .map(|level| parse_thinking_level(level).ok_or_else(|| invalid(&format!("Unknown thinkingLevel: {level}"))))
        .transpose()?;
    if let Some((provider, id)) = &change.model {
        let model = registry.find(provider.as_str(), id.as_str());
        let usable = model.map(|model| registry.has_configured_auth(&model)).transpose();
        if usable.map_err(|error| failed(error_text(error)))? != Some(true) {
            let message = format!("Model {provider}/{id} is unknown or has no credentials on this host");
            return Err(("unknown_model", message.into()));
        }
        settings.set_default_model_and_provider(provider, id);
    }
    if let Some(level) = level {
        settings.set_default_thinking_level(level);
    }
    settings.flush();
    if let Some(error) = settings.drain_errors().first() {
        return Err(failed(error.message.clone()));
    }
    describe(&settings, &registry).map_err(failed)
}

fn describe(settings: &SettingsManager, registry: &ModelRegistry) -> Result<JsValue, JsString> {
    let models: Vec<JsValue> = registry
        .get_available()
        .map_err(error_text)?
        .iter()
        .map(describe_model)
        .collect();
    Ok(pi_js_compat::js_json!({
        "provider": settings.get_default_provider(),
        "modelId": settings.get_default_model(),
        "thinkingLevel": settings.get_default_thinking_level().map(|level| level.as_str()),
        "models": models,
    }))
}

fn describe_model(model: &Model) -> JsValue {
    pi_js_compat::js_json!({
        "provider": model.provider,
        "id": model.id,
        "name": model.name,
        "thinkingLevels": get_supported_thinking_levels(model),
    })
}

fn load_registry() -> Result<ModelRegistry, JsString> {
    let storage = AuthStorage::create(None).map_err(error_text)?;
    ModelRegistry::create(storage, None).map_err(error_text)
}

fn load_settings() -> Result<SettingsManager, JsString> {
    let agent_dir = crate::config::get_agent_dir().map_err(error_text)?;
    let options = SettingsManagerCreateOptions {
        project_trusted: Some(false),
    };
    let settings = SettingsManager::create(&agent_dir, Some(&agent_dir), options).map_err(error_text)?;
    match settings.global_settings_load_error() {
        Some(error) => Err(error.clone()),
        None => Ok(settings),
    }
}

fn invalid(message: &str) -> Refusal {
    ("invalid_request", message.into())
}

fn error_text(error: impl std::fmt::Display) -> JsString {
    error.to_string().into()
}
