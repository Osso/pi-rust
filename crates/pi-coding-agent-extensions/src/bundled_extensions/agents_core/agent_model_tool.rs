//! `extensions/agents-core/src/agent-model-tool.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_agent_core::harness::types::ThinkingLevel;
use pi_js_compat::string::js_trim;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::extensions::types::{
    ExtensionApi, ExtensionContext, HandlerError, ViewedSessionMutationTarget, require_extension_context,
};
use crate::core::multi_agent_store::{MultiAgentStore, format_inactive_agent_selection_message, is_active_lifecycle};

use super::runtime::MultiAgentRuntimeHandles;
use super::shared::{ChildAgentSession, ChildModelChange, ChildModelSelection};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAgentModelParams {
    pub agent_id: JsString,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub thinking_level: Option<ThinkingLevel>,
}

pub fn set_agent_model_schema() -> Value {
    json!({
        "type": "object", "required": ["agentId"], "additionalProperties": false,
        "properties": {
            "agentId": {"type": "string"},
            "provider": {"type": "string", "description": "Model provider, e.g. openai-codex. Requires modelId."},
            "modelId": {"type": "string", "description": "Model ID within the provider. Requires provider."},
            "thinkingLevel": {
                "anyOf": (["off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"].map(|level| json!({"type": "string", "const": level}))),
                "description": "Reasoning effort; clamped to what the model supports."
            }
        }
    })
}

/// A main session can change any agent of its tree; a foreman only its direct children.
fn require_own_child(store: &MultiAgentStore, ctx: &ExtensionContext, agent_id: &JsString) -> Result<(), HandlerError> {
    if !ctx.is_child_agent_runtime()? {
        return Ok(());
    }
    let caller_id = ctx.multi_agent_agent_id()?;
    let is_own_child = caller_id.is_some()
        && store
            .get_agent(agent_id)
            .is_some_and(|agent| agent.parent_id == caller_id);
    if is_own_child {
        return Ok(());
    }
    Err(HandlerError::new(js_format!(
        "Could not change the model of {}: not a direct child of this agent",
        agent_id
    )))
}

/// Resolve an explicit child ID, never the selected/viewed agent.
fn resolve_live_child_session(
    store: &MultiAgentStore,
    handles: &MultiAgentRuntimeHandles,
    agent_id: &JsString,
) -> Result<Arc<dyn ChildAgentSession>, HandlerError> {
    let agent = store
        .get_agent(agent_id)
        .ok_or_else(|| HandlerError::new(js_format!("Agent not found: {}", agent_id)))?;
    if agent.agent_type == "background" {
        return Err(HandlerError::new(js_format!(
            "Agent {} is detached and not a live child session",
            agent_id
        )));
    }
    if !is_active_lifecycle(agent.lifecycle) {
        return Err(HandlerError::new(format_inactive_agent_selection_message(&agent)));
    }
    handles
        .sessions
        .lock()
        .expect("sessions")
        .get(agent_id)
        .cloned()
        .ok_or_else(|| HandlerError::new(js_format!("Agent {} is not a live child session", agent_id)))
}

/// Apply the change to a child whose runtime is in this process.
async fn change_local_model(
    target: Arc<dyn ViewedSessionMutationTarget>,
    change: ChildModelChange,
) -> Result<ChildModelSelection, HandlerError> {
    if let Some((provider, model_id)) = &change.model {
        let model = target
            .model_registry()
            .find(provider, model_id)
            .ok_or_else(|| HandlerError::new(format!("Model not found: {provider}/{model_id}")))?;
        target
            .set_model_with_thinking_level(model, change.thinking_level)
            .await?;
    } else if let Some(level) = change.thinking_level {
        target.set_thinking_level(level)?;
    }
    Ok(ChildModelSelection {
        model: target
            .model()
            .map(|model| (model.provider.to_string(), model.id.to_string())),
        thinking_level: target.thinking_level(),
    })
}

