//! Native pi-claude-bridge extension.
pub mod account_profiles;
pub mod account_state;
mod auth_trace;
pub mod config;
pub mod convert;
mod lifecycle;
mod logging;
mod logging_stream;
mod logging_tools;
pub mod models;
mod native_prefix;
mod ownership;
mod process;
mod prompt;
pub mod prompt_capture;
mod provider;
mod rate_limit;
mod repair;
#[cfg(test)]
mod sdk_launch_tests;
mod session_records;
mod session_verify;
mod sessions;
mod startup_notice;
pub mod stream;
mod summaries;
mod usage;

use crate::core::{
    extensions::{
        ExtensionRegistry,
        types::{ExtensionApi, HandlerError, ProviderConfig},
    },
    model_registry::ProviderModelInput,
};
use pi_js_compat::js_json::JsValue;
use std::path::PathBuf;
use std::sync::Arc;

pub fn register(registry: &mut ExtensionRegistry) {
    register_with_ownership(registry, ownership::shared());
}

fn register_with_ownership(registry: &mut ExtensionRegistry, ownership: Arc<ownership::Ownership>) {
    registry.register_hidden(
        "<native:pi-claude-bridge>",
        Arc::new(move |pi| {
            let result = activate_with_ownership(pi, ownership.clone());
            Box::pin(async move { result })
        }),
    );
}

fn activate_with_ownership(pi: &ExtensionApi, ownership: Arc<ownership::Ownership>) -> Result<(), HandlerError> {
    let agent_dir = crate::config::get_agent_dir().map_err(|e| HandlerError::new(e.to_string()))?;
    let agent_dir = PathBuf::from(agent_dir.to_utf8().map_err(|e| HandlerError::new(e.to_string()))?);
    let source = PathBuf::from(
        pi.extension_path()
            .to_utf8()
            .map_err(|e| HandlerError::new(e.to_string()))?,
    );
    activate_with_paths(pi, ownership, source, agent_dir)
}

pub fn activate_first_party(pi: &ExtensionApi, source: PathBuf, agent_dir: PathBuf) -> Result<(), HandlerError> {
    activate_with_paths(pi, ownership::shared(), source, agent_dir)
}

fn activate_with_paths(
    pi: &ExtensionApi,
    ownership: Arc<ownership::Ownership>,
    source: PathBuf,
    agent_dir: PathBuf,
) -> Result<(), HandlerError> {
    let cwd = PathBuf::from(pi.cwd().to_utf8().map_err(|e| HandlerError::new(e.to_string()))?);
    let config_dir = crate::config::config_dir_name()
        .to_utf8()
        .map_err(|e| HandlerError::new(e.to_string()))?;
    let config = config::load_config(&agent_dir, &cwd, &config_dir);
    let settings = config
        .get("provider")
        .cloned()
        .unwrap_or(JsValue::Object(Default::default()));
    let executable = provider::executable_path(&settings, &source);
    let bridge =
        provider::BridgeProvider::with_ownership(settings.clone(), executable, Some(source), ownership.clone());
    *bridge
        .startup_notice
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(startup_notice::StartupNotice::from_config(&config, agent_dir));
    bridge
        .logs
        .as_ref()
        .map_err(|e| HandlerError::new(e.message.clone()))?
        .debug(pi_js_compat::js_format!(
            "loadConfig: {}",
            pi_js_compat::js_json::stringify_lossless(&config)
        ))?;
    let models = models::project_models(
        pi_ai::providers::models_data::provider_models("anthropic").unwrap_or_default(),
        &settings,
    );
    register_prompt_captures(pi, bridge.captures.clone())?;
    let provider_config = bridge_provider_config(&bridge, models);
    register_owned_bridge_provider(pi, &ownership, &bridge, provider_config)?;
    lifecycle::register(pi, bridge.clone())?;
    usage::register(pi, bridge.clone())?;
    register_end_turn(pi, bridge)
}

