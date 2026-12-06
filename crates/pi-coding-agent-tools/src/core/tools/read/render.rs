//! Interactive call and result rendering for the read tool.

use super::*;

fn format_read_line_range(args: &JsValue, theme: &Theme) -> JsString {
    let range = super::super::render_utils::format_read_line_range(args.get("offset"), args.get("limit"));
    if range.is_empty() {
        return range;
    }
    theme.fg(ThemeColor::Warning, range)
}

fn format_read_call(args: &JsValue, theme: &Theme, cwd: &JsString) -> Result<JsString, PathError> {
    let path_display = render_tool_path(render_args_path(args).as_ref(), theme, cwd, None)?;
    Ok(js_format!(
        "{} {}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold("read")),
        path_display,
        format_read_line_range(args, theme)
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CompactReadKind {
    Docs,
    Resource,
    Skill,
}

struct CompactReadClassification {
    kind: CompactReadKind,
    label: JsString,
}

const COMPACT_RESOURCE_FILE_NAMES: [&str; 8] = [
    "AGENTS.md",
    "AGENTS.local.md",
    "AGENTS.MD",
    "AGENTS.local.MD",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "CLAUDE.MD",
    "CLAUDE.local.MD",
];

fn get_pi_docs_classification(absolute_path: &JsString) -> Result<Option<CompactReadClassification>, HandlerError> {
    let readme_path = crate::config::get_readme_path().map_err(HandlerError::from)?;
    let package_root = crate::utils::paths::node_dirname(&readme_path);
    let relative_path = crate::utils::paths::relative_path(&package_root, absolute_path).map_err(HandlerError::from)?;
    if relative_path.is_empty()
        || relative_path == ".."
        || relative_path.starts_with("../")
        || node_is_absolute(&relative_path)
    {
        return Ok(None);
    }
    // The POSIX path separator is `/`; literal backslashes remain intact.
    let label = relative_path;
    if label == "README.md" || label.starts_with("docs/") || label.starts_with("examples/") {
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Docs,
            label,
        }));
    }
    Ok(None)
}

fn get_compact_read_classification(
    args: &JsValue,
    cwd: &JsString,
) -> Result<Option<CompactReadClassification>, HandlerError> {
    let Some(raw_path) = render_args_path(args).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let absolute_path = super::super::path_utils::resolve_to_cwd(&raw_path, cwd).map_err(HandlerError::from)?;
    let file_name = node_basename(&absolute_path);
    if file_name == "SKILL.md" {
        let directory_name = node_basename(node_dirname(&absolute_path));
        let label = if directory_name.is_empty() {
            file_name
        } else {
            directory_name
        };
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Skill,
            label,
        }));
    }
    if let Some(classification) = get_pi_docs_classification(&absolute_path)? {
        return Ok(Some(classification));
    }
    if COMPACT_RESOURCE_FILE_NAMES.iter().any(|name| file_name == *name) {
        let label = format_path_relative_to_cwd_or_absolute(&absolute_path, cwd).map_err(HandlerError::from)?;
        return Ok(Some(CompactReadClassification {
            kind: CompactReadKind::Resource,
            label,
        }));
    }
    Ok(None)
}

fn format_compact_read_call(classification: &CompactReadClassification, args: &JsValue, theme: &Theme) -> JsString {
    let expand_hint = theme.fg(
        ThemeColor::Dim,
        js_format!(" ({} to expand)", key_text("app.tools.expand")),
    );
    if classification.kind == CompactReadKind::Skill {
        return js_format!(
            "{}{}{}{}",
            theme.fg(ThemeColor::CustomMessageLabel, "\u{1b}[1m[skill]\u{1b}[22m "),
            theme.fg(ThemeColor::CustomMessageText, &classification.label),
            format_read_line_range(args, theme),
            expand_hint
        );
    }
    let kind = match classification.kind {
        CompactReadKind::Docs => "docs",
        CompactReadKind::Resource => "resource",
        CompactReadKind::Skill => "skill",
    };
    js_format!(
        "{} {}{}{}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(format!("read {kind}"))),
        theme.fg(ThemeColor::Accent, &classification.label),
        format_read_line_range(args, theme),
        expand_hint
    )
}

fn trim_trailing_empty_lines(mut lines: Vec<JsString>) -> Vec<JsString> {
    let mut end = lines.len();
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    lines.truncate(end);
    lines
}

fn format_read_result(
    args: &JsValue,
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
    is_error: bool,
) -> Result<JsString, HandlerError> {
    let image_warning = read_image_model_warning(result, theme);
    if !options.expanded && !is_error {
        return Ok(image_warning);
    }
    let (mut text, remaining) = format_read_result_lines(args, result, options, theme, show_images, is_error)?;
    append_read_remaining_notice(&mut text, remaining, theme);
    append_read_truncation_notice(&mut text, result, theme);
    Ok(text + image_warning)
}

