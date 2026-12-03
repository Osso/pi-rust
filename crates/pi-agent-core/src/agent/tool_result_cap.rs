//! Hard storage and prompt caps for agent tool results.

use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};

use super::types::AgentToolResult;
use crate::harness::utils::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};
use pi_ai::types::TextOrImageContent;

const MAX_TOOL_RESULT_TEXT_BYTES: usize = DEFAULT_MAX_BYTES + 1024;
const MAX_TOOL_RESULT_TEXT_LINES: usize = DEFAULT_MAX_LINES + 10;
const MAX_TOOL_RESULT_DETAILS_BYTES: usize = 1024 * 1024;

/// Whether the agent loop must cap text that a tool returned.
pub fn is_tool_result_text_too_large(text: &JsString) -> bool {
    exceeds_byte_cap(text.units()) || capped_line_start(text.units()) != 0
}

pub(crate) fn cap_tool_result(mut result: AgentToolResult) -> AgentToolResult {
    for part in &mut result.content {
        if let TextOrImageContent::Text(text) = part {
            text.text = cap_tool_result_text(std::mem::take(&mut text.text));
        }
    }
    result.details = cap_tool_result_details(result.details);
    result
}

fn cap_tool_result_details(details: Option<JsValue>) -> Option<JsValue> {
    let details = details?;
    let serialized = stringify_lossless(&details);
    if serialized.len() <= MAX_TOOL_RESULT_DETAILS_BYTES {
        return Some(details);
    }

    let preview = cap_tool_result_text(JsString::from(serialized));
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

fn cap_tool_result_text(text: JsString) -> JsString {
    let start = capped_line_start(text.units());
    let mut units = &text.units()[start..];
    while exceeds_byte_cap(units) {
        let cut = std::cmp::max(1, units.len() / 10);
        units = &units[cut..];
    }

    if units.len() == text.len() {
        return text;
    }
    let mut capped = JsString::from(format!(
        "[tool output truncated: max {MAX_TOOL_RESULT_TEXT_BYTES} bytes / {MAX_TOOL_RESULT_TEXT_LINES} lines]\n"
    ));
    capped.push_str(JsString::from_utf16(units.to_vec()));
    capped
}

fn capped_line_start(units: &[u16]) -> usize {
    units
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, unit)| **unit == u16::from(b'\n'))
        .nth(MAX_TOOL_RESULT_TEXT_LINES - 1)
        .map_or(0, |(index, _)| index + 1)
}

fn exceeds_byte_cap(units: &[u16]) -> bool {
    // Each UTF-16 unit accounts for at least one UTF-8 byte, including unpaired surrogates.
    units.len() > MAX_TOOL_RESULT_TEXT_BYTES
        || char::decode_utf16(units.iter().copied())
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
            .sum::<usize>()
            > MAX_TOOL_RESULT_TEXT_BYTES
}
