//! Call and result renderers for the grep tool rows.

use super::*;

fn format_grep_call(args: &JsValue, theme: &Theme) -> Result<JsString, NativeNodeError> {
    let pattern = str_value(args.get("pattern"));
    let path = render_search_location(args.get("path"), theme)?;
    let glob = str_value(args.get("glob"));
    let limit = args.get("limit").and_then(Value::as_f64);
    let mut text = js_format!(
        "{} {}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("grep")),
        match pattern {
            None => invalid_arg_text(theme),
            Some(pattern) => theme.fg(ThemeColor::Accent, js_format!("/{}/", pattern)),
        },
        path
    );
    if let Some(glob) = glob.filter(|glob| !glob.is_empty()) {
        text.push_str(theme.fg(ThemeColor::ToolOutput, js_format!(" ({})", glob)));
    }
    if let Some(limit) = limit {
        text.push_str(theme.fg(
            ThemeColor::ToolOutput,
            format!(" limit {}", pi_js_compat::number::js_number_to_string(limit)),
        ));
    }
    Ok(text)
}

fn format_grep_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
) -> JsString {
    let mut text = render_listing_preview(result, theme, show_images, options.expanded, 15);
    let details = result.details.as_ref();
    let match_limit = details
        .and_then(|details| details.get("matchLimitReached"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .and_then(Value::as_f64);
    let truncation = details
        .and_then(|details| details.get("truncation"))
        .and_then(|value| pi_js_compat::js_json::from_value::<TruncationResult>(value).ok());
    let lines_truncated = details
        .and_then(|details| details.get("linesTruncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if match_limit.is_some() || truncation.as_ref().is_some_and(|value| value.truncated) || lines_truncated {
        let mut warnings = Vec::new();
        if let Some(match_limit) = match_limit {
            warnings.push(format!(
                "{} matches limit",
                pi_js_compat::number::js_number_to_string(match_limit)
            ));
        }
        if let Some(truncation) = truncation.filter(|value| value.truncated) {
            warnings.push(format!("{} limit", format_size(truncation.max_bytes)));
        }
        if lines_truncated {
            warnings.push("some lines truncated".to_owned());
        }
        text.push_str(js_format!(
            "\n{}",
            theme.fg(ThemeColor::Warning, format!("[Truncated: {}]", warnings.join(", ")))
        ));
    }
    text
}

/// `renderCall` for the grep tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    set_text_component(format_grep_call(args, theme).map_err(HandlerError::from)?, context)
}

/// `renderResult` for the grep tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let output = if context.is_error {
        format_grep_result(result, options, theme, context.show_images)
    } else {
        JsString::default()
    };
    set_text_component(output, context)
}