fn read_image_model_warning(result: &AgentToolResult, theme: &Theme) -> JsString {
    result
        .details
        .as_ref()
        .and_then(|details| details.get("imageUnsupportedByModel"))
        .and_then(Value::as_string)
        .map(|model| {
            JsString::from("\n")
                + theme.fg(
                    ThemeColor::Warning,
                    js_format!("[{} does not support images; it saw a placeholder instead]", model),
                )
        })
        .unwrap_or_default()
}

fn format_read_result_lines(
    args: &JsValue,
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    show_images: bool,
    is_error: bool,
) -> Result<(JsString, usize), HandlerError> {
    let raw_path = render_args_path(args);
    let output = get_text_output(Some(result), show_images);
    let lang = (!is_error)
        .then(|| raw_path.as_ref().and_then(get_language_from_path))
        .flatten();
    let rendered_lines = match lang.as_ref() {
        Some(lang) => highlight_code(&replace_tabs(&output), Some(lang))?,
        None => output.split('\n').collect(),
    };
    let lines = trim_trailing_empty_lines(rendered_lines);
    let max_lines = if options.expanded { lines.len() } else { 10 };
    let remaining = lines.len().saturating_sub(max_lines);
    let visible = lines.into_iter().take(max_lines);
    Ok((format_visible_read_lines(visible, lang.is_some(), theme), remaining))
}

fn format_visible_read_lines(lines: impl Iterator<Item = JsString>, highlighted: bool, theme: &Theme) -> JsString {
    let newline = u16::from(b'\n');
    let mut output = vec![newline];
    for (index, line) in lines.enumerate() {
        if index > 0 {
            output.push(newline);
        }
        let line = if line.units().contains(&u16::from(b'\t')) {
            replace_tabs(&line)
        } else {
            line
        };
        if highlighted {
            output.extend_from_slice(line.units());
        } else {
            theme.append_fg_units(&mut output, ThemeColor::ToolOutput, line.units());
        }
    }
    JsString::from_utf16(output)
}

fn append_read_remaining_notice(text: &mut JsString, remaining: usize, theme: &Theme) {
    if remaining == 0 {
        return;
    }
    text.push_str(js_format!(
        "{}{}{}",
        theme.fg(ThemeColor::Muted, format!("\n... ({remaining} more lines,")) + " ",
        key_hint("app.tools.expand", "to expand"),
        theme.fg(ThemeColor::Muted, ")")
    ));
}

fn append_read_truncation_notice(text: &mut JsString, result: &AgentToolResult, theme: &Theme) {
    let Some(truncation) = result.details.as_ref().and_then(|details| details.get("truncation")) else {
        return;
    };
    if !truncation.get("truncated").is_some_and(json::is_truthy) {
        return;
    }
    text.push_str(js_format!(
        "\n{}",
        theme.fg(ThemeColor::Warning, format_read_truncation(truncation))
    ));
}

fn format_read_truncation(truncation: &JsValue) -> JsString {
    let max_bytes = truncation
        .get("maxBytes")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_MAX_BYTES as f64);
    if truncation.get("firstLineExceedsLimit").is_some_and(json::is_truthy) {
        return js_format!("[First line exceeds {} limit]", format_size(max_bytes));
    }
    let output_lines = truncation_field_text(truncation, "outputLines");
    if truncation
        .get("truncatedBy")
        .and_then(Value::as_string)
        .is_some_and(|value| value == "lines")
    {
        let total_lines = truncation_field_text(truncation, "totalLines");
        let max_lines = truncation
            .get("maxLines")
            .and_then(Value::as_f64)
            .unwrap_or(DEFAULT_MAX_LINES as f64);
        return js_format!(
            "[Truncated: showing {} of {} lines ({} line limit)]",
            output_lines,
            total_lines,
            pi_js_compat::number::js_number_to_string(max_lines)
        );
    }
    js_format!(
        "[Truncated: {} lines shown ({} limit)]",
        output_lines,
        format_size(max_bytes)
    )
}

fn truncation_field_text(truncation: &JsValue, field: &str) -> JsString {
    truncation.get(field).map_or_else(
        || "undefined".into(),
        |value| json::to_js_string(value).expect("read truncation numeric fields are string-coercible"),
    )
}

/// `renderCall` for the read tool.
pub fn render_call(args: &JsValue, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    let classification = if context.expanded {
        None
    } else {
        get_compact_read_classification(args, &context.cwd)?
    };
    let text = match classification {
        Some(classification) => Ok(format_compact_read_call(&classification, args, theme)),
        None => format_read_call(args, theme, &context.cwd),
    }
    .map_err(HandlerError::from)?;
    Ok(Rc::new(RefCell::new(Text::new(text, 0, 0))))
}

/// `renderResult` for the read tool.
pub fn render_result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> Result<ComponentRef, HandlerError> {
    let text = format_read_result(
        &context.args,
        result,
        options,
        theme,
        context.show_images,
        context.is_error,
    )?;
    Ok(Rc::new(RefCell::new(Text::new(text, 0, 0))))
}
