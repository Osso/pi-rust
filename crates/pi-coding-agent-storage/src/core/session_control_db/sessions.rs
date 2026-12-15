//! Session metadata, names, prompt history, and last-message storage.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{ControlDbError, with_control_db, with_immediate_transaction};
use crate::core::permissions::presets::SandboxProfileName;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};

mod capability;
mod messages;
mod metadata_reads;
mod metadata_writes;
mod names;
mod session_paths;
pub use capability::{
    SessionCapability, SessionCapabilityRow, SessionComputerUse, SessionLocalNetwork, list_session_capability,
    list_session_computer_use, list_session_local_network, move_project_capability, move_project_computer_use,
    move_project_local_network, read_session_capability, read_session_computer_use, read_session_local_network,
    write_project_capability, write_project_computer_use, write_project_local_network, write_session_capability,
    write_session_computer_use, write_session_local_network,
};
pub use messages::{
    read_last_message, read_or_migrate_prompt_history, read_prompt_history, record_prompt_history_entry,
    write_last_message,
};
pub(crate) use metadata_reads::list_session_metadata_paths;
pub use metadata_reads::{
    find_active_session_metadata_by_id, find_active_session_metadata_by_name, is_session_root_indexed,
    list_active_main_session_ids, list_active_main_session_metadata, list_active_session_metadata,
    list_active_session_metadata_by_id, list_archived_session_metadata, list_empty_main_session_candidates,
    list_resume_session_metadata, list_resume_session_metadata_read_only, list_session_metadata,
    mark_session_root_indexed, read_session_metadata,
};
pub use metadata_writes::{
    clear_session_sandbox_profile, read_session_goal, read_session_network_disabled, read_session_sandbox_profile,
    write_claimed_session_metadata, write_session_goal, write_session_metadata, write_session_metadata_batch,
    write_session_model, write_session_network_disabled, write_session_sandbox_profile, write_session_thinking_level,
};
pub use names::{read_session_name_state, write_session_name};
pub use session_paths::{
    list_descendant_session_paths, list_subagent_session_paths, relocate_and_archive_session,
    relocate_and_unarchive_session, relocate_session_control_data, remove_deleted_sessions_control_data,
    remove_empty_sessions_control_data, remove_session_metadata, remove_sessions_metadata,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastControlMessage {
    pub role: String,
    pub content: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNameState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
    pub has_stored_value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNameWriteResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
    pub has_stored_value: bool,
    pub written: bool,
    pub revision: Option<i64>,
}

/// `normalizeSessionName`: collapse CR/LF runs, JS-trim, and treat empty as unset.
pub fn normalize_session_name(name: Option<&JsString>) -> Option<JsString> {
    let mut normalized = JsString::default();
    let mut line_break_run = false;
    for unit in name?.units() {
        if *unit == u16::from(b'\r') || *unit == u16::from(b'\n') {
            line_break_run = true;
            continue;
        }
        if line_break_run {
            normalized.push_unit(u16::from(b' '));
            line_break_run = false;
        }
        normalized.push_unit(*unit);
    }
    let trimmed = normalized.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetadata {
    pub session_path: JsString,
    pub id: JsString,
    pub cwd: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_path: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_json: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subagent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent_name: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    pub created_at: String,
    pub modified_at: String,
    pub message_count: i64,
    pub first_message: JsString,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WritableSessionMetadata {
    pub session_path: JsString,
    pub id: JsString,
    pub cwd: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_path: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subagent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent_name: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    pub created_at: JsString,
    pub modified_at: JsString,
    pub message_count: i64,
    pub first_message: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeSessionMetadataOptions {
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_path_prefix: Option<JsString>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptyMainSessionCandidate {
    pub id: JsString,
    pub session_path: JsString,
}

/// `archiveSession`.
pub fn archive_session(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        let now = crate::utils::iso_time::now_iso_string();
        db.execute(
            "UPDATE session_metadata SET archived_at = ?, updated_at = ? WHERE session_path = ?",
            params![now, now, session_path],
        )?;
        Ok(())
    })
}

/// `unarchiveSession`.
pub fn unarchive_session(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "UPDATE session_metadata SET archived_at = NULL, updated_at = ? WHERE session_path = ?",
            params![crate::utils::iso_time::now_iso_string(), session_path],
        )?;
        Ok(())
    })
}

/// `archiveSessionsOlderThan`; `cutoff_iso` is the already-formatted cutoff timestamp.
pub fn archive_sessions_older_than(
    control_db_path: impl Into<JsString>,
    cutoff_iso: &str,
) -> Result<Vec<JsString>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(
            "SELECT session_path, modified_at FROM session_metadata
             WHERE archived_at IS NULL AND is_subagent = 0 AND tool_session = 0 AND modified_at < ?",
        )?;
        let mut rows = statement
            .query_map(params![cutoff_iso], |row| {
                Ok((row.get::<_, JsString>(0)?, row.get::<_, JsString>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
        Ok(rows.into_iter().map(|(session_path, _)| session_path).collect())
    })
}
