//! Syntax highlighting for tool output and markdown code blocks.

mod hljs;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::JsRegex;

use crate::utils::html::decode_html_entity_at;

/// Callback that styles one UTF-16 text run.
pub type HighlightFormatter = Arc<dyn Fn(&JsString) -> JsString + Send + Sync>;

/// Scope name to formatter mapping.
pub type HighlightTheme = HashMap<String, HighlightFormatter>;

#[derive(Clone, Default)]
pub struct HighlightOptions {
    pub language: Option<JsString>,
    pub ignore_illegals: Option<bool>,
    pub language_subset: Option<Vec<JsString>>,
    pub theme: HighlightTheme,
}

/// Error message returned by the highlighter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightError {
    pub message: JsString,
}

// ASCII tag delimiters, compared directly against borrowed UTF-16 slices.
const SPAN_OPEN: &[u16] = &[60, 115, 112, 97, 110]; // <span
const SPAN_CLOSE: &[u16] = &[60, 47, 115, 112, 97, 110, 62]; // </span>
const HIGHLIGHT_CLASS_PREFIX: &[u16] = &[104, 108, 106, 115, 45]; // hljs-

/// Applies theme formatters to highlight.js HTML without encoding its text.
pub fn render_highlighted_html(html: &JsString, theme: &HighlightTheme) -> JsString {
    let mut output = JsString::default();
    let mut text_buffer = JsString::default();
    let mut parents = Vec::new();
    let mut formatter = theme.get("default");
    let mut index = 0;
    while index < html.len() {
        if is_span_open_tag_start(html, index)
            && let Some(tag_end) = html.find_from(">", index + 5)
        {
            flush_text(&mut output, &mut text_buffer, formatter);
            parents.push(formatter);
            formatter = span_formatter(html.slice(index, tag_end + 1), theme).or(formatter);
            index = tag_end + 1;
            continue;
        }
        if html.units()[index..].starts_with(SPAN_CLOSE) {
            flush_text(&mut output, &mut text_buffer, formatter);
            if let Some(parent) = parents.pop() {
                formatter = parent;
            }
            index += SPAN_CLOSE.len();
            continue;
        }
        if html.units()[index] == u16::from(b'&')
            && let Some(decoded) = decode_html_entity_at(html, index)
        {
            text_buffer.push_str(decoded.text);
            index += decoded.length;
            continue;
        }
        text_buffer.push_unit(html.units()[index]);
        index += 1;
    }
    flush_text(&mut output, &mut text_buffer, formatter);
    output
}

fn flush_text(output: &mut JsString, buffer: &mut JsString, formatter: Option<&HighlightFormatter>) {
    if buffer.is_empty() {
        return;
    }
    let text = std::mem::take(buffer);
    let formatted = match formatter {
        Some(formatter) => format_each_line(&text, formatter),
        None => text,
    };
    output.push_str(formatted);
}

fn format_each_line(text: &JsString, formatter: &HighlightFormatter) -> JsString {
    let lines = text
        .split('\n')
        .map(|line| if line.is_empty() { line } else { formatter(&line) });
    JsString::join(lines, "\n")
}

/// Returns raw highlight.js HTML, preserving the unknown-language error.
pub fn highlight_html(code: &JsString, options: &HighlightOptions) -> Result<JsString, HighlightError> {
    match options.language.as_ref().filter(|language| !language.is_empty()) {
        Some(language) => hljs::highlight(language, code, options.ignore_illegals.unwrap_or(false))
            .map(|result| result.value)
            .ok_or_else(|| HighlightError {
                message: JsString::from("Unknown language: \"") + language + "\"",
            }),
        None => Ok(hljs::highlight_auto(code, options.language_subset.as_deref()).value),
    }
}

pub fn highlight(code: &JsString, options: &HighlightOptions) -> Result<JsString, HighlightError> {
    Ok(render_highlighted_html(&highlight_html(code, options)?, &options.theme))
}

pub fn supports_language(name: &JsString) -> bool {
    hljs::supports_language(name)
}

fn scope_formatter<'a>(units: &[u16], theme: &'a HighlightTheme) -> Option<&'a HighlightFormatter> {
    if units.is_empty() {
        return None;
    }
    if let Some(formatter) = theme_formatter(units, theme) {
        return Some(formatter);
    }
    for &separator in b".-" {
        if let Some(index) = units.iter().position(|&unit| unit == u16::from(separator))
            && let Some(formatter) = theme_formatter(&units[..index], theme)
        {
            return Some(formatter);
        }
    }
    None
}

fn theme_formatter<'a>(units: &[u16], theme: &'a HighlightTheme) -> Option<&'a HighlightFormatter> {
    let scope = String::from_utf16(units).ok()?;
    if let Some(formatter) = theme.get(&scope) {
        return Some(formatter);
    }
    // The theme lookup follows plain JavaScript object semantics, including inherited `constructor`.
    static CONSTRUCTOR: LazyLock<HighlightFormatter> = LazyLock::new(|| Arc::new(JsString::clone));
    (scope == "constructor").then(|| &*CONSTRUCTOR)
}

fn is_span_open_tag_start(html: &JsString, index: usize) -> bool {
    html.units()[index..].starts_with(SPAN_OPEN)
        && matches!(html.units().get(index + SPAN_OPEN.len()), Some(62 | 32 | 9 | 10 | 13))
}

fn span_formatter(tag: JsString, theme: &HighlightTheme) -> Option<&HighlightFormatter> {
    static CLASS: LazyLock<JsRegex> =
        LazyLock::new(|| JsRegex::new(r#"\sclass\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("class attribute regex"));
    let tag = Arc::new(tag);
    let captures = CLASS.captures_from_shared(&tag, 0)?;
    let class_range = captures.get(1).or_else(|| captures.get(2))?.range();
    let class_units = &tag.units()[class_range];
    let scope = class_units
        .split(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
        .find_map(|word| word.strip_prefix(HIGHLIGHT_CLASS_PREFIX))?;
    scope_formatter(scope, theme)
}
