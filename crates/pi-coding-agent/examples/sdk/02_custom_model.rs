//! Select a model from the runtime, including custom and authenticated models.
mod common;
mod error;
use pi_agent_core::ThinkingLevel;
use pi_coding_agent::core::{model_registry::ModelRegistry, sdk::CreateAgentSessionOptions};
use pi_js_compat::js_json::JsString;
use std::io::Write;
use std::sync::{Arc, Mutex};

pub async fn run(
    mut options: CreateAgentSessionOptions,
    mut output: impl Write + Send + 'static,
    colors: bool,
) -> Result<(), pi_ai::request::CallbackError> {
    let runtime = match options.model_registry.take() {
        Some(runtime) => runtime,
        None => ModelRegistry::create(
            pi_coding_agent::core::auth_storage::AuthStorage::create(None)
                .map_err(pi_ai::request::CallbackError::from)?,
            None,
        )?,
    };
    report_known_models(&runtime, &mut output)?;
    let available = runtime.get_available().map_err(pi_ai::request::CallbackError::from)?;
    report_available(&available, &mut output, colors)?;
    if let Some(model) = available.first() {
        options.model = Some(model.clone());
        options.model_registry = Some(runtime);
        options.thinking_level = Some(ThinkingLevel::Medium);
        common::stream(
            options,
            "Say hello in one sentence.",
            "",
            "\n",
            Arc::new(Mutex::new(output)),
        )
        .await?;
    }
    Ok(())
}
fn report_known_models(runtime: &ModelRegistry, output: &mut impl Write) -> Result<(), JsString> {
    for (provider, id, label) in [
        ("anthropic", "claude-opus-4-5", "Found model"),
        ("my-provider", "my-model", "Found custom model"),
    ] {
        if let Some(model) = runtime.find(provider, id) {
            writeln!(output, "{label}: {}/{}", model.provider, model.id).map_err(|e| JsString::from(e.to_string()))?;
        }
    }
    Ok(())
}
fn report_available(available: &[pi_ai::types::Model], output: &mut impl Write, colors: bool) -> Result<(), JsString> {
    let names: Vec<_> = available.iter().map(|m| format!("{}/{}", m.provider, m.id)).collect();
    writeln!(
        output,
        "Available models: {}",
        pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::node_fs::inspect_console_value_with_colors(
            &pi_js_compat::js_json::to_value(&names).map_err(|error| JsString::from(error.to_string()))?,
            colors,
        ))
    )
    .map_err(|e| JsString::from(e.to_string()))
}
#[tokio::main(flavor = "current_thread")]
pub async fn main() -> Result<(), error::ExampleError> {
    run(
        CreateAgentSessionOptions::default(),
        std::io::stdout(),
        pi_js_compat::node_tty::stdout_should_colorize(),
    )
    .await
    .map_err(error::ExampleError::new)
}
