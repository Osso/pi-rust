//! Native pi-claude-bridge extension.
pub mod account_profiles;
pub mod account_state;
pub mod config;
pub mod convert;
pub mod credentials;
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
use pi_js_compat::js_json::{JsString, JsValue};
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
    let config = load_bridge_config(pi, &agent_dir)?;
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
    log_loaded_config(&bridge, &config)?;
    let models = models::project_models(
        pi_ai::providers::models_data::provider_models("anthropic").unwrap_or_default(),
        &settings,
    );
    register_prompt_captures(pi, bridge.captures.clone())?;
    let accounts = configured_accounts(&settings)?;
    let provider_config = bridge_provider_config(&bridge, models, &accounts);
    register_owned_bridge_provider(pi, &ownership, &bridge, provider_config)?;
    lifecycle::register(pi, bridge.clone())?;
    usage::register(pi, bridge.clone())?;
    register_login_providers(pi, accounts)?;
    register_end_turn(pi, bridge)
}

fn configured_accounts(settings: &JsValue) -> Result<Vec<String>, HandlerError> {
    Ok(
        match account_profiles::configured_names(settings).map_err(HandlerError::from)? {
            Some(names) => names.iter().map(JsString::to_utf8_lossy).collect(),
            None => vec![credentials::DEFAULT_ACCOUNT.to_owned()],
        },
    )
}

/// Lists every account's login in `/login`. Model-registry refreshes reset OAuth
/// registrations, so they are repeated at each session start.
fn register_login_providers(pi: &ExtensionApi, accounts: Vec<String>) -> Result<(), HandlerError> {
    let register = move || {
        accounts
            .iter()
            .for_each(|account| credentials::register_oauth_provider(account))
    };
    register();
    pi.on_session_start(
        move |_, _| -> crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> {
            register();
            Box::pin(async { Ok(None) })
        },
    )
    .map_err(HandlerError::new)
}

fn log_loaded_config(bridge: &provider::BridgeProvider, config: &JsValue) -> Result<(), HandlerError> {
    bridge
        .logs
        .as_ref()
        .map_err(|e| HandlerError::new(e.message.clone()))?
        .debug(pi_js_compat::js_format!(
            "loadConfig: {}",
            pi_js_compat::js_json::stringify_lossless(config)
        ))?;
    Ok(())
}

fn load_bridge_config(pi: &ExtensionApi, agent_dir: &std::path::Path) -> Result<JsValue, HandlerError> {
    let cwd = PathBuf::from(pi.cwd().to_utf8().map_err(|e| HandlerError::new(e.to_string()))?);
    let config_dir = crate::config::config_dir_name()
        .to_utf8()
        .map_err(|e| HandlerError::new(e.to_string()))?;
    Ok(config::load_config(agent_dir, &cwd, &config_dir))
}

/// The models authenticate only through the accounts' Claude subscription logins.
fn bridge_provider_config(
    bridge: &provider::BridgeProvider,
    models: Vec<pi_ai::types::Model>,
    accounts: &[String],
) -> ProviderConfig {
    let stream_bridge = bridge.clone();
    ProviderConfig {
        base_url: Some("claude-bridge".into()),
        login_providers: Some(accounts.iter().map(|account| credentials::auth_key(account)).collect()),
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
        return Ok(());
    }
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
                register_bridge_provider_if_missing(&api, &ctx, config, &logs)?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

/// Registers the bridge provider at session start unless another module already did.
fn register_bridge_provider_if_missing(
    api: &ExtensionApi,
    ctx: &crate::core::extensions::types::ExtensionContext,
    config: ProviderConfig,
    logs: &logging::Logs,
) -> Result<(), HandlerError> {
    if ctx.model_registry()?.get_provider("claude-bridge").is_some() {
        logs.debug(format!(
            "provider: registry already has claude-bridge, skipping registration (module={})",
            logs.module_id
        ))?;
        return Ok(());
    }
    logs.debug(format!(
        "provider: registry lacks claude-bridge, registering (module={})",
        logs.module_id
    ))?;
    api.register_provider("claude-bridge", config)?;
    Ok(())
}

#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod registration_tests;
#[cfg(test)]
mod session_tests;

type LastPromptOptions = Arc<std::sync::Mutex<Option<crate::core::system_prompt::BuildSystemPromptOptions>>>;
type SharedPromptCaptures = Arc<std::sync::Mutex<prompt_capture::PromptCaptures>>;

fn register_prompt_captures(pi: &ExtensionApi, captures: SharedPromptCaptures) -> Result<(), HandlerError> {
    use crate::core::extensions::types::{BeforeAgentStartEvent, BeforeAgentStartEventResult, BoxFuture};
    let last_options: LastPromptOptions = Arc::new(std::sync::Mutex::new(None));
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
    pi.on_agent_start(recapture_system_prompt(
        captures.clone(),
        last_options.clone(),
        "agent_start",
    ))
    .map_err(HandlerError::new)?;
    pi.on_turn_start(recapture_system_prompt(captures, last_options, "turn_start"))
        .map_err(HandlerError::new)?;
    Ok(())
}

/// Records the current system prompt with the options last seen at `before_agent_start`.
fn recapture_system_prompt<E: Send + 'static>(
    captures: SharedPromptCaptures,
    last_options: LastPromptOptions,
    source: &'static str,
) -> impl crate::core::extensions::types::Handler<E, ()> + 'static {
    move |_: E,
          ctx: crate::core::extensions::types::ExtensionContext|
          -> crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> {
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
                    .record(&ctx.get_system_prompt()?, &options, source);
            }
            Ok(None)
        })
    }
}
