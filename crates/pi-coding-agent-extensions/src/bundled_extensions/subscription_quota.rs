//! Bundled `subscription-quota` extension: how much of each Claude and Codex subscription is used.

use pi_agent_core::AgentToolResult;
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use serde_json::json as schema_json;

use super::hosted_request::until_aborted;
use crate::core::extensions::types::{
    ExtensionApi, ExtensionContext, HandlerError, ToolDefinition, require_extension_context,
};

/// Only the hub's host can read the quotas, so the session's pi server forwards the request.
async fn read_quotas(ctx: &ExtensionContext, params: JsValue) -> Result<JsString, HandlerError> {
    let daemon = ctx
        .hub_worker_rpc()?
        .ok_or_else(|| HandlerError::new("subscription_quota needs a session of a pi server"))?;
    let quotas = daemon.request("subscription_quota", params).await?;
    Ok(stringify_lossless(&quotas).into())
}

fn create_subscription_quota_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "subscription_quota".to_owned(),
        label: "Subscription Quota".into(),
        description: "Read the used quota of each Claude and Codex subscription login. five_hour is null when the provider has no such limit. resets_at is an ISO time for Claude and Unix seconds for Codex. A login that cannot be read has quota_error."
            .into(),
        prompt_snippet: Some("Read the used quota of the Claude and Codex subscriptions.".into()),
        prompt_guidelines: None,
        approval_required: Some(false),
        approval_kind: None,
        parameters: schema_json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "provider": {
                    "type": "string",
                    "enum": ["claude", "codex"],
                    "description": "Read only this provider. Omit it for both."
                }
            }
        }),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: std::sync::Arc::new(|_tool_call_id, params, signal, _on_update, ctx| {
            Box::pin(async move {
                let ctx = require_extension_context(ctx)?;
                let text = until_aborted("subscription_quota", signal, read_quotas(&ctx, params)).await?;
                Ok(AgentToolResult::text_without_details(text))
            })
        }),
        render_call: None,
        render_result: None,
    }
}

pub fn subscription_quota_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_tool(create_subscription_quota_tool_definition())
}
