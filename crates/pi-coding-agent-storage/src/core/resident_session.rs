//! Resident discovery and fresh-file preparation.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::{
    NodeFsError, NodePathArgumentError, exists_sync, node_fs_error_record, node_path_argument_error,
};
use serde::Serialize;
use std::fmt;
use std::fs;

use super::runtime_process::is_pi_runtime_process_alive;
use super::session_control_db::ControlDbError;
use super::session_control_db::{
    RuntimeMailboxAddress, SessionMetadata, list_session_metadata, read_runtime_mailbox_listener,
    remove_session_metadata,
};
use super::session_manager::SessionInfo;
use crate::utils::paths::PathError;
use crate::utils::paths::{node_basename, node_dirname, node_join, node_resolve};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidentRole {
    Architect,
    Supervisor,
}

impl ResidentRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Architect => "architect",
            Self::Supervisor => "supervisor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedResidentSessionFile {
    pub session_dir: JsString,
    pub session_path: JsString,
}

#[derive(Debug)]
pub enum ResidentSessionError {
    PathArgument(NodePathArgumentError),
    Filesystem(NodeFsError),
    ControlDb(ControlDbError),
    Path(PathError),
}

impl ResidentSessionError {
    /// The thrown `Error.message`, keeping unmatched UTF-16 units.
    pub fn message(&self) -> JsString {
        match self {
            Self::PathArgument(error) => error.message.clone(),
            Self::Filesystem(error) => error.message.clone(),
            Self::ControlDb(error) => error.message().clone(),
            Self::Path(error) => error.message().clone(),
        }
    }
}

impl fmt::Display for ResidentSessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message()))
    }
}

impl std::error::Error for ResidentSessionError {}

impl From<ControlDbError> for ResidentSessionError {
    fn from(error: ControlDbError) -> Self {
        Self::ControlDb(error)
    }
}

/// `/(?:^|[\\/])name(?:[\\/]|$)/.test(path)`: some `/`- or `\\`-delimited segment equals `name`.
fn has_path_segment(path: &JsString, name: &str) -> bool {
    path.split('/')
        .flat_map(|part| part.split('\\').collect::<Vec<_>>())
        .any(|segment| segment == *name)
}

pub fn is_resident_session(session: &SessionInfo) -> bool {
    is_resident_session_identity(&session.id, &session.path)
}

/// Tests the same resident-session identity when no full session record is available.
pub fn is_resident_session_identity(session_id: &JsString, session_path: &JsString) -> bool {
    session_id == "supervisor"
        || session_id == "architect"
        || has_path_segment(session_path, "supervisor-sessions")
        || has_path_segment(session_path, "architect-sessions")
}

/// Select a resident file without creating its contents, preserving any live listener.
pub fn prepare_resident_session_file(
    agent_dir: &JsString,
    role: ResidentRole,
    control_db_path: &JsString,
) -> Result<PreparedResidentSessionFile, ResidentSessionError> {
    let session_dir = node_join(agent_dir.clone(), js_format!("{}-sessions", role.as_str()));
    if let Some(error) = node_path_argument_error(&session_dir) {
        return Err(ResidentSessionError::PathArgument(error));
    }
    fs::create_dir_all(encode_node_utf8(&session_dir))
        .map_err(|error| filesystem_error(&error, "mkdir", &session_dir))?;
    let canonical_file = js_format!("{}.jsonl", role.as_str());
    let suffix = JsString::from("_") + &canonical_file;
    let matching_files = matching_session_files(&session_dir, &canonical_file, &suffix)?;
    let live_session_path = find_live_resident_session_path(control_db_path, role, &session_dir)?;
    let retained_file = live_session_path
        .as_ref()
        .map(node_basename)
        .or_else(|| find_latest_suffixed_file(&matching_files, &suffix))
        .unwrap_or(canonical_file);
    remove_stale_resident_files(control_db_path, &session_dir, &matching_files, &retained_file)?;
    remove_missing_resident_metadata(control_db_path, role, live_session_path.as_ref())?;
    Ok(PreparedResidentSessionFile {
        session_path: node_join(session_dir.clone(), retained_file),
        session_dir,
    })
}

fn find_latest_suffixed_file(files: &[JsString], suffix: &JsString) -> Option<JsString> {
    files
        .iter()
        .filter(|file| file.ends_with(suffix.clone()))
        .max_by(|left, right| left.units().cmp(right.units()))
        .cloned()
}

