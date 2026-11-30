//! Session-ID lookup and stored model metadata for `attach_session_agent`.

use pi_js_compat::js_json::JsValueParts;
use std::fs::{self, DirEntry, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_json::{self, JsString, JsValue};

use crate::core::extensions::types::HandlerError;
use crate::core::multi_agent_store::AgentModel;
use crate::core::session_control_db::{SessionMetadata, list_active_session_metadata, read_session_metadata};
use crate::core::session_manager::SessionInfo;

const SESSION_FILE_SUFFIX: &str = ".jsonl";

#[derive(Clone)]
pub(super) struct AttachSessionInfo {
    pub id: JsString,
    pub cwd: JsString,
    pub name: Option<JsString>,
    pub path: JsString,
}

impl From<SessionInfo> for AttachSessionInfo {
    fn from(session: SessionInfo) -> Self {
        Self {
            id: session.id,
            cwd: session.cwd,
            name: session.name,
            path: session.path,
        }
    }
}

pub(super) fn find_attach_sessions_by_id(
    session_id: &JsString,
    custom_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<Vec<AttachSessionInfo>, HandlerError> {
    let mut sessions = read_matching_session_metadata(session_id, control_db_path)?;
    for directory in list_candidate_session_directories(custom_dir)? {
        append_matching_directory_sessions(&directory, session_id, &mut sessions)?;
    }
    Ok(sessions.into_values().collect())
}

fn read_matching_session_metadata(
    session_id: &JsString,
    control_db_path: Option<&JsString>,
) -> Result<IndexMap<JsString, AttachSessionInfo>, HandlerError> {
    let mut sessions = IndexMap::new();
    let Some(control_db_path) = control_db_path else {
        return Ok(sessions);
    };
    let metadata = list_active_session_metadata(control_db_path).map_err(|error| HandlerError::new(error.message()))?;
    for session in metadata {
        if !session.id.starts_with(session_id) {
            continue;
        }
        if !session_transcript_exists(&session.session_path) {
            continue;
        }
        let session = attach_session_info_from_metadata(session);
        sessions.insert(session.path.clone(), session);
    }
    Ok(sessions)
}

fn session_transcript_exists(session_path: &JsString) -> bool {
    Path::new(&js_json::encode_node_utf8(session_path)).exists()
}

fn list_candidate_session_directories(custom_dir: Option<&JsString>) -> Result<Vec<JsString>, HandlerError> {
    let sessions_root = crate::config::get_sessions_dir().map_err(|error| HandlerError::new(error.to_string()))?;
    let mut directories = read_directory(&sessions_root)?
        .into_iter()
        .filter_map(|entry| match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => Some(Ok(path_as_js_string(&entry.path()))),
            Ok(_) => None,
            Err(error) => {
                let path = path_as_js_string(&entry.path());
                Some(Err(node_fs_error(&path, "lstat", error)))
            }
        })
        .collect::<Result<IndexSet<_>, _>>()?;
    if let Some(custom_dir) = custom_dir {
        directories.insert(custom_dir.clone());
    }
    Ok(directories.into_iter().collect())
}

pub(super) fn read_stored_session_model(
    control_db_path: Option<&JsString>,
    session_path: &JsString,
) -> Result<Option<AgentModel>, HandlerError> {
    let Some(control_db_path) = control_db_path else {
        return Ok(None);
    };
    let metadata =
        read_session_metadata(control_db_path, session_path).map_err(|error| HandlerError::new(error.message()))?;
    Ok(metadata.as_ref().and_then(stored_session_model))
}

fn append_matching_directory_sessions(
    directory: &JsString,
    session_id: &JsString,
    sessions: &mut IndexMap<JsString, AttachSessionInfo>,
) -> Result<(), HandlerError> {
    for entry in read_directory(directory)? {
        if !is_regular_file(&entry)? {
            continue;
        }
        let filename = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
        if !filename_matches_session_id(&filename, session_id) {
            continue;
        }
        let path = entry.path();
        let session_path = path_as_js_string(&path);
        if sessions.contains_key(&session_path) {
            continue;
        }
        let Some(mut session) = read_session_header(&path, session_path.clone())? else {
            continue;
        };
        if session.id.starts_with(session_id) {
            session.path = session_path.clone();
            sessions.insert(session_path, session);
        }
    }
    Ok(())
}

fn read_directory(path: &JsString) -> Result<Vec<DirEntry>, HandlerError> {
    let filesystem_path = PathBuf::from(js_json::encode_node_utf8(path));
    let entries = match fs::read_dir(&filesystem_path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(node_fs_error(path, "scandir", error)),
    };
    entries
        .map(|entry| entry.map_err(|error| node_fs_error(path, "readdir", error)))
        .collect()
}

fn is_regular_file(entry: &DirEntry) -> Result<bool, HandlerError> {
    let path = path_as_js_string(&entry.path());
    entry
        .file_type()
        .map(|file_type| file_type.is_file())
        .map_err(|error| node_fs_error(&path, "lstat", error))
}

fn filename_matches_session_id(filename: &JsString, session_id: &JsString) -> bool {
    let Ok(filename_text) = filename.to_utf8() else {
        return false;
    };
    if !filename_text.ends_with(SESSION_FILE_SUFFIX) {
        return false;
    }
    let units = filename.units();
    let id_end = units.len().saturating_sub(SESSION_FILE_SUFFIX.len());
    let Some(separator) = units.iter().position(|unit| *unit == u16::from(b'_')) else {
        return false;
    };
    units
        .get(separator.saturating_add(1)..id_end)
        .is_some_and(|candidate| candidate.starts_with(session_id.units()))
}

fn read_session_header(path: &Path, session_path: JsString) -> Result<Option<AttachSessionInfo>, HandlerError> {
    let file = File::open(path).map_err(|error| node_fs_error(&session_path, "open", error))?;
    let mut line = Vec::new();
    BufReader::new(file)
        .read_until(b'\n', &mut line)
        .map_err(|error| node_fs_error(&session_path, "read", error))?;
    if line.is_empty() {
        return Ok(None);
    }
    let decoded = String::from_utf8_lossy(&line);
    let Ok(JsValueParts::Object(header)) = js_json::parse_lossless(decoded.as_ref()).map(JsValue::into_parts) else {
        return Ok(None);
    };
    let Some(entry_type) = header.get(&JsString::from("type")).and_then(JsValue::as_string) else {
        return Ok(None);
    };
    if entry_type != "session" {
        return Ok(None);
    }
    let Some(id) = header.get(&JsString::from("id")).and_then(JsValue::as_string) else {
        return Ok(None);
    };
    let Some(cwd) = header.get(&JsString::from("cwd")).and_then(JsValue::as_string) else {
        return Ok(None);
    };
    Ok(Some(AttachSessionInfo {
        id: id.clone(),
        cwd: cwd.clone(),
        name: None,
        path: session_path,
    }))
}

fn attach_session_info_from_metadata(metadata: SessionMetadata) -> AttachSessionInfo {
    AttachSessionInfo {
        id: metadata.id,
        cwd: metadata.cwd,
        name: metadata.name.filter(|name| !name.is_empty()).or(metadata.subagent_name),
        path: metadata.session_path,
    }
}

fn stored_session_model(metadata: &SessionMetadata) -> Option<AgentModel> {
    let provider_id = metadata.model_provider.as_ref().filter(|value| !value.is_empty())?;
    let model_id = metadata.model_id.as_ref().filter(|value| !value.is_empty())?;
    Some(AgentModel {
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
        thinking_level: metadata
            .thinking_level
            .as_ref()
            .filter(|value| !value.is_empty())
            .cloned(),
    })
}

fn path_as_js_string(path: &Path) -> JsString {
    pi_js_compat::node_fs::decode_node_path(path.as_os_str())
}

fn node_fs_error(path: &JsString, syscall: &str, error: std::io::Error) -> HandlerError {
    HandlerError::new(pi_js_compat::node_fs::node_fs_error(&error, syscall, path))
}