async fn change_child_model(
    session: &dyn ChildAgentSession,
    agent_id: &JsString,
    change: ChildModelChange,
) -> Result<ChildModelSelection, HandlerError> {
    if let Some(target) = session.session_mutation_target() {
        return change_local_model(target, change).await;
    }
    let remote = session
        .change_model(change)
        .ok_or_else(|| HandlerError::new(js_format!("Agent {} does not support live session mutation", agent_id)))?;
    remote.await.map_err(HandlerError::new)
}

fn read_requested_model(params: &SetAgentModelParams) -> Result<Option<(&str, &str)>, HandlerError> {
    let provider = params.provider.as_deref().map(js_trim).unwrap_or_default();
    let model_id = params.model_id.as_deref().map(js_trim).unwrap_or_default();
    if provider.is_empty() && model_id.is_empty() {
        return Ok(None);
    }
    if provider.is_empty() || model_id.is_empty() {
        return Err(HandlerError::new(
            "set_agent_model requires both provider and modelId to change the model",
        ));
    }
    Ok(Some((provider, model_id)))
}

pub async fn set_agent_model(
    store: &MultiAgentStore,
    handles: &MultiAgentRuntimeHandles,
    params: SetAgentModelParams,
) -> Result<AgentToolResult, HandlerError> {
    let requested = read_requested_model(&params)?;
    if requested.is_none() && params.thinking_level.is_none() {
        return Err(HandlerError::new(
            "set_agent_model requires provider and modelId, thinkingLevel, or both",
        ));
    }
    let session = resolve_live_child_session(store, handles, &params.agent_id)?;
    let change = ChildModelChange {
        model: requested.map(|(provider, model_id)| (provider.to_owned(), model_id.to_owned())),
        thinking_level: params.thinking_level,
    };
    let selection = change_child_model(session.as_ref(), &params.agent_id, change).await?;
    let name = store.get_agent(&params.agent_id).map_or_else(
        || pi_js_compat::js_json::JsString::from(&params.agent_id),
        |agent| agent.display_name,
    );
    let description = selection.model.as_ref().map_or_else(
        || "no model".to_owned(),
        |(provider, model_id)| format!("{provider}/{model_id}"),
    );
    let level = selection.thinking_level;
    let details = model_selection_details(&params.agent_id, selection);
    Ok(super::tool_results::tool_result(
        name + js_format!(
            " ({}) now uses {}, effort {}; applies from its next model request.",
            params.agent_id,
            description,
            level.as_str()
        ),
        details,
    ))
}

fn model_selection_details(agent_id: &JsString, selection: ChildModelSelection) -> serde_json::Value {
    let mut details = json!({"agentId": agent_id});
    if let Some((provider, model_id)) = selection.model {
        details["provider"] = json!(provider);
        details["modelId"] = json!(model_id);
    }
    details["thinkingLevel"] = json!(selection.thinking_level);
    details
}

pub fn register_set_agent_model_tool(
    pi: &ExtensionApi,
    store: Arc<MultiAgentStore>,
    handles: MultiAgentRuntimeHandles,
) -> Result<(), HandlerError> {
    pi.register_tool(super::registration::tool_definition(
        "set_agent_model",
        "Set Agent Model",
        "Change a running child agent's model and/or reasoning effort by agent ID. The current model request is not interrupted; the change applies from the child's next model request.",
        Some(vec!["Use set_agent_model only when the user asks to change a running sub-agent's model or effort.".into()]),
        set_agent_model_schema(),
        Arc::new(move |_tool_call_id, params, _signal, _on_update, ctx| {
            let store = Arc::clone(&store);
            let handles = handles.clone();
            Box::pin(async move {
                let ctx = require_extension_context(ctx)?;
                let params: SetAgentModelParams = pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
                require_own_child(&store, &ctx, &params.agent_id)?;
                set_agent_model(&store, &handles, params).await
            })
        }),
    ))
}
