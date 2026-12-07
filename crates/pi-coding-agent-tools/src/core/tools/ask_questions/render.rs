//! Call and result rendering for the ask_questions tool.

use super::*;

fn call_text(args: &JsValue, details: &Value, theme: &Theme) -> JsString {
    let questions = args["questions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let label = if questions.len() == 1 {
        JsString::from("1 question")
    } else {
        js_format!("{} questions", questions.len())
    };
    let mut lines = vec![js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("ask_questions")),
        theme.fg(ThemeColor::Accent, &label)
    )];
    for question in questions {
        let question = question["question"].as_string().cloned().unwrap_or_default();
        let mut line = js_format!("  {}", theme.fg(ThemeColor::ToolOutput, &question));
        if !details.is_null() {
            let suffix = if details["queued"].as_bool() == Some(true) {
                theme.fg(ThemeColor::Warning, "→ (queued)")
            } else if let Some(answer) = details["answers"]
                .as_object()
                .and_then(|answers| answers.get(&question))
                .and_then(Value::as_string)
            {
                let answer = if answer.is_empty() {
                    JsString::from("(no selection)")
                } else {
                    answer.clone()
                };
                theme.fg(ThemeColor::Accent, &js_format!("→ {}", answer))
            } else {
                theme.fg(ThemeColor::Warning, "→ (cancelled)")
            };
            line.push_str(js_format!(" {}", suffix));
        }
        lines.push(line);
    }
    JsString::join(&lines, "\n")
}
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    super::super::render_utils::set_text_component(call_text(args, &context.state.get()["details"], theme), context)
}
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    context
        .state
        .update(|state| state["details"] = result.details.clone().unwrap_or(Value::Null));
    if let Some(component) = &context.call_component {
        let mut component = component.borrow_mut();
        let text = component
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<pi_tui::Text>())
            .ok_or_else(|| {
                HandlerError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
                    pi_js_compat::node_error::NativeErrorClass::TypeError,
                    "state.callText?.setText is not a function",
                ))
            })?;
        text.set_text(call_text(&context.args, &context.state.get()["details"], theme));
    }
    if let Some(component) = &context.last_component {
        return Ok(component.clone());
    }
    super::super::render_utils::set_text_component(JsString::default(), context)
}
