//! Differential coverage for the extension runner and registry.
//!
//! The oracle loads equivalent scripted TypeScript extensions through the real
//! `discoverAndLoadExtensions`/`ExtensionRunner`; the Rust side registers the
//! same handlers through the Rust extension API.

use crate::shared_extensions as support;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use std::sync::{Arc, Mutex};

use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::types::{Model, TextContent, TextOrImageContent};
use pi_coding_agent::core::event_bus::EventBus;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::model_registry::ProviderConfigInput;
use pi_coding_agent::core::session_manager::{SessionEntry, lock_session_manager};
use serde_json::{Map, Value, json};

macro_rules! h {
    ($ty:ty, [$($cap:ident),+], |$event:ident, $ctx:ident| $body:expr) => {{
        $(let $cap = std::sync::Arc::clone(&$cap);)+
        move |$event: $ty, $ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            $(let $cap = std::sync::Arc::clone(&$cap);)+
            Box::pin(async move { $body })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<_>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    }};
    ($ty:ty, |$event:ident, $ctx:ident| $body:expr) => {
        move |$event: $ty, $ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            Box::pin(async move { $body })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<_>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    };
}

fn path_in(temp_dir: &str, name: &str) -> String {
    format!("{temp_dir}/extensions/bundle/{name}")
}

fn error_log(runner: &ExtensionRunner) -> Arc<Mutex<Vec<Value>>> {
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    runner.on_error(Arc::new(move |error| {
        sink.lock().unwrap().push(serde_json::to_value(error).unwrap());
    }));
    errors
}

fn errors_value(errors: &Arc<Mutex<Vec<Value>>>) -> Value {
    Value::Array(errors.lock().unwrap().clone())
}

fn provider_config() -> ProviderConfigInput {
    let model: pi_ai::types::Model = serde_json::from_value(json!({
        "id": "instant-model",
        "name": "Instant Model",
        "api": "openai-completions",
        "provider": "placeholder",
        "baseUrl": "https://provider.test/v1",
        "reasoning": false,
        "input": ["text"],
        "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 1.25},
        "contextWindow": 128000,
        "maxTokens": 4096,
    }))
    .unwrap();
    ProviderConfigInput {
        base_url: Some(JsString::from("https://provider.test/v1")),
        api_key: Some(JsString::from("provider-test-key")),
        api: Some("openai-completions".to_owned()),
        models: Some(vec![model.into()]),
        ..Default::default()
    }
}

fn test_model(id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "api": "openai-completions",
        "provider": "placeholder",
        "baseUrl": "https://example.test/v1",
        "reasoning": false,
        "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 10000,
        "maxTokens": 1000,
    }))
    .unwrap()
}

// ===== Behavioral runner cases =====

use pi_coding_agent::core::extensions::loader::{command_handler, shortcut_handler};

fn tool_definition(name: &str, description: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        label: name.into(),
        description: description.into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_id, _params, _signal, _on_update, _ctx| {
            Box::pin(async {
                Ok(pi_agent_core::AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        render_call: None,
        render_result: None,
    }
}

const STALE_CONTEXT_MESSAGE: &str = "This extension ctx is stale after session replacement or reload. Do not use a captured pi or command ctx after ctx.newSession(), ctx.fork(), ctx.switchSession(), or ctx.reload(). For newSession, fork, and switchSession, move post-replacement work into withSession and use the ctx passed to withSession. For reload, do not use the old ctx after await ctx.reload().";

// ===== Discovery cases =====

use std::fs;
use std::path::{Path, PathBuf};

fn discovery_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pi-ext-discovery-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn factory() -> ExtensionFactory {
    Arc::new(|_api| Box::pin(async { Ok(()) }))
}

// ============================================================================
// wrapToolDefinition (tool-definition-wrapper.ts)
// ============================================================================

fn text_definition(
    execute: pi_coding_agent::core::extensions::ToolExecute,
) -> pi_coding_agent::core::extensions::ToolDefinition {
    pi_coding_agent::core::extensions::ToolDefinition {
        name: "wrapped".to_owned(),
        label: "Wrapped".into(),
        description: "Wrapped tool".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute,
        render_call: None,
        render_result: None,
    }
}

fn wrapped_text_result(text: String) -> pi_agent_core::agent::AgentToolResult {
    pi_agent_core::agent::AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: None,
        is_error: None,
        terminate: None,
    }
}

fn register_factory_side_effects(api: &ExtensionApi, listener_calls: Arc<Mutex<Vec<String>>>) {
    api.register_flag("factory-flag", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))
        .expect("register flag");
    api.register_provider("factory-provider", provider_config())
        .expect("register provider");
    api.events
        .on(
            &JsString::from("factory-channel"),
            Arc::new(move |_| {
                listener_calls.lock().unwrap().push("factory".to_owned());
                Ok(())
            }),
        )
        .expect("register event listener");
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;

#[path = "extensions/part_1.rs"]
mod part_1;

#[path = "extensions/part_2.rs"]
mod part_2;

#[path = "extensions/part_3.rs"]
mod part_3;
