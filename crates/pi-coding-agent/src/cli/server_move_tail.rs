//! Compaction-tail construction for large session transfers.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Write};

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};

use crate::core::session_transcript::create_session_transcript_read_stream;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionTail {
    pub entry_ids: HashSet<JsString>,
    pub first_entry_id: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OlderHistory {
    pub host_id: JsString,
    pub session_id: JsString,
    pub session_path: JsString,
}

struct TranscriptEntry {
    line: String,
    entry: JsObject,
}

fn transcript_entries(path: &JsString) -> Result<Vec<TranscriptEntry>, JsString> {
    let mut reader = create_session_transcript_read_stream(path.clone()).map_err(|error| error.message.clone())?;
    let mut text = String::new();
    reader
        .read_to_string(&mut text)
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let entry = parse_lossless(line).ok()?.into_object()?;
            Some(TranscriptEntry {
                line: line.to_owned(),
                entry,
            })
        })
        .collect())
}

fn branch_to_leaf(parents: &IndexMap<JsString, Option<JsString>>, leaf: Option<JsString>) -> Vec<JsString> {
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    let mut current = leaf;
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            break;
        }
        current = parents.get(&id).cloned().flatten();
        branch.push(id);
    }
    branch.reverse();
    branch
}

/// Finds the latest compaction on the current parent chain and the entries it needs to load.
pub fn find_compaction_tail(path: &JsString) -> Result<Option<CompactionTail>, JsString> {
    let mut parents = IndexMap::new();
    let mut first_kept = HashMap::new();
    let mut leaf = None;
    for item in transcript_entries(path)? {
        if item.entry.get("type").and_then(JsValue::as_string) == Some(&JsString::from("session")) {
            continue;
        }
        let Some(id) = item.entry.get("id").and_then(JsValue::as_string).cloned() else {
            continue;
        };
        let parent = item.entry.get("parentId").and_then(JsValue::as_string).cloned();
        parents.insert(id.clone(), parent);
        if item.entry.get("type").and_then(JsValue::as_string) == Some(&JsString::from("compaction"))
            && let Some(first) = item.entry.get("firstKeptEntryId").and_then(JsValue::as_string)
        {
            first_kept.insert(id.clone(), first.clone());
        }
        leaf = Some(id);
    }
    let branch = branch_to_leaf(&parents, leaf);
    let compaction_index = branch
        .iter()
        .enumerate()
        .filter(|(_, id)| first_kept.contains_key(*id))
        .map(|(index, _)| index)
        .next_back();
    let Some(compaction_index) = compaction_index else {
        return Ok(None);
    };
    let compaction_id = &branch[compaction_index];
    let kept_index = first_kept
        .get(compaction_id)
        .and_then(|first| branch.iter().position(|id| id == first));
    let start = kept_index
        .filter(|index| *index < compaction_index)
        .unwrap_or(compaction_index);
    let first_entry_id = branch.get(start).cloned().unwrap_or_else(|| compaction_id.clone());
    Ok(Some(CompactionTail {
        entry_ids: branch[start..].iter().cloned().collect(),
        first_entry_id,
    }))
}

fn new_root_id(tail: &CompactionTail) -> Result<JsString, JsString> {
    loop {
        let uuid = pi_ai::utils::random_uuid::random_uuid().map_err(|error| JsString::from(error.to_string()))?;
        let id: JsString = uuid.chars().take(8).collect::<String>().into();
        if !tail.entry_ids.contains(&id) {
            return Ok(id);
        }
    }
}

fn root_entry(id: JsString, older_history: &OlderHistory) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("custom".into())),
        ("id", JsValue::String(id)),
        ("parentId", JsValue::Null),
        (
            "timestamp",
            JsValue::String(crate::utils::iso_time::now_iso_string().into()),
        ),
        ("customType", JsValue::String("older_history".into())),
        (
            "data",
            JsValue::object([
                ("hostId", JsValue::String(older_history.host_id.clone())),
                ("sessionId", JsValue::String(older_history.session_id.clone())),
                ("sessionPath", JsValue::String(older_history.session_path.clone())),
            ]),
        ),
    ])
}

/// Writes a new transcript with the old header, an `older_history` root, and the current compacted branch.
pub fn write_compaction_tail(
    path: &JsString,
    tail: &CompactionTail,
    older_history: &OlderHistory,
    output_path: &JsString,
) -> Result<(), JsString> {
    let root_id = new_root_id(tail)?;
    let root_line = stringify_lossless(&root_entry(root_id.clone(), older_history));
    let mut lines = Vec::new();
    for item in transcript_entries(path)? {
        if item.entry.get("type").and_then(JsValue::as_string) == Some(&JsString::from("session")) {
            lines.push(item.line);
            lines.push(root_line.clone());
            continue;
        }
        let id = item.entry.get("id").and_then(JsValue::as_string);
        if id == Some(&tail.first_entry_id) {
            let mut entry = item.entry;
            entry.insert("parentId".into(), JsValue::String(root_id.clone()));
            lines.push(stringify_lossless(&JsValue::Object(entry)));
        } else if id.is_some_and(|id| tail.entry_ids.contains(id)) {
            lines.push(item.line);
        }
    }
    let content = format!("{}\n", lines.join("\n"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(pi_js_compat::js_json::encode_node_utf8(output_path))
        .map_err(|error| JsString::from(error.to_string()))?;
    file.write_all(content.as_bytes())
        .map_err(|error| JsString::from(error.to_string()))
}
