//! Remove terminal controls from model text while preserving SGR styling.

use pi_js_compat::js_json::JsString;

use crate::utils::extract_ansi_code;

pub(crate) fn strip_terminal_controls(text: &JsString) -> JsString {
    if !text.units().iter().copied().any(is_terminal_control) {
        return text.clone();
    }

    let mut result = JsString::default();
    let mut index = 0;
    while index < text.len() {
        if let Some(ansi) = extract_ansi_code(text, index) {
            if is_sgr_code(&ansi.code) {
                result.push_str(&ansi.code);
            }
            index += ansi.length;
            continue;
        }

        let unit = text.units()[index];
        if !is_terminal_control(unit) {
            result.push_unit(unit);
        }
        index += 1;
    }
    result
}

fn is_terminal_control(unit: u16) -> bool {
    unit <= 0x08 || (0x0b..=0x1f).contains(&unit) || unit == 0x7f || (0x80..=0x9f).contains(&unit)
}

fn is_sgr_code(code: &JsString) -> bool {
    let units = code.units();
    units.len() >= 3
        && units[0] == 0x1b
        && units[1] == b'[' as u16
        && units[units.len() - 1] == b'm' as u16
        && units[2..units.len() - 1]
            .iter()
            .all(|unit| (b'0' as u16..=b'9' as u16).contains(unit) || matches!(*unit, 59 | 58))
}
