//! Supervisor response tool ported from `supervisor/response-tool.ts`.

use std::sync::Arc;

use pi_agent_core::agent::AgentToolResult;
use pi_agent_core::harness::ToolExecutionMode;
use pi_ai::types::TextOrImageContent;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, object_entries_lossless};
use serde_json::{Value, json};

use crate::core::extensions::types::{HandlerError, ToolDefinition, ToolRenderContext, ToolRenderResultOptions};
use crate::modes::interactive::theme::{Theme, ThemeColor};

pub const SUPERVISOR_RESPONSE_TOOL_NAME: &str = "supervisor_response";

fn string_property(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

/// TypeBox schema for the response parameters.
pub fn supervisor_response_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": {
                "anyOf": [
                    {"type": "string", "const": "approve"},
                    {"type": "string", "const": "reject"},
                    {"type": "string", "const": "complete"},
                    {"type": "string", "const": "continue"},
                    {"type": "string", "const": "pause"},
                    {"type": "string", "const": "wait"},
                    {"type": "string", "const": "set"},
                    {"type": "string", "const": "advisory"},
                    {"type": "string", "const": "answer"},
                    {"type": "string", "const": "escalate"},
                    {"type": "string", "const": "error"}
                ]
            },
            "reason": string_property("Why this decision applies."),
            "instructions": string_property(
                "Generic active-goal reminder, or the smallest evidence-backed corrective action."
            ),
            "objective": string_property("Additive objective for goal set decisions."),
            "answer": string_property("Text answer for advisory decisions."),
            "answers": {
                "type": "object",
                "patternProperties": {
                    "^.*$": {
                        "type": "object",
                        "properties": {
                            "answer": string_property("The answer: an option label, comma-separated labels, or free text."),
                            "reason": string_property("Short reason naming the evidence for this answer.")
                        },
                        "required": ["answer", "reason"]
                    }
                },
                "description": "Question answers keyed by exact question text, for kind answer."
            }
        },
        "required": ["kind"]
    })
}

/// Text returned by the tool for one parameter object.
pub fn supervisor_response_text(params: &JsValue) -> JsString {
    let answer = params.get("answer").and_then(JsValue::as_string);
    let advisory = params
        .get("kind")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "advisory");
    if advisory && answer.is_some_and(|answer| !answer.trim().is_empty()) {
        return answer.cloned().unwrap_or_default();
    }
    "Supervisor response recorded.".into()
}

fn response_fields(params: &JsValue) -> Vec<JsString> {
    ["answer", "reason", "instructions", "objective"]
        .into_iter()
        .filter_map(|field| params.get(field).and_then(JsValue::as_string).map(JsString::trim))
        .filter(|value| !value.is_empty())
        .collect()
}

fn response_answers(params: &JsValue) -> Vec<JsString> {
    let Some(answers) = params.get("answers").and_then(JsValue::as_object) else {
        return Vec::new();
    };
    object_entries_lossless(answers)
        .into_iter()
        .filter_map(|(_, value)| value.get("answer").and_then(JsValue::as_string).cloned())
        .map(|answer| js_format!("→ {}", answer))
        .collect()
}

/// Formats the visible decision while keeping question text and evidence reasons in the transcript.
pub fn format_supervisor_response(params: &JsValue, theme: &Theme) -> JsString {
    let title = theme.fg(ThemeColor::ToolTitle, theme.bold(SUPERVISOR_RESPONSE_TOOL_NAME));
    let header = params
        .get("kind")
        .and_then(JsValue::as_string)
        .filter(|kind| !kind.is_empty())
        .map(|kind| js_format!("{} {}", title, theme.fg(ThemeColor::Accent, kind)))
        .unwrap_or(title);
    let answers = response_answers(params);
    let body = if answers.is_empty() {
        response_fields(params)
    } else {
        answers
    };
    JsString::join(
        std::iter::once(header).chain(body.into_iter().map(|line| theme.fg(ThemeColor::ToolOutput, line))),
        "\n",
    )
}

fn render_call(
    args: &JsValue,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<pi_tui::tui::ComponentRef, HandlerError> {
    Ok(crate::core::tools::render_text_component(
        context,
        format_supervisor_response(args, theme),
    ))
}

fn render_result(
    _result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    _theme: &Theme,
    _context: &ToolRenderContext,
) -> Result<pi_tui::tui::ComponentRef, HandlerError> {
    Ok(std::rc::Rc::new(std::cell::RefCell::new(pi_tui::Text::new(
        JsString::default(),
        0,
        0,
    ))))
}

/// `createSupervisorResponseTool`.
pub fn create_supervisor_response_tool() -> ToolDefinition {
    ToolDefinition {
        name: SUPERVISOR_RESPONSE_TOOL_NAME.to_owned(),
        label: "Supervisor response".into(),
        description: "Submit exactly one structured Supervisor decision and end the current request.".into(),
        prompt_snippet: Some("Submit the final structured Supervisor decision".into()),
        prompt_guidelines: Some(vec![
            "Call supervisor_response exactly once as the final action for every [Supervisor request] message; answer user chat messages in plain text instead.".into(),
            "Do not emit assistant text, JSON, markdown, or call end_turn before or after supervisor_response.".into(),
        ]),
        approval_required: None,
        approval_kind: None,
        parameters: supervisor_response_parameters(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: Some(ToolExecutionMode::Sequential),
        execute: Arc::new(|_tool_call_id, params, _signal, _on_update, _context| {
            Box::pin(async move {
                let text = supervisor_response_text(&params);
                Ok(AgentToolResult {
                    content: vec![TextOrImageContent::Text(pi_ai::types::TextContent::new(text))],
                    details: Some(params),
                    is_error: None,
                    terminate: Some(true),
                })
            })
        }),
        render_call: Some(Arc::new(render_call)),
        render_result: Some(Arc::new(render_result)),
    }
}