fn bridge_provider_config(bridge: &provider::BridgeProvider, models: Vec<pi_ai::types::Model>) -> ProviderConfig {
    let stream_bridge = bridge.clone();
    ProviderConfig {
        base_url: Some("claude-bridge".into()),
        api_key: Some("not-used".into()),
        api: Some("claude-bridge".into()),
        models: Some(
            models
                .into_iter()
                .map(|model| ProviderModelInput {
                    id: model.id,
                    name: model.name,
                    reasoning: model.reasoning,
                    input: model.input,
                    context_window: model.context_window,
                    max_tokens: model.max_tokens,
                    thinking_level_map: model.thinking_level_map,
                    cost: model.cost,
                    api: None,
                    base_url: None,
                    headers: None,
                    compat: None,
                })
                .collect(),
        ),
        stream_simple: Some(Arc::new(move |model, context, options| {
            stream_bridge.stream(model, context, options)
        })),
        ..Default::default()
    }
}

fn register_end_turn(pi: &ExtensionApi, bridge: provider::BridgeProvider) -> Result<(), HandlerError> {
    pi.on_agent_end(
        move |event: crate::core::extensions::types::AgentEndEvent,
              ctx: crate::core::extensions::types::ExtensionContext|
              -> crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let bridge = bridge.clone();
            Box::pin(async move {
                let messages = pi_agent_core::harness::messages::convert_to_llm(&event.messages)
                    .map_err(|e| HandlerError::new(e.message().clone()))?;
                bridge
                    .end_turn(
                        &ctx.session_manager()?.get_session_id(),
                        pi_ai::types::Context {
                            system_prompt: None,
                            messages,
                            tools: None,
                        },
                    )
                    .await?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    Ok(())
}

fn register_owned_bridge_provider(
    pi: &ExtensionApi,
    ownership: &ownership::Ownership,
    bridge: &provider::BridgeProvider,
    provider_config: ProviderConfig,
) -> Result<(), HandlerError> {
    if ownership.claim(&bridge.identity) {
        pi.register_provider("claude-bridge", provider_config)
            .map_err(HandlerError::from)?;
    } else {
        let registration_logs = bridge
            .logs
            .as_ref()
            .map_err(|e| HandlerError::new(e.message.clone()))?
            .clone();
        registration_logs.debug(format!(
            "provider: deferring registration decision to session_start (module={})",
            registration_logs.module_id
        ))?;
        let api = pi.clone();
        pi.on_session_start(
            move |_,
                  ctx: crate::core::extensions::types::ExtensionContext|
                  -> crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> {
                let api = api.clone();
                let config = provider_config.clone();
                let logs = registration_logs.clone();
                Box::pin(async move {
                    if ctx.model_registry()?.get_provider("claude-bridge").is_none() {
                        logs.debug(format!(
                            "provider: registry lacks claude-bridge, registering (module={})",
                            logs.module_id
                        ))?;
                        api.register_provider("claude-bridge", config)?;
                    } else {
                        logs.debug(format!(
                            "provider: registry already has claude-bridge, skipping registration (module={})",
                            logs.module_id
                        ))?;
                    }
                    Ok(None)
                })
            },
        )
        .map_err(HandlerError::new)?;
    }
    Ok(())
}

#[cfg(test)]
mod account_profile_tests;
#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod registration_tests;
#[cfg(test)]
mod session_tests;

fn register_prompt_captures(
    pi: &ExtensionApi,
    captures: Arc<std::sync::Mutex<prompt_capture::PromptCaptures>>,
) -> Result<(), HandlerError> {
    use crate::core::extensions::types::{
        BeforeAgentStartEvent, BeforeAgentStartEventResult, BoxFuture, ExtensionContext,
    };
    let last_options = Arc::new(std::sync::Mutex::new(None));
    let before_captures = captures.clone();
    let before_options = last_options.clone();
    pi.on_before_agent_start(
        move |event: BeforeAgentStartEvent,
              _|
              -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
            before_captures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record(&event.system_prompt, &event.system_prompt_options, "before_agent_start");
            *before_options.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(event.system_prompt_options);
            Box::pin(async { Ok(None) })
        },
    )
    .map_err(HandlerError::new)?;
    let agent_captures = captures.clone();
    let agent_options = last_options.clone();
    pi.on_agent_start(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let captures = agent_captures.clone();
            let options = agent_options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Box::pin(async move {
                if let Some(options) = options {
                    captures
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .record(&ctx.get_system_prompt()?, &options, "agent_start");
                }
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    pi.on_turn_start(
        move |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let captures = captures.clone();
            let options = last_options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Box::pin(async move {
                if let Some(options) = options {
                    captures
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .record(&ctx.get_system_prompt()?, &options, "turn_start");
                }
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)?;
    Ok(())
}
