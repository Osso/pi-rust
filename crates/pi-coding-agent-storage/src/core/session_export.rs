//! Export the complete active branch as linear JSONL.

use indexmap::IndexMap;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;

use indexmap::map::Entry;
use pi_coding_agent_base::utils::iso_time;
use pi_coding_agent_base::utils::paths::{PathError, PathInputOptions, is_same_existing_file, resolve_path};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, stringify_lossless};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::{exists_sync, node_fs_error_record, node_path_argument_error};

use super::session_manager::{
    FileEntry, SessionEntry, SessionHeader, SessionManager, SessionManagerError, load_entries_from_file,
};

fn native_error(error: NativeNodeError) -> SessionManagerError {
    SessionManagerError::from(Box::new(error))
}

fn path_error(error: PathError) -> SessionManagerError {
    match error.native_error() {
        Some(native) => native_error(native.clone()),
        None => SessionManagerError::new(error.message()),
    }
}

fn filesystem_error(error: &std::io::Error, syscall: &str, path: &JsString) -> SessionManagerError {
    native_error(node_fs_error_record(error, syscall, path).into())
}

fn invalid_path(path: &JsString) -> Option<SessionManagerError> {
    node_path_argument_error(path).map(|error| {
        native_error(NativeNodeError::from_node_constructor(
            pi_js_compat::node_error::NativeErrorClass::TypeError,
            error.code,
            error.message,
        ))
    })
}

/// Every persisted entry in file order, then in-memory entries not on disk yet (persisted
/// duplicates win). Unlike `get_entries`, this includes ancestors omitted from a reopened
/// compacted session's loaded slice.
pub fn read_session_entries(session: &SessionManager) -> Result<IndexMap<JsString, SessionEntry>, SessionManagerError> {
    let mut by_id = IndexMap::<JsString, SessionEntry>::new();
    if let Some(path) = session.get_session_file().filter(|path| !path.is_empty())
        && exists_sync(path)
    {
        for entry in load_entries_from_file(path)? {
            if let FileEntry::Entry(entry) = entry
                && let Some(id) = entry.id().cloned()
            {
                by_id.insert(id, entry);
            }
        }
    }
    for entry in session.get_entries() {
        if let Some(id) = entry.id().cloned()
            && let Entry::Vacant(slot) = by_id.entry(id)
        {
            slot.insert(entry);
        }
    }
    Ok(by_id)
}

fn read_full_branch(session: &SessionManager) -> Result<Vec<SessionEntry>, SessionManagerError> {
    let by_id = read_session_entries(session)?;
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    let mut next_id = session.get_leaf_id().cloned().unwrap_or_default();
    while let Some(entry) = by_id.get(&next_id).cloned() {
        let id = entry.id().cloned().unwrap_or_default();
        if !seen.insert(id.clone()) {
            return Err(SessionManagerError::new(js_format!(
                "Session branch has a parent cycle at entry {}",
                id
            )));
        }
        next_id = entry.parent_id().cloned().unwrap_or_default();
        branch.push(entry);
    }
    branch.reverse();
    Ok(branch)
}

fn ensure_export_directory(path: &JsString) -> Result<(), SessionManagerError> {
    if exists_sync(path) {
        return Ok(());
    }
    if let Some(error) = invalid_path(path) {
        return Err(error);
    }
    std::fs::create_dir_all(encode_node_utf8(path)).map_err(|error| filesystem_error(&error, "mkdir", path))
}

fn write_export_file(path: &JsString, contents: &str) -> Result<(), SessionManagerError> {
    if let Some(error) = invalid_path(path) {
        return Err(error);
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(encode_node_utf8(path))
        .map_err(|error| filesystem_error(&error, "open", path))?;
    file.write_all(contents.as_bytes())
        .map_err(|error| filesystem_error(&error, "write", path))
}

/// Resolves the output against the session cwd (default `session-<timestamp>.jsonl`) and refuses
/// the session file itself, which the export would truncate to the active branch.
fn export_file_path(session: &SessionManager, output_path: Option<&JsString>) -> Result<JsString, SessionManagerError> {
    let requested = output_path.cloned().unwrap_or_else(|| {
        let timestamp = iso_time::now_iso_string().replace([':', '.'], "-");
        JsString::from(format!("session-{timestamp}.jsonl"))
    });
    let file_path =
        resolve_path(requested, session.get_cwd().clone(), &PathInputOptions::default()).map_err(path_error)?;
    if let Some(session_file) = session.get_session_file()
        && is_same_existing_file(&file_path, session_file)
    {
        return Err(SessionManagerError::new(js_format!(
            "Cannot export to the session file itself: {}",
            file_path
        )));
    }
    Ok(file_path)
}

/// Write a fresh header and the complete active branch with linear parent IDs.
pub fn export_session_to_jsonl(
    session: &SessionManager,
    output_path: Option<&JsString>,
) -> Result<JsString, SessionManagerError> {
    let file_path = export_file_path(session, output_path)?;
    let directory = pi_coding_agent_base::utils::paths::node_dirname(&file_path);
    ensure_export_directory(&directory)?;

    let header = SessionHeader::new(
        session.get_session_id().clone(),
        iso_time::now_iso_string().into(),
        Some(session.get_cwd().clone()),
        None,
    );
    let mut lines = vec![stringify_lossless(&JsValue::Object(header.fields))];
    let mut parent_id = None;
    for entry in read_full_branch(session)? {
        let mut value =
            pi_js_compat::js_json::to_value(&entry).map_err(|error| SessionManagerError::new(error.to_string()))?;
        if let JsValue::Object(object) = &mut value {
            object.insert(
                "parentId".into(),
                parent_id.clone().map_or(JsValue::Null, JsValue::String),
            );
        }
        parent_id = entry.id().cloned();
        lines.push(stringify_lossless(&value));
    }
    write_export_file(&file_path, &format!("{}\n", lines.join("\n")))?;
    Ok(file_path)
}
