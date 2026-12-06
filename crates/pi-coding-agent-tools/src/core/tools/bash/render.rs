//! Interactive call and result rendering for the bash tool.

use super::*;

fn format_bash_call(args: &JsValue) -> JsString {
    let theme = current_theme();
    let timeout = args.get("timeout").and_then(Value::as_f64);
    let suffix = match timeout {
        Some(timeout) if timeout != 0.0 && !timeout.is_nan() => theme.fg(
            ThemeColor::Muted,
            format!(" (timeout {}s)", js_number_to_string(timeout)),
        ),
        _ => JsString::default(),
    };
    let command = match str_value(args.get("command")) {
        None => invalid_arg_text(&theme),
        Some(command) if command.is_empty() => theme.fg(ThemeColor::ToolOutput, "..."),
        Some(command) => command,
    };
    js_format!(
        "{}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(js_format!("$ {}", command))),
        suffix
    )
}

pub fn render_call(args: &JsValue, _theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    if context.execution_started {
        context.state.update(|state| {
            if let Value::Object(state) = state
                && !state.contains_key("startedAt")
            {
                state.insert("startedAt".into(), json!(now_millis()));
            }
        });
    }
    super::super::render_utils::set_text_component(format_bash_call(args), context)
}

const BASH_PREVIEW_LINES: usize = 5;

struct BashPreviewComponent {
    styled_output: JsString,
    theme: Theme,
}
impl Component for BashPreviewComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let preview = truncate_to_visual_lines(&self.styled_output, BASH_PREVIEW_LINES, width, 0);
        let mut lines = vec![JsString::default()];
        if preview.skipped_count > 0 {
            let hint = js_format!(
                "{} {}{}",
                self.theme.fg(
                    ThemeColor::Muted,
                    format!("... ({} earlier lines,", preview.skipped_count)
                ),
                key_hint("app.tools.expand", "to expand"),
                self.theme.fg(ThemeColor::Muted, ")")
            );
            lines.push(truncate_to_width_with(&hint, width, "...", false));
        }
        lines.extend(preview.visual_lines);
        lines
    }
    fn wants_input(&self) -> bool {
        false
    }
}

fn truncation_details(result: &AgentToolResult) -> Option<TruncationResult> {
    result
        .details
        .as_ref()?
        .get("truncation")
        .and_then(|value| pi_js_compat::js_json::from_value(value).ok())
}
fn full_output_path(result: &AgentToolResult) -> Option<JsString> {
    result
        .details
        .as_ref()?
        .get("fullOutputPath")?
        .as_string()
        .filter(|path| !path.is_empty())
        .cloned()
}
fn strip_truncation_footer(
    output: JsString,
    truncation: Option<&TruncationResult>,
    path: Option<&JsString>,
) -> JsString {
    let Some(path) = path else {
        return output;
    };
    if !truncation.is_some_and(|truncation| truncation.truncated) || !output.ends_with(']') {
        return output;
    }
    let marker = JsString::from("\n\n[");
    let Some(start) = output
        .units()
        .windows(marker.len())
        .rposition(|units| units == marker.units())
    else {
        return output;
    };
    if output.find_from(path, start).is_none() {
        return output;
    }
    output.slice(0, start).trim_end()
}
fn format_truncation_warnings(truncation: Option<&TruncationResult>, path: Option<&JsString>) -> Option<JsString> {
    if !truncation.is_some_and(|truncation| truncation.truncated) && path.is_none() {
        return None;
    }
    let mut warnings = Vec::new();
    if let Some(path) = path {
        warnings.push(js_format!("Full output: {}", path));
    }
    if let Some(truncation) = truncation.filter(|truncation| truncation.truncated) {
        warnings.push(if truncation.truncated_by == Some(TruncatedBy::Lines) {
            format!(
                "Truncated: showing {} of {} lines",
                truncation.output_lines, truncation.total_lines
            )
            .into()
        } else {
            format!(
                "Truncated: {} lines shown ({} limit)",
                truncation.output_lines,
                format_size(truncation.max_bytes)
            )
            .into()
        });
    }
    Some(JsString::join(warnings, ". "))
}
fn append_bash_output(component: &mut Container, output: &JsString, options: &ToolRenderResultOptions, theme: &Theme) {
    if output.is_empty() {
        return;
    }
    let newline = u16::from(b'\n');
    let mut styled_units = Vec::with_capacity(output.len());
    for (index, line) in output.units().split(|&unit| unit == newline).enumerate() {
        if options.expanded || index > 0 {
            styled_units.push(newline);
        }
        theme.append_fg_units(&mut styled_units, ThemeColor::ToolOutput, line);
    }
    let styled = JsString::from_utf16(styled_units);
    let body: ComponentRef = if options.expanded {
        Rc::new(RefCell::new(Text::new(styled, 0, 0)))
    } else {
        Rc::new(RefCell::new(BashPreviewComponent {
            styled_output: styled,
            theme: theme.clone(),
        }))
    };
    component.add_child(body);
}
fn update_bash_render_timer(options: &ToolRenderResultOptions, context: &ToolRenderContext) {
    if options.is_partial && context.state.get().get("startedAt").is_some() {
        context
            .state
            .start_interval(Duration::from_secs(1), context.invalidate.clone());
    }
    if !options.is_partial || context.is_error {
        context.state.stop_interval();
    }
}
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    update_bash_render_timer(options, context);
    let component = context
        .last_component
        .clone()
        .unwrap_or_else(|| Rc::new(RefCell::new(Container::new())));
    {
        let mut borrowed = component.borrow_mut();
        let container = borrowed
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<Container>())
            .ok_or_else(|| {
                HandlerError::from(pi_js_compat::node_error::NativeNodeError::from_constructor(
                    pi_js_compat::node_error::NativeErrorClass::TypeError,
                    "component.clear is not a function",
                ))
            })?;
        container.clear();
        rebuild_bash_result(container, result, options, theme, context);
    }
    Ok(component)
}

fn rebuild_bash_result(
    component: &mut Container,
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) {
    let truncation = truncation_details(result);
    let path = full_output_path(result);
    let output = get_text_output(Some(result), context.show_images).trim();
    let output = if options.is_partial {
        output
    } else {
        strip_truncation_footer(output, truncation.as_ref(), path.as_ref())
    };
    append_bash_output(component, &output, options, theme);
    if let Some(warnings) = format_truncation_warnings(truncation.as_ref(), path.as_ref()) {
        component.add_child(Rc::new(RefCell::new(Text::new(
            js_format!("\n{}", theme.fg(ThemeColor::Warning, js_format!("[{}]", warnings))),
            0,
            0,
        ))));
    }
}
