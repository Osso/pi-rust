//! Hard storage and prompt caps for agent tool results.

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, stringify_lossless};

use super::types::AgentToolResult;
use crate::harness::utils::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};
use pi_ai::types::{TextContent, TextOrImageContent};

const MAX_TOOL_RESULT_TEXT_BYTES: usize = DEFAULT_MAX_BYTES + 1024;
const MAX_TOOL_RESULT_TEXT_LINES: usize = DEFAULT_MAX_LINES + 10;
const MAX_TOOL_RESULT_DETAILS_BYTES: usize = 1024 * 1024;

/// Whether the agent loop must cap text that a tool returned.
pub fn is_tool_result_text_too_large(text: &JsString) -> bool {
    text.units().split(|unit| *unit == u16::from(b'\n')).count() > MAX_TOOL_RESULT_TEXT_LINES
        || node_utf8_len(text) > MAX_TOOL_RESULT_TEXT_BYTES
}

pub(crate) fn cap_tool_result(mut result: AgentToolResult) -> AgentToolResult {
    result.content = cap_tool_result_content(result.content);
    result.details = cap_tool_result_details(result.details);
    result
}

fn cap_tool_result_content(content: Vec<TextOrImageContent>) -> Vec<TextOrImageContent> {
    content
        .into_iter()
        .map(|part| match part {
            TextOrImageContent::Text(text) => {
                let capped = cap_tool_result_text(&text.text);
                if capped == text.text {
                    TextOrImageContent::Text(text)
                } else {
                    TextOrImageContent::Text(TextContent { text: capped, ..text })
                }
            }
            other => other,
        })
        .collect()
}

fn cap_tool_result_details(details: Option<JsValue>) -> Option<JsValue> {
    let details = details?;
    let serialized = stringify_lossless(&details);
    if serialized.len() <= MAX_TOOL_RESULT_DETAILS_BYTES {
        return Some(details);
    }

    let preview = cap_tool_result_text(&JsString::from(serialized));
    Some(JsValue::object([
        ("truncated", JsValue::Bool(true)),
        (
            "reason",
            JsValue::String("tool result details exceeded storage cap".into()),
        ),
        ("maxBytes", JsValue::Number(MAX_TOOL_RESULT_DETAILS_BYTES as f64)),
        ("preview", JsValue::String(preview)),
    ]))
}

fn cap_tool_result_text(text: &JsString) -> JsString {
    if !is_tool_result_text_too_large(text) {
        return text.clone();
    }

    let lines: Vec<_> = text.units().split(|unit| *unit == u16::from(b'\n')).collect();
    let first_kept_line = lines.len().saturating_sub(MAX_TOOL_RESULT_TEXT_LINES);
    let line_capped = JsString::join(
        lines[first_kept_line..]
            .iter()
            .map(|line| JsString::from_utf16(line.to_vec())),
        "\n",
    );
    let mut units = line_capped.units();
    while node_utf8_len(&JsString::from_utf16(units.to_vec())) > MAX_TOOL_RESULT_TEXT_BYTES {
        let cut = std::cmp::max(1, units.len() / 10);
        units = &units[cut..];
    }

    let mut capped = JsString::from(format!(
        "[tool output truncated: max {MAX_TOOL_RESULT_TEXT_BYTES} bytes / {MAX_TOOL_RESULT_TEXT_LINES} lines]\n"
    ));
    capped.push_str(JsString::from_utf16(units.to_vec()));
    capped
}

fn node_utf8_len(text: &JsString) -> usize {
    encode_node_utf8(text).len()
}
