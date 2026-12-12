use super::*;
use std::collections::HashSet;

/// Latest compaction entry in the list.
pub fn get_latest_compaction_entry(entries: &[SessionEntry]) -> Option<&SessionEntry> {
    entries.iter().rev().find(|entry| entry.entry_type() == "compaction")
}

pub(super) fn build_entry_index<'a>(
    entries: impl IntoIterator<Item = &'a SessionEntry>,
) -> HashMap<JsString, &'a SessionEntry> {
    entries
        .into_iter()
        .filter_map(|entry| entry.id().map(|id| (id.to_owned(), entry)))
        .collect()
}

pub(super) fn build_session_path_from_index<'a>(
    current: Option<&'a SessionEntry>,
    index: &HashMap<JsString, &'a SessionEntry>,
) -> Vec<&'a SessionEntry> {
    root_first_path(ancestors(current, |id| index.get(id).copied()))
}

pub(super) fn ancestors<'a>(
    first: Option<&'a SessionEntry>,
    lookup: impl Fn(&JsString) -> Option<&'a SessionEntry>,
) -> impl Iterator<Item = &'a SessionEntry> {
    let mut seen = HashSet::new();
    std::iter::successors(first, move |&entry| {
        let parent_id = entry.parent_id().filter(|id| !id.is_empty())?;
        if !seen.insert(parent_id) {
            return None;
        }
        lookup(parent_id)
    })
}

pub(super) fn root_first_path<'a>(entries: impl Iterator<Item = &'a SessionEntry>) -> Vec<&'a SessionEntry> {
    let mut path: Vec<_> = entries.collect();
    path.reverse();
    path
}

pub(super) fn build_session_path<'a>(entries: &'a [SessionEntry], leaf: LeafSelection<'_>) -> Vec<&'a SessionEntry> {
    if leaf == LeafSelection::None {
        return Vec::new();
    }
    let index = build_entry_index(entries.iter());
    let leaf_entry = match leaf {
        LeafSelection::Id(id) if !id.is_empty() => index.get(id).copied(),
        _ => None,
    }
    .or_else(|| entries.last());
    build_session_path_from_index(leaf_entry, &index)
}

pub(super) fn context_settings(path: &[&SessionEntry]) -> (JsString, Option<SessionModel>) {
    let mut thinking_level = "off".into();
    let mut model = None;
    for entry in path {
        let kind = entry.entry_type();
        if kind == "thinking_level_change" {
            if let Some(value) = entry.object().get("thinkingLevel").and_then(JsValue::as_string) {
                thinking_level = value.clone();
            }
        } else if kind == "model_change" {
            model = context_model(&entry.object(), "modelId");
        } else if kind == "message"
            && let Some(message) = entry.object().get("message").and_then(JsValue::as_object)
            && message.get("role").and_then(JsValue::as_string) == Some(&JsString::from("assistant"))
        {
            model = context_model(message, "model");
        }
    }
    (thinking_level, model)
}

pub(super) fn context_model(object: &JsObject, model_key: &str) -> Option<SessionModel> {
    Some(SessionModel {
        provider: object.get("provider")?.as_string()?.clone(),
        model_id: object.get(model_key)?.as_string()?.clone(),
    })
}

pub(super) fn record_timestamp_millis(timestamp: &JsString) -> Option<i64> {
    // A lone surrogate cannot occur in any valid Date.parse grammar.
    timestamp
        .to_utf8()
        .ok()
        .and_then(|text| pi_js_compat::date::date_parse_millis(&text))
}

