//! Ported from `packages/coding-agent/src/core/tools/render-utils.ts`.
//!
//! Pure display helpers plus the text/image result projection shared by tool renderers.

use pi_agent_core::agent::AgentToolResult;
use pi_ai::types::TextOrImageContent;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::number::{js_number_to_string, parse_number};
use pi_js_compat::string::trim_js_units;
use pi_tui::{get_capabilities, get_image_dimensions, hyperlink, image_fallback};
use std::borrow::Cow;

use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::ansi::for_each_ansi_free_span;
use crate::utils::paths::{PathError, PathInputOptions, resolve_path};
use crate::utils::shell::is_shell_display_unit;

/// Text reuse fails for incompatible prior components instead of silently replacing them.
pub(super) fn set_text_component(
    text: JsString,
    context: &crate::core::extensions::types::ToolRenderContext,
) -> Result<pi_tui::tui::ComponentRef, crate::core::extensions::types::HandlerError> {
    let component = context
        .last_component
        .clone()
        .unwrap_or_else(|| std::rc::Rc::new(std::cell::RefCell::new(pi_tui::Text::new("", 0, 0))));
    {
        let mut borrowed = component.borrow_mut();
        let text_component = borrowed
            .as_any_mut()
            .and_then(|component| component.downcast_mut::<pi_tui::Text>())
            .ok_or_else(|| {
                crate::core::extensions::types::HandlerError::from(NativeNodeError::from_constructor(
                    pi_js_compat::node_error::NativeErrorClass::TypeError,
                    "text.setText is not a function",
                ))
            })?;
        text_component.set_text(text);
    }
    Ok(component)
}

/// Render listing output and its expand hint. Each tool appends its own truncation warnings.
pub(super) fn render_listing_preview(
    result: &AgentToolResult,
    theme: &Theme,
    show_images: bool,
    expanded: bool,
    collapsed_lines: usize,
) -> JsString {
    let output = get_text_output(Some(result), show_images);
    let units = trim_js_units(output.units());
    if units.is_empty() {
        return JsString::default();
    }
    let mut preview = Vec::new();
    let mut lines = units.split(|&unit| unit == u16::from(b'\n'));
    let limit = if expanded { usize::MAX } else { collapsed_lines };
    for line in lines.by_ref().take(limit) {
        preview.push(u16::from(b'\n'));
        theme.append_fg_units(&mut preview, ThemeColor::ToolOutput, line);
    }
    let mut text = JsString::from_utf16(preview);
    let remaining = lines.count();
    if remaining > 0 {
        text.push_str(js_format!(
            "{} {}{}",
            theme.fg(ThemeColor::Muted, format!("\n... ({remaining} more lines,")),
            crate::modes::interactive::components::keybinding_hints::key_hint("app.tools.expand", "to expand"),
            theme.fg(ThemeColor::Muted, ")")
        ));
    }
    text
}

/// `shortenPath`: replace the home-directory prefix with `~` at a path boundary.
pub fn shorten_path(path: &JsString) -> Result<JsString, NativeNodeError> {
    let home = pi_js_compat::node_os::homedir()?;
    crate::utils::paths::shorten_home_path(path, &home)
}

/// `str`: strings pass through, `null`/`undefined` become `""`, other types become `null`.
pub fn str_value(value: Option<&JsValue>) -> Option<JsString> {
    str_argument(value).map(Cow::into_owned)
}

pub(super) fn str_argument(value: Option<&JsValue>) -> Option<Cow<'_, JsString>> {
    match value {
        Some(JsValue::String(text)) => Some(Cow::Borrowed(text)),
        None | Some(JsValue::Null) => Some(Cow::Owned(JsString::default())),
        Some(_) => None,
    }
}

/// Format the search directory for find and grep, including the invalid-argument marker.
pub(super) fn render_search_location(path: Option<&JsValue>, theme: &Theme) -> Result<JsString, NativeNodeError> {
    let path = match str_value(path) {
        None => invalid_arg_text(theme),
        Some(path) if path.is_empty() => shorten_path(&".".into())?,
        Some(path) => shorten_path(&path)?,
    };
    Ok(theme.fg(ThemeColor::ToolOutput, js_format!(" in {}", path)))
}

/// Converts `file_path` or, if absent or null, `path` to a renderer string.
pub(super) fn render_args_path(args: &JsValue) -> Option<JsString> {
    let path = args.get("file_path").filter(|value| !value.is_null());
    str_value(path.or_else(|| args.get("path")))
}

/// `replaceTabs`: replace every tab with three spaces.
pub fn replace_tabs(text: &JsString) -> JsString {
    text.replace("\t", "   ")
}

