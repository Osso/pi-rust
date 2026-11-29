use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, load_theme_from_path, set_theme_instance};
use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::Arc;

pub fn load_dark_render_theme() -> Arc<Theme> {
    let theme_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    let theme = Arc::new(
        load_theme_from_path(
            &JsString::from(theme_path.to_str().unwrap()),
            Some(ColorMode::Truecolor),
        )
        .unwrap(),
    );
    set_theme_instance(theme.clone());
    theme
}

pub fn inject_nonfinite_limit(step: &mut JsValue, is_call: bool, detail_key: &str) {
    if let Some(number) = step.get("number").and_then(JsValue::as_string) {
        let value = match number.to_utf8().unwrap().as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            _ => unreachable!(),
        };
        if is_call {
            step["args"]
                .as_object_mut()
                .unwrap()
                .insert("limit".into(), JsValue::Number(value));
        } else {
            step["result"].as_object_mut().unwrap().insert(
                "details".into(),
                JsValue::Object(pi_js_compat::js_json::JsObject::from([(
                    detail_key.into(),
                    JsValue::Number(value),
                )])),
            );
        }
    }
}
