use super::*;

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
    let Some(mut current_entry) = current else {
        return Vec::new();
    };
    let mut path = Vec::new();
    let mut seen = HashMap::new();
    loop {
        path.push(current_entry);
        let Some(parent_id) = current_entry.parent_id().filter(|id| !id.is_empty()) else {
            break;
        };
        let Some(parent) = index.get(parent_id).copied() else {
            break;
        };
        if seen.insert(parent_id.to_owned(), ()).is_some() {
            break;
        }
        current_entry = parent;
    }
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
        let object = entry.object();
        if entry.entry_type() == "thinking_level_change" {
            if let Some(value) = object.get("thinkingLevel").and_then(JsValue::as_string) {
                thinking_level = value.clone();
            }
        } else if entry.entry_type() == "model_change" {
            model = context_model(&object, "modelId");
        } else if entry.entry_type() == "message"
            && let Some(message) = object.get("message").and_then(JsValue::as_object)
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

pub(super) fn context_projection_fields(
    entry_type: &JsString,
    object: &JsObject,
) -> Option<(&'static str, &'static [&'static str])> {
    let projection: (&str, &[&str]) = if entry_type == "custom_message" {
        ("custom", &["customType", "content", "display", "details"])
    } else if entry_type == "branch_summary" && object.get("summary").is_some_and(pi_js_compat::js_json::is_truthy) {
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
    let object = entry.object();
    let (role, fields) = context_projection_fields(&entry.entry_type(), &object)?;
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
        .map(|value| JsValue::Number(value as f64))
        .unwrap_or(JsValue::Null);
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
    let path = build_session_path(entries, leaf);
    let compaction = path.iter().rev().find(|entry| entry.entry_type() == "compaction");
    let Some(compaction) = compaction else {
        return path.into_iter().cloned().collect();
    };
    let Some(compaction_index) = path.iter().position(|entry| entry.id() == compaction.id()) else {
        return path.into_iter().cloned().collect();
    };

    let mut context_entries = vec![(*compaction).clone()];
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
            context_entries.push((*entry).clone());
        }
    }
    context_entries.extend(path.iter().skip(compaction_index + 1).map(|entry| (*entry).clone()));
    context_entries
}

/// Build the resolved LLM context for a session.
pub fn build_session_context(entries: &[SessionEntry], leaf: LeafSelection<'_>) -> SessionContext {
    build_session_context_projection(entries, leaf).0
}

pub(super) fn build_session_context_projection(
    entries: &[SessionEntry],
    leaf: LeafSelection<'_>,
) -> (SessionContext, Vec<Option<JsString>>) {
    let path = build_session_path(entries, leaf);
    let (thinking_level, model) = context_settings(&path);
    let compaction = path
        .iter()
        .rev()
        .find(|entry| entry.entry_type() == "compaction")
        .copied();
    let projected: Vec<_> = match compaction {
        Some(compaction) => build_compacted_context_messages(&path, compaction),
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
