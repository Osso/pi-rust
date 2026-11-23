use pi_js_compat::js_json::JsString;

const MODIFIER_ORDER: [&str; 4] = ["ctrl", "shift", "alt", "super"];

pub(crate) fn split_key_id(key_id: &JsString) -> Vec<JsString> {
    let normalized = key_id.to_lowercase();
    if normalized == "+" {
        return vec![JsString::from("+")];
    }
    if normalized.ends_with("++") {
        let prefix = normalized.slice(0, normalized.len() - 2);
        return prefix.split('+').chain(std::iter::once(JsString::from("+"))).collect();
    }
    normalized.split('+').collect()
}

/// Return the canonical spelling of a key ID used for keybinding conflict checks.
///
/// The source orders modifiers, resolves `esc` and `return`, and removes unknown
/// modifier parts. The original configured spelling remains unchanged elsewhere.
pub fn canonical_key_id(key_id: impl Into<JsString>) -> JsString {
    let mut parts = split_key_id(&key_id.into());
    let key = parts.pop().unwrap_or_default();
    let key = if key == "esc" {
        JsString::from("escape")
    } else if key == "return" {
        JsString::from("enter")
    } else {
        key
    };
    let modifiers = MODIFIER_ORDER
        .into_iter()
        .filter(|modifier| parts.iter().any(|part| part == *modifier))
        .map(JsString::from);
    JsString::join(modifiers.chain(std::iter::once(key)), "+")
}
