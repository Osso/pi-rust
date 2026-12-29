//! The sub-agent sessions and background job directories that belong to a deleted session.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use crate::config::get_agent_dir;
use crate::core::detached_job_cleanup::artifact_session_name;
use crate::core::session_archive_storage::ARCHIVED_SESSION_SUFFIX;
use crate::core::session_control_db::{ControlDbError, list_descendant_session_paths, read_session_metadata};
use crate::core::session_manager::read_session_header;
use crate::core::tools::node_fs::node_fs_error;
use crate::utils::paths::{node_basename, node_dirname, node_join};

/// Directory name prefix of the transcripts that a project move transfers.
pub const MOVED_HISTORY_PREFIX: &str = ".pi-move-";

/// Sub-agent sessions below `path`. A project move transfers transcripts without control rows,
/// so in a moved history the transcript headers also name the parents.
pub(super) fn list_descendants(db: &JsString, path: &JsString) -> Result<Vec<JsString>, ControlDbError> {
    let mut descendants = list_descendant_session_paths(db, path)?;
    let recorded: HashSet<JsString> = descendants.iter().cloned().collect();
    let moved = list_moved_descendants(db, path)?;
    descendants.extend(moved.into_iter().filter(|session| !recorded.contains(session)));
    Ok(descendants)
}

fn list_moved_descendants(db: &JsString, path: &JsString) -> Result<Vec<JsString>, ControlDbError> {
    let directory = node_dirname(path);
    if !node_basename(&directory).starts_with(MOVED_HISTORY_PREFIX) {
        return Ok(Vec::new());
    }
    let mut children = read_children_by_parent(&directory)
        .map_err(|error| ControlDbError::new(node_fs_error(&error, "scandir", &directory)))?;
    let mut descendants = Vec::new();
    let mut parents = vec![plain_path(path)];
    while let Some(parent) = parents.pop() {
        for child in children.remove(&parent).unwrap_or_default() {
            // A fork also names its source session as parent, but it has its own control row.
            let is_fork = read_session_metadata(db, &child)?.is_some_and(|row| row.is_subagent != Some(true));
            if !is_fork {
                parents.push(plain_path(&child));
                descendants.push(child);
            }
        }
    }
    Ok(descendants)
}

fn read_children_by_parent(directory: &JsString) -> io::Result<HashMap<JsString, Vec<JsString>>> {
    let mut children: HashMap<JsString, Vec<JsString>> = HashMap::new();
    for entry in fs::read_dir(encode_node_utf8(directory))? {
        let name = JsString::from(entry?.file_name().to_string_lossy().as_ref());
        if !plain_path(&name).ends_with(".jsonl") {
            continue;
        }
        let transcript = node_join(directory, name);
        let header = read_session_header(&transcript);
        if let Some(parent) = header.as_ref().and_then(|header| header.parent_session()) {
            children.entry(plain_path(parent)).or_default().push(transcript);
        }
    }
    Ok(children)
}

fn plain_path(path: &JsString) -> JsString {
    path.strip_suffix(ARCHIVED_SESSION_SUFFIX)
        .unwrap_or_else(|| path.clone())
}

/// The files that clients sent with messages of this session.
pub fn attachment_directory(transcript: &JsString) -> JsString {
    node_join(
        node_join(node_dirname(transcript), "attachments"),
        artifact_session_name(transcript),
    )
}

/// Removes the client files and the background job output of each deleted transcript: Pyrun stores
/// its output beside the transcript, Bash stores it in the agent directory.
pub(super) fn remove_artifact_directories(deleted: &[JsString]) -> Result<(), JsString> {
    let agent_dir = get_agent_dir().map_err(|error| error.message().clone())?;
    for transcript in deleted {
        remove_directory(&attachment_directory(transcript))?;
        let session_name = artifact_session_name(transcript);
        for root in [node_dirname(transcript), agent_dir.clone()] {
            remove_directory(&node_join(node_join(root, "detached-jobs"), &session_name))?;
        }
    }
    Ok(())
}

fn remove_directory(directory: &JsString) -> Result<(), JsString> {
    match fs::remove_dir_all(encode_node_utf8(directory)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(js_format!(
            "Cannot delete the files of the session: {}",
            node_fs_error(&error, "rm", directory)
        )),
        _ => Ok(()),
    }
}
