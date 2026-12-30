//! Programmatic calls to active tools (`session.callActiveTool`) through the normal approval and hook path.

use super::*;
use crate::core::remote_host::remote_host_target;

impl AgentSession {
    pub async fn call_active_tool(
        &self,
        tool_name: &str,
        params: JsValue,
        signal: Option<AbortSignal>,
        active_tool_call_id: Option<String>,
    ) -> Result<pi_agent_core::agent::types::AgentToolResult, crate::core::extensions::types::HandlerError> {
        let tool =
            self.resolve_active_tool_for_programmatic_call(tool_name, &params, active_tool_call_id.as_deref())?;
        let tool_call_id = active_tool_call_id.unwrap_or_else(|| format!("pyrun:{tool_name}:{}", now_millis()));
        let before_context = self.prepare_active_tool_call(tool_name, &tool_call_id, params, tool.as_ref())?;
        self.execute_active_tool_call(tool, tool_call_id, signal, before_context)
            .await
    }

    fn resolve_active_tool_for_programmatic_call(
        &self,
        tool_name: &str,
        params: &JsValue,
        active_tool_call_id: Option<&str>,
    ) -> Result<Arc<dyn pi_agent_core::agent::types::AgentTool>, crate::core::extensions::types::HandlerError> {
        if self.inner.no_supervisor
            && crate::core::tool_capabilities::STANDALONE_DISABLED_TOOL_NAMES.contains(&tool_name)
        {
            return Err(crate::core::extensions::types::HandlerError::new(js_format!(
                "Tool {} is unavailable in standalone worker mode",
                tool_name
            )));
        }
        if !self.get_active_tool_names().iter().any(|name| name == tool_name) {
            return Err(crate::core::extensions::types::HandlerError::new(format!(
                "Tool is not active: {tool_name}"
            )));
        }
        let is_rpc = active_tool_call_id.is_some_and(|id| id.starts_with(RPC_TOOL_CALL_ID_PREFIX));
        // An evaluation on another host is a separate Python process, not a recursion.
        let runs_elsewhere = || matches!(remote_host_target(params.get("host"), tool_name), Ok(Some(_)));
        if tool_name == "pyrun_eval" && !is_rpc && !runs_elsewhere() {
            return Err(crate::core::extensions::types::HandlerError::new(
                "pyrun_eval cannot call itself through pi.tools.call",
            ));
        }
        lock(&self.inner.tool_registry).get(tool_name).cloned().ok_or_else(|| {
            crate::core::extensions::types::HandlerError::new(format!("Tool is not registered: {tool_name}"))
        })
    }

    fn prepare_active_tool_call(
        &self,
        tool_name: &str,
        tool_call_id: &str,
        params: JsValue,
        tool: &dyn pi_agent_core::agent::types::AgentTool,
    ) -> Result<BeforeToolCallContext, crate::core::extensions::types::HandlerError> {
        let tool_call = create_synthetic_tool_call(tool_name, tool_call_id, params, tool)?;
        let tool_spec = pi_ai::types::Tool::new(tool_name, tool.description(), tool.parameters().clone());
        let validated = pi_ai::utils::validation::validate_tool_arguments(&tool_spec, &tool_call)
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        let assistant_message = synthetic_tool_call_assistant_message(&self.model(), &tool_call);
        // Only approval reads these messages. Keep the last user request as it was before the gates run.
        let request = self
            .agent()
            .find_last_message_with_identity(|message| message.as_user().is_some());
        let context = pi_agent_core::agent::types::AgentContext {
            system_prompt: self.system_prompt(),
            messages: request.into_iter().map(|(message, _)| message).collect(),
            tools: Some(self.inner.agent.tools()),
        };
        Ok(BeforeToolCallContext {
            restored: false,
            assistant_message,
            tool_call,
            args: Arc::new(Mutex::new(validated)),
            context,
        })
    }

