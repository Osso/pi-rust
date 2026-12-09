//! Searchable text extraction from session entries: message content, tool-call arguments and tool results.

use super::*;

pub(super) fn collect_argument_texts(value: &Value, texts: &mut Vec<JsString>) {
    match value {
        Value::String(text) => texts.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_argument_texts(item, texts)),
        Value::Object(object) => {
            for (key, item) in pi_js_compat::js_json::object_entries_lossless(object) {
                texts.push(key.clone());
                collect_argument_texts(item, texts);
            }
        }
        Value::Number(number) => texts.push(pi_js_compat::number::js_number_to_string(*number).into()),
        _ => texts.push(pi_js_compat::js_json::stringify_lossless(value).into()),
    }
}

fn is_history_search_tool(name: Option<&JsString>) -> bool {
    name == Some(&JsString::from(NAME)) || name == Some(&JsString::from(PARENT_NAME))
}

fn hosted_tool_summary(block: &Value) -> Option<JsString> {
    (block["type"].as_string()? == "anthropicHostedTool")
        .then(|| pi_ai::types::HostedToolContent::new(block["raw"].clone()).summary())
}

pub(super) fn summarize_hosted_tool_blocks(mut content: Value) -> Value {
    let Value::Array(blocks) = &mut content else {
        return content;
    };
    for block in blocks {
        if let Some(summary) = hosted_tool_summary(block) {
            *block = pi_js_compat::js_json!({"type": "text", "text": summary});
        }
    }
    content
}

fn collect_search_texts(content: &Value) -> Vec<JsString> {
    if let Some(text) = content.as_string() {
        return vec![text.clone()];
    }
    let mut texts = Vec::new();
    for block in content.as_array().into_iter().flatten() {
        let kind = block["type"].as_string();
        if kind == Some(&JsString::from("text")) {
            texts.push(block["text"].as_string().cloned().unwrap_or_default());
        } else if let Some(summary) = hosted_tool_summary(block) {
            texts.push(summary);
        } else if kind == Some(&JsString::from("toolCall")) && !is_history_search_tool(block["name"].as_string()) {
            texts.push(block["name"].as_string().cloned().unwrap_or_default());
            collect_argument_texts(&block["arguments"], &mut texts);
        }
    }
    texts
}

fn collect_message_search_texts(message: &Value, content: &Value) -> Vec<JsString> {
    let role = message["role"].as_string();
    if role == Some(&JsString::from("toolResult")) && is_history_search_tool(message["toolName"].as_string()) {
        return Vec::new();
    }
    if role == Some(&JsString::from("bashExecution")) {
        return ["command", "output"]
            .map(|key| message[key].as_string().cloned().unwrap_or_default())
            .to_vec();
    }
    if role == Some(&JsString::from("branchSummary")) || role == Some(&JsString::from("compactionSummary")) {
        return vec![message["summary"].as_string().cloned().unwrap_or_default()];
    }
    collect_search_texts(content)
}

/// Reads the raw stored record without a typed decode.
pub(super) fn searchable_entry(entry: &SessionEntry) -> Option<SearchableSessionEntry> {
    let value = pi_js_compat::js_json::to_value(entry).expect("session entry must serialize");
    let kind = value["type"].as_string()?;
    let (role, content, search_texts) = if *kind == "message" {
        let message = &value["message"];
        let content = match message.as_object().and_then(|object| object.get("content")) {
            Some(content) => content.clone(),
            None => message.clone(),
        };
        let search_texts = collect_message_search_texts(message, &content);
        (
            message["role"].as_string().cloned().unwrap_or_default(),
            content,
            search_texts,
        )
    } else if *kind == "custom_message" {
        let content = value["content"].clone();
        ("custom".into(), content.clone(), collect_search_texts(&content))
    } else if *kind == "compaction" || *kind == "branch_summary" {
        let role = if *kind == "compaction" {
            "compaction"
        } else {
            "branchSummary"
        };
        let summary = value["summary"].as_string().cloned().unwrap_or_default();
        (role.into(), Value::String(summary.clone()), vec![summary])
    } else {
        return None;
    };
    Some(SearchableSessionEntry {
        entry: entry.clone(),
        role,
        content,
        search_texts,
    })
}
