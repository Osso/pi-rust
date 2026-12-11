use pi_js_compat::unicode::{is_high_surrogate, is_low_surrogate};

/// Removes unpaired UTF-16 surrogates at the provider boundary. Shared text
/// remains lossless before this call. Valid surrogate pairs survive.
pub fn sanitize_surrogates(text: impl Into<pi_js_compat::js_json::JsString>) -> String {
    let text = text.into();
    String::from_utf16(&sanitize_surrogate_units(text.units()))
        .expect("surrogate sanitizer emits only Unicode scalar sequences")
}

pub fn sanitize_surrogate_units(units: &[u16]) -> Vec<u16> {
    let mut sanitized = Vec::with_capacity(units.len());

    for (index, unit) in units.iter().copied().enumerate() {
        let keep = if is_high_surrogate(unit) {
            units.get(index + 1).is_some_and(|next| is_low_surrogate(*next))
        } else if is_low_surrogate(unit) {
            index > 0 && is_high_surrogate(units[index - 1])
        } else {
            true
        };
        if keep {
            sanitized.push(unit);
        }
    }

    sanitized
}
