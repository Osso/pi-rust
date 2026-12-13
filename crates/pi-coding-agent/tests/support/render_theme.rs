use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, load_theme_from_path};
use pi_js_compat::js_json::JsString;
use std::sync::Arc;

pub fn dark_theme() -> Arc<Theme> {
    // A shared target can reuse a test binary built in a different checkout.
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let path = std::path::PathBuf::from(package).join("theme/dark.json");
    let path = JsString::from(path.to_str().expect("fixture path must be UTF-8"));
    Arc::new(load_theme_from_path(&path, Some(ColorMode::Truecolor)).expect("built-in dark theme"))
}
