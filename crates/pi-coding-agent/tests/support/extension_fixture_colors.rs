use pi_coding_agent::modes::interactive::theme::{ColorValue, REQUIRED_COLORS};
use pi_js_compat::js_json::JsString;
use serde_json::{Map, Value, json};

pub(super) fn fixture_color_values(request: &mut Value) -> Vec<(JsString, ColorValue)> {
    let colors: Vec<_> = REQUIRED_COLORS
        .iter()
        .enumerate()
        .map(|(i, key)| {
            (
                JsString::from(*key),
                ColorValue::Text(JsString::from(format!(
                    "#{:02x}{:02x}{:02x}",
                    (16 + 7 * i) % 256,
                    (32 + 11 * i) % 256,
                    (48 + 13 * i) % 256
                ))),
            )
        })
        .collect();
    request["colors"] = json!(
        REQUIRED_COLORS
            .iter()
            .enumerate()
            .map(|(i, key)| (
                key.to_string(),
                json!([(16 + 7 * i) % 256, (32 + 11 * i) % 256, (48 + 13 * i) % 256])
            ))
            .collect::<Map<_, _>>()
    );
    colors
}
