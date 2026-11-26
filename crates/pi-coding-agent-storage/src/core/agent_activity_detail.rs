//! One-line tool argument summaries for agent activity displays.

use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::string::is_js_whitespace_unit;

const DETAIL_ARGUMENT_KEYS: [&str; 10] = [
    "command",
    "code",
    "path",
    "file_path",
    "pattern",
    "query",
    "url",
    "prompt",
    "message",
    "agentId",
];

pub const MAX_ACTIVITY_DETAIL_LENGTH: usize = 160;

const HIGH_SURROGATE_START: u16 = 0xd800;
const HIGH_SURROGATE_END: u16 = 0xdbff;

pub fn summarize_tool_arguments(args: &JsValue) -> Option<JsString> {
    for key in DETAIL_ARGUMENT_KEYS {
        let Some(value) = args.get(key).and_then(JsValue::as_string) else {
            continue;
        };
        let single_line = collapse_whitespace(value);
        if single_line.is_empty() {
            continue;
        }
        return Some(if single_line.len() > MAX_ACTIVITY_DETAIL_LENGTH {
            let cut = MAX_ACTIVITY_DETAIL_LENGTH - 1;
            let end = if single_line
                .units()
                .get(cut - 1)
                .is_some_and(|unit| (HIGH_SURROGATE_START..=HIGH_SURROGATE_END).contains(unit))
            {
                cut - 1
            } else {
                cut
            };
            single_line.slice(0, end) + "…"
        } else {
            single_line
        });
    }
    None
}

fn collapse_whitespace(value: &JsString) -> JsString {
    let mut units = Vec::with_capacity(value.len());
    let mut pending_space = false;
    for unit in value.units() {
        if is_js_whitespace_unit(*unit) {
            pending_space = !units.is_empty();
        } else {
            if pending_space {
                units.push(u16::from(b' '));
                pending_space = false;
            }
            units.push(*unit);
        }
    }
    JsString::from_utf16(units)
}
