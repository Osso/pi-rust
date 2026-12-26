//! Hashes of the final request, compared with the hashes that earlier responses recorded.

use super::*;
use crate::types::RequestHashes;
use sha2::{Digest, Sha256};

/// Request fields that are hashed on their own or have no effect on the provider prompt cache.
const NOT_SETTINGS: [&str; 6] = ["messages", "tools", "system", "max_tokens", "stream", "metadata"];

/// Hashes the parts of `params`. The history's assistant messages carry the hashes of the requests
/// that produced them, so the comparison also works after a restart.
pub(super) fn hash_request(params: &JsValue, history: &[Message]) -> RequestHashes {
    let prefixes = message_prefix_hashes(params["messages"].as_array().map_or(&[], Vec::as_slice));
    let unchanged = |recorded: &String| prefixes.iter().position(|prefix| prefix == recorded);
    let mut recorded = history.iter().rev().filter_map(recorded_messages_hash);
    let unchanged_messages = recorded
        .next()
        .filter(|newest| unchanged(newest).is_none())
        .map(|_| recorded.find_map(unchanged).unwrap_or(0));
    let mut settings = params.as_object().cloned().unwrap_or_default();
    settings.retain(|name, _| !NOT_SETTINGS.iter().any(|skipped| name == skipped));
    RequestHashes {
        settings: short_hash("", &JsValue::Object(settings)),
        tools: short_hash("", &without_cache_markers(&params["tools"])),
        system: short_hash("", &without_cache_markers(&params["system"])),
        messages: prefixes.last().cloned().unwrap_or_default(),
        unchanged_messages,
        effort: effort::effort_in_effect(params),
    }
}

fn recorded_messages_hash(message: &Message) -> Option<&String> {
    match message {
        Message::Assistant(assistant) => assistant.request_hashes.as_ref().map(|hashes| &hashes.messages),
        _ => None,
    }
}

/// Entry `n` identifies the first `n` messages.
fn message_prefix_hashes(messages: &[JsValue]) -> Vec<String> {
    let mut prefixes = vec![String::new()];
    for message in messages {
        let mut message = message.clone();
        let content = without_cache_markers(&message["content"]);
        message["content"] = content;
        prefixes.push(short_hash(&prefixes[prefixes.len() - 1], &message));
    }
    prefixes
}

/// `blocks` as the provider's cache compares them: without the cache markers, which move with each
/// request, and with plain text as the text block that a marker turns it into.
fn without_cache_markers(blocks: &JsValue) -> JsValue {
    match blocks {
        JsValue::String(text) => JsValue::Array(vec![params::text_block(&sanitize_surrogates(text), None)]),
        JsValue::Array(blocks) => JsValue::Array(
            blocks
                .iter()
                .map(|block| match block {
                    JsValue::Object(block) => {
                        let mut block = block.clone();
                        block.shift_remove(&JsString::from("cache_control"));
                        JsValue::Object(block)
                    }
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn short_hash(previous: &str, value: &JsValue) -> String {
    let mut hash = Sha256::new();
    hash.update(previous);
    hash.update(pi_js_compat::js_json::stringify_lossless(value));
    format!("{:x}", hash.finalize())[..16].to_owned()
}