fn context_projection_fields(entry_type: &JsString) -> Option<(&'static str, &'static [&'static str])> {
    let projection: (&str, &[&str]) = if entry_type == "custom_message" {
        ("custom", &["customType", "content", "display", "details"])
    } else if entry_type == "branch_summary" {
        ("branchSummary", &["summary", "fromId"])
    } else if entry_type == "compaction" {
        (
            "compactionSummary",
            &["summary", "tokensBefore", "durationMs", "providerNative"],
        )
    } else {
        return None;
    };
    Some(projection)
}

pub(super) fn message_from_context_entry(entry: &SessionEntry) -> Option<AgentMessage> {
    if let Some(message) = entry.message() {
        return Some(message.into_owned());
    }
    let kind = entry.entry_type();
    let (role, fields) = context_projection_fields(&kind)?;
    let object = entry.object();
    if kind == "branch_summary" && !object.get("summary").is_some_and(pi_js_compat::js_json::is_truthy) {
        return None;
    }
    let mut message = JsObject::new();
    message.insert("role".into(), JsValue::String(role.into()));
    for key in fields {
        if let Some(value) = object.get(*key) {
            message.insert((*key).into(), value.clone());
        }
    }
    let timestamp = entry
        .timestamp()
        .and_then(record_timestamp_millis)
        .map_or(JsValue::Null, |value| JsValue::Number(value as f64));
    message.insert("timestamp".into(), timestamp);
    Some(AgentMessage::Custom(message))
}

/// Project a record without normalizing missing fields or interpreting provider-native tags.
pub fn session_entry_to_context_messages(entry: &SessionEntry) -> Vec<AgentMessage> {
    message_from_context_entry(entry).into_iter().collect()
}

#[derive(Clone)]
pub(super) struct ContextMessage {
    pub(super) message: AgentMessage,
    pub(super) entry_id: Option<JsString>,
}

pub(super) fn project_context_message(entry: &SessionEntry) -> Option<ContextMessage> {
    Some(ContextMessage {
        message: message_from_context_entry(entry)?,
        entry_id: (entry.entry_type() == "message").then(|| entry.id().cloned()).flatten(),
    })
}

pub(super) fn collect_kept_entries<'a>(
    path: &[&'a SessionEntry],
    first_kept_entry_id: &JsString,
    compaction_index: usize,
) -> Vec<&'a SessionEntry> {
    let mut kept = Vec::new();
    let mut found_first = false;
    for entry in path.iter().take(compaction_index) {
        if entry.id() == Some(first_kept_entry_id) {
            found_first = true;
        }
        if found_first {
            kept.push(*entry);
        }
    }
    kept
}

pub(super) fn build_compacted_context_messages(
    path: &[&SessionEntry],
    compaction: &SessionEntry,
) -> Vec<ContextMessage> {
    let mut messages: Vec<_> = project_context_message(compaction).into_iter().collect();
    let compaction_index = path.iter().position(|entry| entry.id() == compaction.id()).unwrap_or(0);
    if let Some(first_kept) = compaction.object().get("firstKeptEntryId").and_then(JsValue::as_string) {
        let kept = collect_kept_entries(path, first_kept, compaction_index);
        messages.extend(kept.iter().filter_map(|entry| project_context_message(entry)));
    }
    for entry in path.iter().skip(compaction_index + 1) {
        messages.extend(project_context_message(entry));
    }
    messages
}

/// Build the active, compaction-aware session entry list.
pub fn build_context_entries(entries: &[SessionEntry], leaf: LeafSelection<'_>) -> Vec<SessionEntry> {
    context_entries_from_path(build_session_path(entries, leaf))
}

pub(super) fn context_entries_from_path(path: Vec<&SessionEntry>) -> Vec<SessionEntry> {
    context_entry_refs(path).into_iter().cloned().collect()
}

pub(crate) fn context_entry_refs(path: Vec<&SessionEntry>) -> Vec<&SessionEntry> {
    let Some(&compaction) = path.iter().rev().find(|entry| entry.entry_type() == "compaction") else {
        return path;
    };
    let Some(compaction_index) = path.iter().position(|entry| entry.id() == compaction.id()) else {
        return path;
    };

    let mut context_entries = vec![compaction];
    let first_kept = compaction
        .object()
        .get("firstKeptEntryId")
        .and_then(JsValue::as_string)
        .cloned();
    let mut found_first = false;
    for entry in path.iter().take(compaction_index) {
        if entry.id() == first_kept.as_ref() {
            found_first = true;
        }
        if found_first {
            context_entries.push(*entry);
        }
    }
    context_entries.extend_from_slice(&path[compaction_index + 1..]);
    context_entries
}

/// Build the resolved LLM context for a session.
pub fn build_session_context(entries: &[SessionEntry], leaf: LeafSelection<'_>) -> SessionContext {
    build_session_context_projection(&build_session_path(entries, leaf)).0
}

pub(super) fn build_session_context_projection(path: &[&SessionEntry]) -> (SessionContext, Vec<Option<JsString>>) {
    let (thinking_level, model) = context_settings(path);
    let compaction = path
        .iter()
        .rev()
        .find(|entry| entry.entry_type() == "compaction")
        .copied();
    let projected: Vec<_> = match compaction {
        Some(compaction) => build_compacted_context_messages(path, compaction),
        None => path.iter().filter_map(|entry| project_context_message(entry)).collect(),
    };
    let (messages, origins) = projected
        .into_iter()
        .map(|message| (message.message, message.entry_id))
        .unzip();
    (
        SessionContext {
            messages,
            thinking_level,
            model,
        },
        origins,
    )
}
