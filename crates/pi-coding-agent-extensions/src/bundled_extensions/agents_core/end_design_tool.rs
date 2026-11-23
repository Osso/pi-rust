//! Child-only handoff from the design phase to the implementation profile.

use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_agent_core::harness::ThinkingLevel;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::extensions::types::{ExtensionContext, HandlerError, ToolDefinition, require_extension_context};
use crate::core::model_resolver::find_exact_model_reference_match;
use pi_ai::types::Model;

use super::tool_results::tool_result;

const HANDOFF_DESCRIPTION: &str =
    "The design to implement: decided rules, edge cases, design note path, and acceptance-test commit.";
const END_DESIGN_GUIDELINE: &str = "Decide the design and commit failing acceptance tests first, then call end_design with the handoff and implement it.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EndDesignParams {
    handoff: JsString,
}

pub fn create_end_design_tool_definition(implement_as: JsString) -> ToolDefinition {
    let description = js_format!(
        "End the design phase and continue implementing in this session on the \"{}\" profile's model. Call it once, after the design is decided and its acceptance tests are committed.",
        implement_as
    );
    ToolDefinition {
        name: "end_design".to_owned(),
        label: "End Design".into(),
        description,
        prompt_snippet: None,
        prompt_guidelines: Some(vec![END_DESIGN_GUIDELINE.into()]),
        approval_required: Some(false),
        approval_kind: None,
        parameters: end_design_schema(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: end_design_execute(implement_as),
        render_call: None,
        render_result: None,
    }
}

fn end_design_execute(implement_as: JsString) -> crate::core::extensions::types::ToolExecute {
    Arc::new(move |_tool_call_id, params, _signal, _on_update, context| {
        let implement_as = implement_as.clone();
        Box::pin(async move {
            let context = require_extension_context(context)?;
            let params: EndDesignParams =
                pi_js_compat::js_json::from_value(&params).map_err(|error| HandlerError::new(error.to_string()))?;
            end_design(&context, &implement_as, params).await
        })
    })
}

fn end_design_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "handoff": {
                "type": "string",
                "minLength": 1,
                "pattern": "\\S",
                "description": HANDOFF_DESCRIPTION,
            }
        },
        "required": ["handoff"],
        "additionalProperties": false,
    })
}

async fn end_design(
    context: &ExtensionContext,
    implement_as: &JsString,
    params: EndDesignParams,
) -> Result<AgentToolResult, HandlerError> {
    let profile = read_implementation_profile(context, implement_as)?;
    let model = resolve_implementation_model(context, implement_as, profile.as_ref())?;
    reject_current_implementation_model(context, &model)?;
    select_implementation_model(context, &model).await?;
    let effort = apply_implementation_effort(context, profile.as_ref())?;
    Ok(create_end_design_result(&model, &effort, &params.handoff))
}

fn read_implementation_profile(
    context: &ExtensionContext,
    implement_as: &JsString,
) -> Result<Option<JsValue>, HandlerError> {
    let Some(settings) = context.settings_manager()? else {
        return Ok(None);
    };
    let settings = settings
        .lock()
        .map_err(|_| HandlerError::new("Settings manager lock is poisoned"))?;
    Ok(settings.get_agent_profile(implement_as))
}

fn resolve_implementation_model(
    context: &ExtensionContext,
    implement_as: &JsString,
    profile: Option<&JsValue>,
) -> Result<Model, HandlerError> {
    let model_reference = profile
        .and_then(model_reference_from_profile)
        .ok_or_else(|| HandlerError::new(js_format!("Agent profile \"{}\" has no model", implement_as)))?;
    let registry = context.model_registry()?;
    find_exact_model_reference_match(&model_reference, &registry.get_all())
        .ok_or_else(|| HandlerError::new(js_format!("Model not found: {}", model_reference)))
}

fn model_reference_from_profile(profile: &JsValue) -> Option<JsString> {
    profile
        .get("model")
        .and_then(JsValue::as_string)
        .filter(|model| !model.is_empty())
        .cloned()
}

fn reject_current_implementation_model(context: &ExtensionContext, model: &Model) -> Result<(), HandlerError> {
    let already_current = context
        .model()?
        .is_some_and(|current| current.provider == model.provider && current.id == model.id);
    if already_current {
        return Err(HandlerError::new(js_format!(
            "Design already ended: this agent already runs {}/{}",
            model.provider,
            model.id
        )));
    }
    Ok(())
}

async fn select_implementation_model(context: &ExtensionContext, model: &Model) -> Result<(), HandlerError> {
    if context.set_model(model.clone()).await? {
        return Ok(());
    }
    Err(HandlerError::new(js_format!(
        "No API key for {}/{}",
        model.provider,
        model.id
    )))
}

fn apply_implementation_effort(
    context: &ExtensionContext,
    profile: Option<&JsValue>,
) -> Result<JsString, HandlerError> {
    let thinking_level = profile
        .and_then(|profile| profile.get("thinkingLevel"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value));
    if let Some(value) = thinking_level {
        let thinking_level: ThinkingLevel =
            pi_js_compat::js_json::from_value(value).map_err(|error| HandlerError::new(error.to_string()))?;
        context.set_thinking_level(thinking_level)?;
    }
    Ok(context.get_thinking_level()?.as_str().into())
}

fn create_end_design_result(model: &Model, effort: &JsString, handoff: &JsString) -> AgentToolResult {
    let text = js_format!(
        "Design ended. From your next request you run {}/{} at effort {}. Implement this handoff now:\n{}",
        model.provider,
        model.id,
        effort,
        handoff
    );
    let details = JsValue::object([
        ("provider", JsValue::String(model.provider.clone().into())),
        ("modelId", JsValue::String(model.id.clone().into())),
        ("thinkingLevel", JsValue::String(effort.clone())),
    ]);
    tool_result(text, details)
}
