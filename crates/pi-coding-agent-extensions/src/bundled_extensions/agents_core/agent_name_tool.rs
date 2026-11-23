//! `extensions/agents-core/src/agent-name-tool.ts`.

use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::extensions::types::{ExtensionApi, ExtensionContext, HandlerError, require_extension_context};
use crate::core::multi_agent_store::AgentTranscriptCommandResult;

use super::tool_results::tool_result;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameAgentParams {
    pub agent_id: JsString,
    pub display_name: JsString,
}

pub fn rename_agent_schema() -> Value {
    json!({
        "type": "object",
        "required": ["agentId", "displayName"],
        "additionalProperties": false,
        "properties": {
            "agentId": {"type": "string", "description": "ID of the existing sub-agent to rename."},
            "displayName": {"type": "string", "description": "New nonblank, single-line display name."}
        }
    })
}

pub fn rename_agent(ctx: &ExtensionContext, params: RenameAgentParams) -> Result<AgentToolResult, HandlerError> {
    if ctx.multi_agent_agent_id()?.is_some() || ctx.multi_agent_requires_agent_id()? {
        return Err(HandlerError::new("rename_agent is controlled by the main thread"));
    }
    let store = ctx
        .multi_agent_store()?
        .ok_or_else(|| HandlerError::new("rename_agent requires a multi-agent store"))?;
    let result = store
        .rename_agent(&params.agent_id, &params.display_name)
        .map_err(|error| HandlerError::new(error.message()))?;
    let agent = match result {
        AgentTranscriptCommandResult::Ok(agent) => *agent,
        AgentTranscriptCommandResult::NotFound { agent_id } => {
            return Err(HandlerError::new(js_format!("Agent not found: {}", agent_id)));
        }
    };
    let agent_id = agent.id.clone();
    let display_name = agent.display_name.clone();
    let display_name_json = pi_js_compat::js_json::stringify_lossless(&JsValue::String(display_name.clone()));
    let text = js_format!("Renamed {} to {}.", agent_id, display_name_json);
    let details = JsValue::object([
        ("agentId", JsValue::String(agent_id)),
        ("displayName", JsValue::String(display_name)),
    ]);
    Ok(tool_result(text, details))
}

pub fn register_rename_agent_tool(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_tool(super::registration::tool_definition(
        "rename_agent",
        "Rename Agent",
        "Rename an existing sub-agent's display name without changing its identity, lifecycle, or work.",
        None,
        rename_agent_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            Box::pin(async move {
                let ctx = require_extension_context(ctx)?;
                let params =
                    pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                rename_agent(&ctx, params)
            })
        }),
    ))
}