/// `formatReadLineRange`: format finite numbers or numeric strings as a line range.
pub fn format_read_line_range(offset: Option<&JsValue>, limit: Option<&JsValue>) -> JsString {
    let offset_is_nullish = offset.is_none_or(JsValue::is_null);
    let limit_is_nullish = limit.is_none_or(JsValue::is_null);
    if offset_is_nullish && limit_is_nullish {
        return JsString::default();
    }

    let start = if offset_is_nullish {
        1.0
    } else if let Some(start) = offset.and_then(parse_line_number) {
        start
    } else {
        return JsString::default();
    };
    let start_text = js_number_to_string(start);
    if limit_is_nullish {
        return js_format!(":{}", start_text);
    }
    let Some(count) = limit.and_then(parse_line_number) else {
        return JsString::default();
    };
    let end = start + count - 1.0;
    if end == 0.0 {
        js_format!(":{}", start_text)
    } else {
        js_format!(":{}-{}", start_text, js_number_to_string(end))
    }
}

fn parse_line_number(value: &JsValue) -> Option<f64> {
    let number = match value {
        JsValue::String(text) => {
            let units = trim_js_units(text.units());
            // Number maps blank strings to zero, but a line range rejects them.
            if units.is_empty() {
                return None;
            }
            let spelling = String::from_utf16(units).ok()?;
            parse_number(&spelling)
        }
        JsValue::Number(number) => *number,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// `normalizeDisplayText`: sanitize terminal and binary output, then drop carriage returns.
pub fn normalize_display_text(text: &JsString) -> JsString {
    filter_tool_display_text(text, false)
}

/// `sanitizeToolDisplayText`: remove ANSI, binary controls, and C1 control units.
pub fn sanitize_tool_display_text(text: &JsString) -> JsString {
    filter_tool_display_text(text, true)
}

fn filter_tool_display_text(text: &JsString, preserve_carriage_returns: bool) -> JsString {
    let mut output = Vec::new();
    append_filtered_display_text(&mut output, text, preserve_carriage_returns);
    JsString::from_utf16(output)
}

fn append_filtered_display_text(output: &mut Vec<u16>, text: &JsString, preserve_carriage_returns: bool) {
    for_each_ansi_free_span(text, |span| {
        output.extend(span.iter().copied().filter(|&unit| {
            let preserve_cr = preserve_carriage_returns || unit != 0x0d;
            let is_c1_control = (0x7f..=0x9f).contains(&unit);
            preserve_cr && !is_c1_control && is_shell_display_unit(unit)
        }));
    });
}

/// `linkPath`: wrap styled text in an OSC 8 link when the terminal supports hyperlinks.
pub fn link_path(styled_text: &JsString, raw_path: &JsString, cwd: &JsString) -> Result<JsString, PathError> {
    if !get_capabilities().hyperlinks {
        return Ok(styled_text.to_owned());
    }
    let absolute_path = resolve_path(raw_path, cwd, &PathInputOptions::default())?;
    Ok(hyperlink(styled_text, path_to_file_url(&absolute_path)))
}

/// Node `pathToFileURL` file URL for an absolute path (or `cwd`-joined relative path).
fn path_to_file_url(filename: &JsString) -> JsString {
    let path = encode_node_utf8(filename);
    format!(
        "file://{}",
        crate::utils::terminal_current_directory::encode_file_url_path(&path)
    )
    .into()
}

/// `getTextOutput`: join text blocks and append image fallbacks when images cannot be shown.
pub fn get_text_output(result: Option<&AgentToolResult>, show_images: bool) -> JsString {
    let Some(result) = result else {
        return JsString::default();
    };
    let texts = result.content.iter().filter_map(|block| match block {
        TextOrImageContent::Text(text) => Some(&text.text),
        TextOrImageContent::Image(_) => None,
    });
    let mut units = Vec::new();
    for (index, text) in texts.enumerate() {
        if index > 0 {
            units.push(u16::from(b'\n'));
        }
        append_filtered_display_text(&mut units, text, false);
    }
    let mut output = JsString::from_utf16(units);
    if get_capabilities().images.is_some() && show_images {
        return output;
    }
    for block in &result.content {
        if let TextOrImageContent::Image(image) = block {
            if !output.is_empty() {
                output.push_str("\n");
            }
            let dimensions = get_image_dimensions(&*image.data, &image.mime_type);
            output.push_str(image_fallback(&image.mime_type, dimensions, None));
        }
    }
    output
}

/// `invalidArgText`: the error-styled invalid-argument marker.
pub fn invalid_arg_text(theme: &Theme) -> JsString {
    theme.fg(ThemeColor::Error, "[invalid arg]")
}

/// `renderToolPath`: accent-styled shortened path wrapped in a file link.
pub fn render_tool_path(
    raw_path: Option<&JsString>,
    theme: &Theme,
    cwd: &JsString,
    empty_fallback: Option<&str>,
) -> Result<JsString, PathError> {
    let Some(raw_path) = raw_path else {
        return Ok(invalid_arg_text(theme));
    };
    let value = if raw_path.is_empty() {
        JsString::from(empty_fallback.unwrap_or(""))
    } else {
        raw_path.clone()
    };
    if value.is_empty() {
        return Ok(theme.fg(ThemeColor::ToolOutput, "..."));
    }
    link_path(&theme.fg(ThemeColor::Accent, &shorten_path(&value)?), &value, cwd)
}
