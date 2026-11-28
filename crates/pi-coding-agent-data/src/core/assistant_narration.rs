//! Frozen `core/assistant-narration.ts`: public prose inside signed thinking.

use pi_ai::{is_server_narration_signature, types::AssistantContent};
use pi_js_compat::js_json::{JsString, JsValue};

/// Return public prose without modifying signed blocks used for provider replay.
pub fn get_assistant_content_text(content: &AssistantContent) -> Option<JsString> {
    match content {
        AssistantContent::Text(content) => Some(content.text.clone()),
        AssistantContent::Thinking(content) if is_server_narration_signature(content.thinking_signature.as_deref()) => {
            Some(content.thinking.clone())
        }
        _ => None,
    }
}

/// The same content projection for custom messages that retain their raw JSON blocks.
pub fn get_raw_assistant_content_text(content: &JsValue) -> Option<JsString> {
    let kind = content.get("type")?.as_string()?;
    if kind == "text" {
        return content.get("text")?.as_string().cloned();
    }
    if kind == "thinking" {
        let signature = content.get("thinkingSignature")?.as_string()?.to_utf8().ok()?;
        if is_server_narration_signature(Some(&signature)) {
            return content.get("thinking")?.as_string().cloned();
        }
    }
    None
}