    async fn execute_active_tool_call(
        &self,
        tool: Arc<dyn pi_agent_core::agent::types::AgentTool>,
        tool_call_id: String,
        signal: Option<AbortSignal>,
        before_context: BeforeToolCallContext,
    ) -> Result<pi_agent_core::agent::types::AgentToolResult, crate::core::extensions::types::HandlerError> {
        let before = self
            .before_tool_call(before_context.clone())
            .await
            .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message()))?;
        if before.as_ref().and_then(|result| result.block) == Some(true) {
            let reason = before
                .and_then(|result| result.reason)
                .unwrap_or_else(|| "Tool execution was blocked".to_owned().into());
            return Ok(create_tool_call_error_result(reason));
        }
        // A tool_call handler can abort the turn; do not run its nested tool call.
        if signal.as_ref().is_some_and(pi_js_compat::abort::AbortSignal::aborted) {
            return Ok(create_tool_call_error_result("Operation aborted"));
        }
        let args = before_context.args_snapshot();
        let result = match prepare_tool_execution(tool.as_ref(), &tool_call_id, signal.clone()).await {
            Ok(execution) => tool
                .execute(
                    tool_call_id,
                    args.clone(),
                    signal,
                    Arc::new(|_| Ok(())),
                    Some(execution),
                )
                .await
                .unwrap_or_else(|error| create_tool_call_error_result(error.message)),
            Err(error) => create_tool_call_error_result(error.message),
        };
        Ok(self.apply_after_tool_call_result(before_context, args, result).await)
    }

    async fn apply_after_tool_call_result(
        &self,
        before_context: BeforeToolCallContext,
        args: JsValue,
        mut result: pi_agent_core::agent::types::AgentToolResult,
    ) -> pi_agent_core::agent::types::AgentToolResult {
        let after_result = self
            .after_tool_call(pi_agent_core::agent::types::AfterToolCallContext {
                assistant_message: before_context.assistant_message,
                tool_call: before_context.tool_call,
                args,
                is_error: result.is_error.unwrap_or(false),
                result: result.clone(),
                context: before_context.context,
            })
            .await;
        if let Some(after_result) = after_result {
            if let Some(content) = after_result.content {
                result.content = content;
            }
            if let Some(details) = after_result.details {
                result.details = Some(details);
            }
            if let Some(is_error) = after_result.is_error {
                result.is_error = Some(is_error);
            }
            if let Some(terminate) = after_result.terminate {
                result.terminate = Some(terminate);
            }
        }
        result
    }
}

/// The execution identity the agent loop gives a model tool call: its start time and the agent ID
/// the tool prepares. With it a host= Pyrun call on a tool worker can move to a background job.
async fn prepare_tool_execution(
    tool: &dyn pi_agent_core::agent::types::AgentTool,
    tool_call_id: &str,
    signal: Option<AbortSignal>,
) -> Result<pi_agent_core::harness::types::AgentToolExecutionContext, pi_agent_core::agent::types::ToolError> {
    let agent_id = match tool.prepare_execution() {
        Some(prepare) => prepare(tool_call_id.to_owned(), signal)
            .await?
            .map(|execution| execution.agent_id),
        None => None,
    };
    Ok(pi_agent_core::harness::types::AgentToolExecutionContext {
        started_at: pi_js_compat::date::js_now_millis(),
        agent_id,
    })
}

fn create_synthetic_tool_call(
    tool_name: &str,
    tool_call_id: &str,
    params: JsValue,
    tool: &dyn pi_agent_core::agent::types::AgentTool,
) -> Result<AgentToolCall, crate::core::extensions::types::HandlerError> {
    let mut tool_call = AgentToolCall {
        r#type: pi_ai::types::ToolCallTag::Tag,
        id: tool_call_id.to_owned(),
        name: tool_name.to_owned(),
        arguments: synthetic_tool_call_arguments(tool_name, params)?,
        index: None,
        partial_json: None,
        partial_args: None,
        stream_index: None,
        execution: None,
        thought_signature: None,
        arguments_error: None,
        namespace: None,
    };
    let prepared_arguments = tool
        .prepare_arguments(JsValue::Object(tool_call.arguments.clone()))
        .map_err(|error| crate::core::extensions::types::HandlerError::new(error.message))?;
    tool_call.arguments = synthetic_tool_call_arguments(tool_name, prepared_arguments)?;
    Ok(tool_call)
}

fn synthetic_tool_call_arguments(
    tool_name: &str,
    params: JsValue,
) -> Result<JsObject, crate::core::extensions::types::HandlerError> {
    params.as_object().cloned().ok_or_else(|| {
        crate::core::extensions::types::HandlerError::new(format!(
            "Tool \"{tool_name}\" arguments must be an object, got: {}",
            pi_js_compat::js_json::stringify_lossless(&params)
        ))
    })
}

fn create_tool_call_error_result(message: impl Into<JsString>) -> pi_agent_core::agent::types::AgentToolResult {
    let mut result = pi_agent_core::agent::types::AgentToolResult::text(message);
    result.details = None;
    result.is_error = Some(true);
    result
}

fn synthetic_tool_call_assistant_message(model: &Model, tool_call: &AgentToolCall) -> AssistantMessage {
    let mut message = AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 0.0);
    message.content = vec![AssistantContent::ToolCall(tool_call.clone())];
    message.stop_reason = StopReason::ToolUse;
    message.timestamp = pi_js_compat::date::js_now_millis();
    message
}
