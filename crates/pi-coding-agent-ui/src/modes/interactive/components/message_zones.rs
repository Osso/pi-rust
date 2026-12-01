use pi_js_compat::{js_format, js_json::JsString};

pub(super) fn mark_message_zones(lines: &mut [JsString]) {
    if lines.is_empty() {
        return;
    }
    lines[0] = js_format!("\x1b]133;A\x07{}", &lines[0]);
    let last = lines.len() - 1;
    lines[last] = js_format!("\x1b]133;B\x07\x1b]133;C\x07{}", &lines[last]);
}
