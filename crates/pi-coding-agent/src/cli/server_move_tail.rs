//! Compaction-tail construction for large session transfers.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use pi_js_compat::node_fs::{node_file_write_error_record, node_fs_error};
use pi_js_compat::string::js_trim;

use crate::core::session_transcript::{
    create_session_transcript_read_stream, read_session_transcript_path, session_transcript_read_error,
};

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

fn scan_transcript_entries(path: &JsString, mut visit: impl FnMut(&str, JsObject)) -> Result<(), JsString> {
    let source = read_session_transcript_path(path);
    let reader = create_session_transcript_read_stream(&source).map_err(|error| error.message.clone())?;
    let mut reader = BufReader::new(reader);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        let size = reader
            .read_until(b'\n', &mut bytes)
            .map_err(|error| session_transcript_read_error(&source, error).message.clone())?;
        if size == 0 {
            return Ok(());
        }
        let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let decoded = String::from_utf8_lossy(line);
        let line = decoded.as_ref();
        if js_trim(line).is_empty() {
            continue;
        }
        if let Ok(value) = parse_lossless(line)
            && let Some(entry) = value.into_object()
        {
            visit(line, entry);
        }
    }
}

fn entry_has_type(entry: &JsObject, kind: &str) -> bool {
    entry
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|entry_type| entry_type == kind)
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
    scan_transcript_entries(path, |_, entry| {
        if entry_has_type(&entry, "session") {
            return;
        }
        let Some(id) = entry.get("id").and_then(JsValue::as_string).cloned() else {
            return;
        };
        let parent = entry.get("parentId").and_then(JsValue::as_string).cloned();
        parents.insert(id.clone(), parent);
        if entry_has_type(&entry, "compaction")
            && let Some(first) = entry.get("firstKeptEntryId").and_then(JsValue::as_string)
        {
            first_kept.insert(id.clone(), first.clone());
        }
        leaf = Some(id);
    })?;
    let branch = branch_to_leaf(&parents, leaf);
    let Some(compaction_index) = branch.iter().rposition(|id| first_kept.contains_key(id)) else {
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
    let mut content = String::new();
    scan_transcript_entries(path, |line, mut entry| {
        let id = entry.get("id").and_then(JsValue::as_string);
        if entry_has_type(&entry, "session") {
            append_line(&mut content, line);
            let root = root_entry(root_id.clone(), older_history);
            append_line(&mut content, &stringify_lossless(&root));
        } else if id == Some(&tail.first_entry_id) {
            entry.insert("parentId".into(), JsValue::String(root_id.clone()));
            append_line(&mut content, &stringify_lossless(&JsValue::Object(entry)));
        } else if id.is_some_and(|id| tail.entry_ids.contains(id)) {
            append_line(&mut content, line);
        }
    })?;
    if content.is_empty() {
        content.push('\n');
    }
    write_tail_file(output_path, &content)
}

fn append_line(content: &mut String, line: &str) {
    content.push_str(line);
    content.push('\n');
}

fn write_tail_file(path: &JsString, content: &str) -> Result<(), JsString> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(encode_node_utf8(path))
        .map_err(|error| node_fs_error(&error, "open", path))?;
    file.write_all(content.as_bytes())
        .map_err(|error| node_file_write_error_record(&error).message)
}
