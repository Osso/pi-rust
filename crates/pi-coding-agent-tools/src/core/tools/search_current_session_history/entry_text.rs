//! Match borrowed fields one at a time. Materialize output only for the selected page.

use super::*;
use pi_js_compat::js_json::{JS_NULL, JsObject, object_entries_lossless, stringify_lossless};

enum ArgumentStep<'a> {
    Visit(&'a Value),
    Items(&'a [Value]),
    Fields(std::vec::IntoIter<(&'a JsString, &'a Value)>),
}

pub(super) fn any_argument_text(value: &Value, mut matches: impl FnMut(&JsString) -> bool) -> bool {
    use ArgumentStep::*;
    let mut pending = vec![Visit(value)];
    while let Some(step) = pending.pop() {
        match step {
            Visit(Value::Array(items)) => pending.push(Items(items)),
            Visit(Value::Object(object)) => pending.push(Fields(object_entries_lossless(object).into_iter())),
            Items([]) => (),
            Items([item, rest @ ..]) => {
                pending.push(Items(rest));
                pending.push(Visit(item));
            }
            Fields(mut fields) => {
                let Some((key, item)) = fields.next() else { continue };
                if matches(key) {
                    return true;
                }
                pending.push(Fields(fields));
                pending.push(Visit(item));
            }
            Visit(scalar) if scalar_matches(scalar, &mut matches) => return true,
            Visit(_) => (),
        }
    }
    false
}

fn scalar_matches(value: &Value, matches: &mut impl FnMut(&JsString) -> bool) -> bool {
    match value {
        Value::String(text) => matches(text),
        Value::Number(n) if n.is_finite() => matches(&pi_js_compat::number::js_number_to_string(*n).into()),
        // JSON serialization maps an overflowing number to null.
        other => matches(&stringify_lossless(other).into()),
    }
}

fn is_history_search_tool(name: Option<&JsString>) -> bool {
    name.is_some_and(|name| name == NAME || name == PARENT_NAME)
}

fn hosted_tool_summary(block: &Value) -> Option<JsString> {
    (block["type"].as_string()? == "anthropicHostedTool")
        .then(|| pi_ai::types::HostedToolContent::summary_from_raw(&block["raw"]))
}

fn omit_result_block(block: &Value) -> bool {
    block["type"]
        .as_string()
        .is_some_and(|kind| kind == "thinking" || kind == "image")
}

fn without_signatures(block: &Value) -> Value {
    let Some(fields) = block.as_object() else {
        return block.clone();
    };
    Value::Object(
        fields
            .iter()
            .filter(|(name, _)| *name != "textSignature" && *name != "thoughtSignature")
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
    )
}

/// Message content without thinking, images, provider signatures or opaque hosted tool results.
fn result_content(content: &Value) -> Value {
    let Some(blocks) = content.as_array() else {
        return content.clone();
    };
    Value::Array(
        blocks
            .iter()
            .filter(|block| !omit_result_block(block))
            .map(|block| match hosted_tool_summary(block) {
                Some(summary) => pi_js_compat::js_json!({"type":"text", "text":summary}),
                None => without_signatures(block),
            })
            .collect(),
    )
}

fn content_matches(content: &Value, matches: impl Fn(&JsString) -> bool) -> bool {
    if let Some(text) = content.as_string() {
        return matches(text);
    }
    content.as_array().into_iter().flatten().any(|block| {
        let kind = block["type"].as_string();
        if kind.is_some_and(|kind| kind == "text") {
            return block["text"].as_string().is_some_and(&matches);
        }
        if let Some(summary) = hosted_tool_summary(block) {
            return matches(&summary);
        }
        let name = block["name"].as_string();
        kind.is_some_and(|kind| kind == "toolCall")
            && !is_history_search_tool(name)
            && (name.is_some_and(&matches) || any_argument_text(&block["arguments"], &matches))
    })
}

fn message_content(message: &Value) -> &Value {
    message.get("content").unwrap_or(message)
}

fn message_matches(message: &Value, matches: impl Fn(&JsString) -> bool) -> bool {
    let role = message["role"].as_string();
    if role.is_some_and(|role| role == "toolResult") && is_history_search_tool(message["toolName"].as_string()) {
        return false;
    }
    if role.is_some_and(|role| role == "bashExecution") {
        return ["command", "output"]
            .iter()
            .any(|key| message[*key].as_string().is_some_and(&matches));
    }
    if role.is_some_and(|role| role == "branchSummary" || role == "compactionSummary") {
        return message["summary"].as_string().is_some_and(matches);
    }
    content_matches(message_content(message), matches)
}

pub(super) enum SearchableEntry<'a> {
    Message(&'a Value),
    Custom(&'a Value),
    Summary(&'static str, Option<&'a JsString>),
}

/// The entry types for which `searchable_entry` returns a value.
pub(super) fn is_searchable_type(kind: &JsString) -> bool {
    ["message", "custom_message", "compaction", "branch_summary"]
        .iter()
        .any(|searchable| kind == *searchable)
}

pub(super) fn searchable_entry(object: &JsObject) -> Option<SearchableEntry<'_>> {
    let kind = object.get("type")?.as_string()?;
    if kind == "message" {
        return Some(SearchableEntry::Message(object.get("message").unwrap_or(&JS_NULL)));
    }
    if kind == "custom_message" {
        return Some(SearchableEntry::Custom(object.get("content").unwrap_or(&JS_NULL)));
    }
    let role = if kind == "compaction" {
        "compaction"
    } else if kind == "branch_summary" {
        "branchSummary"
    } else {
        return None;
    };
    Some(SearchableEntry::Summary(
        role,
        object.get("summary").and_then(Value::as_string),
    ))
}

impl SearchableEntry<'_> {
    pub(super) fn matches(&self, matches: impl Fn(&JsString) -> bool) -> bool {
        match self {
            Self::Message(message) => message_matches(message, matches),
            Self::Custom(content) => content_matches(content, matches),
            Self::Summary(_, text) => text.is_some_and(matches),
        }
    }

    pub(super) fn result_fields(&self) -> (JsString, Value) {
        match self {
            Self::Message(message) => (
                message["role"].as_string().cloned().unwrap_or_default(),
                result_content(message_content(message)),
            ),
            Self::Custom(content) => ("custom".into(), result_content(content)),
            Self::Summary(role, text) => ((*role).into(), Value::String(text.cloned().unwrap_or_default())),
        }
    }
}
