//! Call and result rendering for the current and parent session history tools.

use super::*;

pub(super) fn format_call(args: &JsValue, theme: &Theme, tool_name: &str) -> JsString {
    let query = match args.get("query") {
        None | Some(Value::Null) => Value::String(String::new().into()),
        Some(query) => query.clone(),
    };
    let query = pi_js_compat::js_json::stringify_lossless(&query);
    js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(tool_name)),
        theme.fg(ThemeColor::Accent, &query)
    )
}

/// `renderCall` for the search_current_session_history tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> ComponentRef {
    super::super::render_text_component(context, format_call(args, theme, NAME))
}

pub(super) fn render_parent_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> ComponentRef {
    super::super::render_text_component(context, format_call(args, theme, PARENT_NAME))
}

/// `renderResult` for the search_current_session_history tool.
pub fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> ComponentRef {
    super::super::render_text_component(context, super::super::render_tool_output(result, theme))
}
