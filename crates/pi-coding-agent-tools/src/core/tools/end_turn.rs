//! `end_turn` tool (`core/tools/end-turn.ts`).

use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::OnceLock;

use crate::core::extensions::types::ContextTool;
use pi_agent_core::{
    AgentMessage, AgentToolExecutionContext, AgentToolResult, AgentToolUpdateCallback, ToolError, ToolExecutionMode,
};
use pi_ai::request::BoxFuture;
use pi_ai::types::{AssistantContent, ToolResultContent};
use pi_js_compat::abort::AbortSignal;
use serde::Deserialize;
use serde_json::{Value, json};

use super::result::terminating_text_result;
use crate::core::end_turn_public_text::{
    find_messages_after_latest_user_prompt, has_ordinary_text, has_public_assistant_text, reply_is_only_narration,
};
use crate::core::extensions::types::ExtensionContext;

pub const NAME: &str = "end_turn";
pub const LABEL: &str = "end_turn";
pub const DESCRIPTION: &str =
    "End the current model turn. Provide a concise reason explaining why the turn is finished.";
pub const PROMPT_SNIPPET: &str = "End the current model turn with a required reason";
pub const MISSING_VISIBLE_REPLY_ERROR: &str = "Cannot end the main turn without a visible reply to the latest user prompt. Private thinking is never shown; write the reply as assistant text, then call end_turn again.";
pub const NARRATED_REPLY_ERROR: &str = "Cannot end the main turn: your last reply arrived only as a summary in a thinking block, so the user does not get its full text. Write the complete reply as assistant text in a message without any tool call. That message ends the turn; do not call end_turn again.";
pub const PROMPT_GUIDELINES: [&str; 4] = [
    "Keep working until the user's request is fully handled. end_turn stops all work until the next message, so call it only when the request is done, you need a user decision, or a real blocker remains. A status update, one finished step, or a step left to the user that your own tools can do is not a reason to call it.",
    "In a main session, a message without a tool call also ends the turn. Write the final reply that way, without end_turn; while work remains, put any progress note in the same message as the next tool call.",
    "Call end_turn alone after checking other tool results; a sub-agent can put it after contact_parent or send_agent_message in the same response. Provide one concise, non-empty reason.",
    "Private thinking is never shown to the user; put any reply to the user in assistant text.",
];

#[derive(Debug, Deserialize)]
struct EndTurnParams {
    reason: JsString,
}

/// `createEndTurnToolDefinition()`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum EndTurnScope {
    #[default]
    Main,
    Child,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct EndTurnTool {
    scope: EndTurnScope,
}

impl EndTurnTool {
    pub fn new() -> Self {
        Self::with_scope(EndTurnScope::Main)
    }

    pub const fn with_scope(scope: EndTurnScope) -> Self {
        Self { scope }
    }
}

pub fn parameters() -> &'static Value {
    static PARAMETERS: OnceLock<Value> = OnceLock::new();
    PARAMETERS.get_or_init(|| {
        json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "Required non-empty reason for ending the current turn."
                }
            },
            "required": ["reason"]
        })
    })
}

impl ContextTool<Option<ExtensionContext>> for EndTurnTool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        DESCRIPTION.into()
    }

    fn parameters(&self) -> &Value {
        parameters()
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        LABEL.into()
    }

    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        Some(ToolExecutionMode::Sequential)
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<AbortSignal>,
        _on_update: Option<AgentToolUpdateCallback>,
        context: Option<ExtensionContext>,
        _execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let scope = self.scope;
        Box::pin(async move {
            let params: EndTurnParams =
                pi_js_compat::js_json::from_value(&params).map_err(|error| ToolError::new(error.to_string()))?;
            if params.reason.trim().is_empty() {
                return Err(ToolError::new("end_turn reason must be a non-empty string"));
            }
            if scope == EndTurnScope::Main
                && let Some(context) = context
            {
                let branch = context.session_manager()?.get_branch(None);
                if let Some(messages) = find_messages_after_latest_user_prompt(&branch) {
                    check_reply_reached_user(&messages)?;
                }
            }
            Ok(terminating_text_result(
                pi_js_compat::js_format!("Turn ended: {}", params.reason),
                pi_js_compat::js_json!({ "reason": params.reason }),
            ))
        })
    }
}

fn check_reply_reached_user(messages: &[AgentMessage]) -> Result<(), ToolError> {
    if !has_public_assistant_text(messages) {
        return Err(ToolError::new(MISSING_VISIBLE_REPLY_ERROR));
    }
    if reply_is_only_narration(messages) {
        return Err(ToolError::new(NARRATED_REPLY_ERROR));
    }
    Ok(())
}

/// Whether the last message is a text reply without a tool call.
pub fn is_plain_reply(messages: &[AgentMessage]) -> bool {
    messages
        .last()
        .is_some_and(|reply| has_ordinary_text(reply) && !has_tool_call(reply))
}

/// Whether the last message is the text reply that `NARRATED_REPLY_ERROR` asked for.
pub fn completes_narrated_reply(messages: &[AgentMessage]) -> bool {
    let [.., AgentMessage::ToolResult(refusal), _] = messages else {
        return false;
    };
    let refused_narration = refusal.tool_name == NAME
        && refusal.is_error
        && matches!(refusal.content.as_slice(), [ToolResultContent::Text(text)] if text.text == NARRATED_REPLY_ERROR);
    refused_narration && is_plain_reply(messages)
}

fn has_tool_call(message: &AgentMessage) -> bool {
    message.as_assistant().is_some_and(|assistant| {
        assistant
            .content
            .iter()
            .any(|content| matches!(content, AssistantContent::ToolCall(_)))
    })
}

/// `createEndTurnToolDefinition()`.
pub fn create_end_turn_tool_definition() -> crate::core::extensions::types::ToolDefinition {
    create_end_turn_tool_definition_for_scope(EndTurnScope::Main)
}

pub fn create_end_turn_tool_definition_for_scope(
    scope: EndTurnScope,
) -> crate::core::extensions::types::ToolDefinition {
    let mut definition =
        crate::core::extensions::wrapper::context_tool_definition(&std::sync::Arc::new(EndTurnTool::with_scope(scope)));
    definition.prompt_snippet = Some(PROMPT_SNIPPET.into());
    definition.prompt_guidelines = Some(PROMPT_GUIDELINES.iter().map(|line| (*line).into()).collect());
    // Ending the turn has no side effects; a deny-all policy must still let the turn finish.
    definition.approval_required = Some(false);
    definition
}