/// Deletes every matching session file except `retained_file`, together with its metadata.
fn remove_stale_resident_files(
    control_db_path: &JsString,
    session_dir: &JsString,
    matching_files: &[JsString],
    retained_file: &JsString,
) -> Result<(), ResidentSessionError> {
    for file in matching_files.iter().filter(|file| *file != retained_file) {
        let stale_path = node_join(session_dir.clone(), file.clone());
        remove_session_metadata(control_db_path, &stale_path)?;
        let encoded = encode_node_utf8(&stale_path);
        let _copy = super::session_history::lock_and_remove_search_copy(std::path::Path::new(&encoded))
            .map_err(|error| filesystem_error(&error, "unlink", &stale_path))?;
        fs::remove_file(encoded).map_err(|error| filesystem_error(&error, "unlink", &stale_path))?;
    }
    Ok(())
}

fn remove_missing_resident_metadata(
    control_db_path: &JsString,
    role: ResidentRole,
    live_session_path: Option<&JsString>,
) -> Result<(), ResidentSessionError> {
    for metadata in list_session_metadata(control_db_path)? {
        if !is_resident_session_for_role(&metadata, role) || Some(&metadata.session_path) == live_session_path {
            continue;
        }
        // Node existsSync follows symlinks and returns false for stat failures.
        if !exists_sync(&metadata.session_path) {
            remove_session_metadata(control_db_path, &metadata.session_path)?;
        }
    }
    Ok(())
}

/// `readdirSync(..., { withFileTypes: true })` names decode lossily, in libuv byte order.
fn matching_session_files(
    session_dir: &JsString,
    canonical_file: &JsString,
    suffix: &JsString,
) -> Result<Vec<JsString>, ResidentSessionError> {
    let encoded_dir = encode_node_utf8(session_dir);
    let entries = fs::read_dir(&encoded_dir).map_err(|error| filesystem_error(&error, "scandir", session_dir))?;
    let mut entries = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| filesystem_error(&error, "scandir", session_dir))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let mut matching = Vec::new();
    for entry in entries {
        let name = JsString::from(entry.file_name().to_string_lossy().as_ref());
        let file_type = entry
            .file_type()
            .map_err(|error| filesystem_error(&error, "lstat", &node_join(session_dir.clone(), name.clone())))?;
        if file_type.is_file() && (name == *canonical_file || name.ends_with(suffix.clone())) {
            matching.push(name);
        }
    }
    Ok(matching)
}

fn find_live_resident_session_path(
    control_db_path: &JsString,
    role: ResidentRole,
    session_dir: &JsString,
) -> Result<Option<JsString>, ResidentSessionError> {
    let listener = read_runtime_mailbox_listener(
        control_db_path,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: role.as_str().into(),
        },
    )?;
    let Some(listener) = listener else {
        return Ok(None);
    };
    let Some(path) = listener.session_path.filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let alive = super::session_health::probe_listener_pid(
        listener.foreign_namespace,
        &listener.updated_at,
        listener.pid,
        is_pi_runtime_process_alive,
    );
    if !alive {
        return Ok(None);
    }
    resolve_resident_listener_path(session_dir, &JsString::from(path))
}

fn resolve_resident_listener_path(
    session_dir: &JsString,
    path: &JsString,
) -> Result<Option<JsString>, ResidentSessionError> {
    let session_path = resolve_path(path)?;
    if !session_path.ends_with(".jsonl") {
        return Ok(None);
    }
    let listener_dir = node_dirname(session_path.clone());
    if !exists_sync(&listener_dir) {
        return Ok(None);
    }
    let listener_real_dir = canonicalize_directory(&listener_dir)?;
    let session_real_dir = canonicalize_directory(session_dir)?;
    if listener_real_dir != session_real_dir {
        return Ok(None);
    }
    Ok(Some(node_join(session_dir.clone(), node_basename(&session_path))))
}

fn canonicalize_directory(path: &JsString) -> Result<std::path::PathBuf, ResidentSessionError> {
    fs::canonicalize(encode_node_utf8(path)).map_err(|error| filesystem_error(&error, "realpath", path))
}

fn is_resident_session_for_role(session: &SessionMetadata, role: ResidentRole) -> bool {
    session.id == *role.as_str() || has_path_segment(&session.session_path, &format!("{}-sessions", role.as_str()))
}

fn filesystem_error(error: &std::io::Error, syscall: &str, path: &JsString) -> ResidentSessionError {
    ResidentSessionError::Filesystem(node_fs_error_record(error, syscall, path))
}

/// `path.resolve`; a failing `process.cwd()` propagates.
fn resolve_path(path: &JsString) -> Result<JsString, ResidentSessionError> {
    node_resolve("", path.clone()).map_err(ResidentSessionError::Path)
}
