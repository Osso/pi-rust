use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::sync::Mutex;

pub(super) type ResetFiles = Vec<(std::path::PathBuf, Option<Vec<u8>>)>;

pub(super) fn read_reset_files(request: &Value) -> ResetFiles {
    request["resetFiles"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|path| {
            let path = std::path::PathBuf::from(path.as_str().unwrap());
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("fixture read: {error}"),
            };
            (path, bytes)
        })
        .collect()
}

pub(super) fn restore_reset_files(reset_files: ResetFiles) {
    for (path, bytes) in reset_files {
        match bytes {
            Some(bytes) => std::fs::write(path, bytes).unwrap(),
            None => {
                if path.exists() {
                    std::fs::remove_file(path).unwrap();
                }
            }
        }
    }
}

pub(super) fn record_model_calls(actual: &mut Value, request: &mut Value, model_calls: &Mutex<Vec<Value>>) {
    if request["modelFixture"].is_object() {
        let calls = model_calls.lock().unwrap().clone();
        if let Some(timestamp) = calls
            .first()
            .and_then(|call| call["context"]["messages"][0]["timestamp"].as_i64())
        {
            request["nowMillis"] = json!(timestamp);
        }
        actual["modelCalls"] = json!(calls);
    }
}

pub(super) fn install_case_keybindings(request: &Value) {
    let keys = request["keybindings"]
        .as_object()
        .map(|bindings| {
            bindings
                .iter()
                .map(|(id, keys)| (JsString::from(id), serde_json::from_value(keys.clone()).unwrap()))
                .collect()
        })
        .unwrap_or_default();
    pi_tui::keybindings::set_keybindings(pi_tui::keybindings::KeybindingsManager::new(
        pi_tui::keybindings::tui_keybindings(),
        keys,
    ));
}
