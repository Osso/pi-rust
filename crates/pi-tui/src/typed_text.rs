//! Decode printable key input shared by single-line and prompt editors.

use pi_js_compat::js_json::JsString;

use crate::keys::decode_printable_key;
use crate::paste_control_keys::is_terminal_control_unit;

/// Return printable typed text, decoding Kitty and modifyOtherKeys sequences and rejecting control units.
pub fn decode_typed_text(data: &JsString) -> Option<JsString> {
    if let Some(printable) = decode_printable_key(data.clone()) {
        return Some(printable);
    }
    if data.is_empty() || data.units().iter().any(|unit| is_terminal_control_unit(*unit)) {
        return None;
    }
    Some(data.clone())
}
