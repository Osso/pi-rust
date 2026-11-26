//! Remove terminal controls from model text while preserving SGR styling.

use pi_js_compat::js_json::JsString;

use crate::utils::{AnsiCode, extract_ansi_code};

pub(crate) fn strip_terminal_controls(text: &JsString) -> JsString {
    if !text.units().iter().copied().any(is_terminal_control) {
        return text.clone();
    }

    let mut result = JsString::default();
    let mut index = 0;
    while index < text.len() {
        if let Some(ansi) = extract_terminal_sequence(text, index) {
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

fn extract_terminal_sequence(text: &JsString, index: usize) -> Option<AnsiCode> {
    if let Some(csi) = extract_csi(text, index) {
        return Some(csi);
    }
    extract_ansi_code(text, index)
}

fn extract_csi(text: &JsString, index: usize) -> Option<AnsiCode> {
    let units = text.units();
    if units.get(index) != Some(&0x1b) || units.get(index + 1) != Some(&(b'[' as u16)) {
        return None;
    }

    let mut cursor = index + 2;
    while units.get(cursor).is_some_and(|unit| (0x30..=0x3f).contains(unit)) {
        cursor += 1;
    }
    while units.get(cursor).is_some_and(|unit| (0x20..=0x2f).contains(unit)) {
        cursor += 1;
    }
    if !units.get(cursor).is_some_and(|unit| (0x40..=0x7e).contains(unit)) {
        return None;
    }

    let end = cursor + 1;
    Some(AnsiCode {
        code: text.slice(index, end),
        length: end - index,
    })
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
