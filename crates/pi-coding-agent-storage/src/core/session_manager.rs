//! Port of `packages/coding-agent/src/core/session-manager.ts`.
//!
//! Sessions are append-only trees stored as JSONL. Control-db metadata
//! (`setMetadataControlDbPath`, goal/model/sandbox accessors and
//! metadata-backed listing) is persisted through `session_control_db`.

use pi_agent_core::agent::AgentMessageIdentity;
use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::node_fs::exists_sync;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex, MutexGuard};

use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::messages::CustomMessageContent;
use pi_agent_core::uuidv7;
use pi_ai::types::{ProviderNativeContext, TextOrImageContent, UserContent};
use pi_ai::utils::random_uuid::random_uuid;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{get_agent_dir, get_sessions_dir, get_user_state_root};
use crate::core::permissions::presets::SandboxProfileName;
use crate::core::resident_session::is_resident_session;
use crate::core::session_control_db::{
    ResumeSessionMetadataOptions, SessionMetadata, SessionNameWriteResult, WritableSessionMetadata,
    clear_session_sandbox_profile, get_control_db_path, is_session_root_indexed, list_resume_session_metadata,
    list_session_metadata_paths, mark_session_root_indexed, normalize_session_name, read_session_computer_use,
    read_session_goal, read_session_metadata, read_session_name_state, read_session_network_disabled,
    read_session_sandbox_profile, write_claimed_session_metadata, write_session_goal, write_session_metadata,
    write_session_model, write_session_name, write_session_network_disabled, write_session_sandbox_profile,
    write_session_thinking_level,
};
use crate::core::session_tool_output::serialize_session_entry_for_persistence;
use crate::core::session_transcript::{create_session_transcript_read_stream, read_session_transcript_path};
use crate::utils::iso_time;
use crate::utils::paths::{
    PathInputOptions, node_basename, node_dirname, node_is_absolute, node_join, normalize_path, process_cwd,
    resolve_path,
};

/// Current persisted session schema version.
pub const CURRENT_SESSION_VERSION: f64 = 3.0;
const SESSION_READ_BUFFER_SIZE: usize = 1024 * 1024;
const HEADER_READ_BUFFER_SIZE: usize = 4096;
const TRAILING_LINE_SCAN_BYTES: usize = 64 * 1024;

/// Failure raised by session loading, mutation and persistence.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionManagerError {
    name: &'static str,
    message: JsString,
    config: Option<Box<crate::config::ConfigError>>,
    control_db: Option<Box<crate::core::sqlite::ControlDbError>>,
    native: Option<Box<pi_js_compat::node_error::NativeNodeError>>,
    callback: Option<Box<pi_js_compat::callback_error::CallbackError>>,
}

impl SessionManagerError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            name: "Error",
            message: message.into(),
            config: None,
            control_db: None,
            native: None,
            callback: None,
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn message(&self) -> &JsString {
        &self.message
    }
    pub(crate) fn config_error(&self) -> Option<&crate::config::ConfigError> {
        self.config.as_deref()
    }

    pub fn native_error(&self) -> Option<&pi_js_compat::node_error::NativeNodeError> {
        self.native
            .as_deref()
            .or_else(|| match self.callback.as_ref()?.rejection.as_deref()? {
                pi_js_compat::abort::AbortReason::Error(error)
                | pi_js_compat::abort::AbortReason::DomException(error) => Some(error),
                pi_js_compat::abort::AbortReason::Value(_) => None,
            })
            .or_else(|| {
                self.control_db
                    .as_deref()
                    .and_then(crate::core::sqlite::ControlDbError::native_error)
            })
            .or_else(|| self.config_error().and_then(crate::config::ConfigError::native_error))
    }

    pub fn raise_uncaught(self) -> ! {
        if let Some(callback) = &self.callback {
            pi_js_compat::callback_error::throw_callback_uncaught(callback.as_ref().clone());
        }
        if let Some(native) = self.native_error() {
            crate::utils::uncaught::throw_native_uncaught(native.clone());
        }
        match self.config {
            Some(error) => error.raise_uncaught(),
            None => crate::utils::uncaught::throw_uncaught(self.name, self.message),
        }
    }
}

impl From<SessionManagerError> for pi_ai::request::CallbackError {
    fn from(error: SessionManagerError) -> Self {
        Self::from_error(error.message().clone(), error)
    }
}

impl std::fmt::Display for SessionManagerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for SessionManagerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.callback
            .as_deref()
            .map(|error| error as &dyn std::error::Error)
            .or_else(|| self.native.as_deref().map(|error| error as &dyn std::error::Error))
            .or_else(|| self.control_db.as_deref().map(|error| error as &dyn std::error::Error))
            .or_else(|| self.config_error().map(|error| error as &dyn std::error::Error))
    }
}
impl From<pi_js_compat::callback_error::CallbackError> for SessionManagerError {
    fn from(error: pi_js_compat::callback_error::CallbackError) -> Self {
        let mut result = Self::new(error.message.clone());
        result.callback = Some(Box::new(error));
        result
    }
}

impl From<Box<pi_js_compat::node_error::NativeNodeError>> for SessionManagerError {
    fn from(error: Box<pi_js_compat::node_error::NativeNodeError>) -> Self {
        Self {
            name: error.constructor_class().name(),
            message: error.message.clone(),
            config: None,
            control_db: None,
            native: Some(error),
            callback: None,
        }
    }
}

impl From<crate::config::ConfigError> for SessionManagerError {
    fn from(error: crate::config::ConfigError) -> Self {
        Self {
            name: error.label(),
            message: error.message().clone(),
            config: Some(Box::new(error)),
            control_db: None,
            native: None,
            callback: None,
        }
    }
}

impl From<pi_js_compat::date::InvalidTimeValue> for SessionManagerError {
    fn from(cause: pi_js_compat::date::InvalidTimeValue) -> Self {
        Self {
            name: cause.name(),
            message: cause.to_string().into(),
            config: None,
            control_db: None,
            native: None,
            callback: None,
        }
    }
}

fn filesystem_error(cause: &std::io::Error, syscall: &str, path: &JsString) -> SessionManagerError {
    let record = pi_js_compat::node_fs::node_fs_error_record(cause, syscall, path);
    Box::new(pi_js_compat::node_error::NativeNodeError::from(record)).into()
}

fn copy_session_file_exclusive(source: &JsString, destination: &JsString) -> Result<(), SessionManagerError> {
    let copy_error = |cause: std::io::Error| {
        let record = pi_js_compat::node_fs::node_fs_error_record(&cause, "copyfile", source);
        let mut native = pi_js_compat::node_error::NativeNodeError::from(record);
        native.message = pi_js_compat::node_fs::node_fs_dest_error(&cause, "copyfile", source, destination);
        let dest = JsValue::String(encode_node_utf8(destination).into());
        SessionManagerError::from(Box::new(native.with_property("dest", dest)))
    };
    let permissions = fs::metadata(encode_node_utf8(source))
        .map_err(copy_error)?
        .permissions();
    let content = fs::read(encode_node_utf8(source)).map_err(copy_error)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(encode_node_utf8(destination))
        .map_err(copy_error)?;
    file.write_all(&content).map_err(copy_error)?;
    file.set_permissions(permissions).map_err(copy_error)
}

fn format_session_error(cause: impl std::fmt::Display) -> SessionManagerError {
    error(cause.to_string())
}

pub(super) fn control_db_error(cause: crate::core::sqlite::ControlDbError) -> SessionManagerError {
    SessionManagerError {
        name: cause
            .native_error()
            .map_or("Error", |error| error.constructor_class().name()),
        message: cause.message().clone(),
        config: None,
        control_db: Some(Box::new(cause)),
        native: None,
        callback: None,
    }
}

fn assert_unarchived_session_file(path: &JsString) -> Result<(), SessionManagerError> {
    if path.ends_with(".zst") {
        return Err(error(
            JsString::from("Archived session requires a control database restore before opening: ") + path,
        ));
    }
    Ok(())
}

fn error(message: impl Into<JsString>) -> SessionManagerError {
    SessionManagerError::new(message)
}

/// Opaque provider/model/thinking tags stay scalar under the approved metadata gap;
/// unpaired surrogates are rejected rather than replaced.
fn opaque_metadata(value: &JsString) -> Result<String, SessionManagerError> {
    value.to_utf8().map_err(|cause| error(cause.to_string()))
}

fn path_options() -> PathInputOptions {
    PathInputOptions::default()
}

fn current_cwd() -> Result<JsString, SessionManagerError> {
    process_cwd()
        .map_err(crate::config::ConfigError::from)
        .map_err(SessionManagerError::from)
}

fn resolve(input: impl Into<JsString>) -> Result<JsString, SessionManagerError> {
    let input = input.into();
    let base = if node_is_absolute(&input) {
        // Absolute paths do not need cwd; avoid a failing syscall when the process cwd was deleted.
        JsString::from("/")
    } else {
        current_cwd()?
    };
    resolve_path(input, base, &path_options())
        .map_err(crate::config::ConfigError::from)
        .map_err(SessionManagerError::from)
}

fn normalize(input: impl Into<JsString>) -> Result<JsString, SessionManagerError> {
    normalize_path(input, &path_options())
        .map_err(crate::config::ConfigError::from)
        .map_err(SessionManagerError::from)
}

// =============================================================================
// Pure helpers
// =============================================================================

/// Persisted session settings read from control-db metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersistedSessionSettings {
    pub model: Option<PersistedSessionModel>,
    pub sandbox_profile: Option<crate::core::permissions::presets::SandboxProfileName>,
    /// Set once the session was created with `networkAccess: "disabled"`.
    pub network_disabled: bool,
    pub thinking_level: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSessionModel {
    pub provider: JsString,
    pub model_id: JsString,
}

/// Options for [`SessionManager::set_metadata_control_db_path`].
#[derive(Debug, Clone, Default)]
pub struct SetMetadataControlDbPathOptions {
    pub index_message_text: Option<bool>,
    pub cwd_override: Option<JsString>,
}

/// Handle shared by `AgentSession` and `ExtensionContext`, mirroring the single
/// `SessionManager` object the source passes to both.
pub type SharedSessionManager = Arc<Mutex<SessionManager>>;

/// Locks a shared session handle, recovering from a poisoned mutex.
pub fn lock_session_manager(handle: &SharedSessionManager) -> MutexGuard<'_, SessionManager> {
    handle.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Manages conversation sessions as append-only trees stored in JSONL files.
#[derive(Clone)]
pub struct SessionManager {
    session_id: JsString,
    session_file: Option<JsString>,
    session_dir: JsString,
    cwd: JsString,
    persist: bool,
    flushed: bool,
    unterminated_session_file: Option<JsString>,
    /// Entries that a failed write left in memory only, oldest first.
    unsaved_entries: Vec<SessionEntry>,
    keep_unsaved_entries: bool,
    pub(super) has_active_slice: bool,
    session_info_accumulator: Option<SessionInfoAccumulator>,
    file_entries: Vec<FileEntry>,
    by_id: HashMap<JsString, usize>,
    message_identities: HashMap<JsString, AgentMessageIdentity>,
    labels_by_id: Vec<(JsString, JsString)>,
    label_timestamps_by_id: Vec<(JsString, JsString)>,
    leaf_id: Option<JsString>,
    is_subagent: bool,
    subagent_name: Option<JsString>,
    metadata_control_db_path: Option<JsString>,
    index_message_text: bool,
    in_memory_goal_json: Option<JsString>,
    session_name: Option<JsString>,
    has_stored_session_name: bool,
}

impl crate::core::multi_agent_store::SessionPersistence for SessionManager {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        self.get_metadata_control_db_path().cloned()
    }

    fn session_file(&self) -> Option<JsString> {
        self.get_session_file().cloned()
    }
}

impl SessionManager {
    fn create_missing_session_dir(&self) -> Result<(), SessionManagerError> {
        if !self.session_dir.is_empty() && !exists_sync(&self.session_dir) {
            fs::create_dir_all(encode_node_utf8(&self.session_dir))
                .map_err(|cause| filesystem_error(&cause, "mkdir", &self.session_dir))?;
        }
        Ok(())
    }

    fn new(
        cwd: &JsString,
        session_dir: &JsString,
        session_file: Option<&JsString>,
        persist: bool,
        options: Option<NewSessionOptions>,
        control_db_path: Option<&JsString>,
    ) -> Result<Self, SessionManagerError> {
        let mut manager = Self {
            session_id: JsString::default(),
            session_file: None,
            session_dir: normalize(session_dir)?,
            cwd: resolve(cwd)?,
            persist,
            flushed: false,
            unterminated_session_file: None,
            unsaved_entries: Vec::new(),
            keep_unsaved_entries: false,
            has_active_slice: false,
            session_info_accumulator: None,
            file_entries: Vec::new(),
            by_id: HashMap::new(),
            message_identities: HashMap::new(),
            labels_by_id: Vec::new(),
            label_timestamps_by_id: Vec::new(),
            leaf_id: None,
            is_subagent: false,
            subagent_name: None,
            metadata_control_db_path: control_db_path.cloned(),
            index_message_text: true,
            in_memory_goal_json: None,
            session_name: None,
            has_stored_session_name: false,
        };
        if persist {
            manager.create_missing_session_dir()?;
        }
        match session_file {
            Some(path) => manager.set_session_file(path)?,
            None => {
                manager.new_session(options)?;
            }
        }
        Ok(manager)
    }

    fn timestamp() -> JsString {
        iso_time::now_iso_string().into()
    }

    pub fn is_persisted(&self) -> bool {
        self.persist
    }

    /// Stop transcript writes without clearing its path or in-memory history.
    pub fn stop_persisting(&mut self) {
        self.persist = false;
    }

    pub fn get_cwd(&self) -> &JsString {
        &self.cwd
    }

    pub fn get_session_dir(&self) -> &JsString {
        &self.session_dir
    }

    pub fn uses_default_session_dir(&self) -> Result<bool, SessionManagerError> {
        let agent_dir = get_agent_dir()?;
        Ok(get_default_session_dir_path(&self.cwd, &agent_dir)? == self.session_dir)
    }

    pub fn get_session_id(&self) -> &JsString {
        &self.session_id
    }

    pub fn get_session_file(&self) -> Option<&JsString> {
        self.session_file.as_ref()
    }

    pub fn is_subagent_session(&self) -> bool {
        self.is_subagent
    }

    pub fn get_subagent_name(&self) -> Option<&JsString> {
        self.subagent_name.as_ref()
    }

    pub fn relocate(&mut self, target_cwd: &JsString, agent_dir: Option<&JsString>) -> Result<(), SessionManagerError> {
        let resolved_target_cwd = resolve(target_cwd)?;
        let agent_dir = match agent_dir {
            Some(directory) => directory.clone(),
            None => get_agent_dir()?,
        };
        self.header()
            .ok_or_else(|| error("Cannot relocate session without a session header"))?;

        let old_session_file = self.session_file.clone();
        let should_move_to_target_default_dir =
            self.persist && self.session_dir == get_default_session_dir_path(&self.cwd, &agent_dir)?;
        let target_session_dir = if should_move_to_target_default_dir {
            get_default_session_dir(&resolved_target_cwd, Some(&agent_dir))?
        } else {
            self.session_dir.clone()
        };
        let destination = self.relocation_destination(&target_session_dir, should_move_to_target_default_dir);
        let moved_from = self.copy_relocation_file(old_session_file.as_ref(), destination.as_ref())?;

        self.cwd = resolved_target_cwd;
        self.session_dir = target_session_dir;
        if let Some(destination) = destination {
            if self.unterminated_session_file.as_ref() == self.session_file.as_ref() {
                self.unterminated_session_file = Some(destination.clone());
            }
            self.session_file = Some(destination);
        }
        if let Some(old) = moved_from
            && exists_sync(old)
        {
            let encoded = encode_node_utf8(old);
            let _copy = crate::core::session_history::lock_and_remove_search_copy(std::path::Path::new(&encoded))
                .map_err(|cause| filesystem_error(&cause, "unlink", old))?;
            fs::remove_file(encoded).map_err(|cause| filesystem_error(&cause, "unlink", old))?;
        }
        self.write_metadata_snapshot()
    }

    fn relocation_destination(&self, target_dir: &JsString, move_to_default: bool) -> Option<JsString> {
        if !self.persist {
            return None;
        }
        self.session_file.as_ref().map(|old| {
            if move_to_default {
                node_join(target_dir, node_basename(old))
            } else {
                old.clone()
            }
        })
    }

    fn copy_relocation_file<'a>(
        &self,
        old: Option<&'a JsString>,
        destination: Option<&JsString>,
    ) -> Result<Option<&'a JsString>, SessionManagerError> {
        let (Some(old), Some(destination)) = (old, destination) else {
            return Ok(None);
        };
        let should_copy = old != destination;
        if should_copy {
            if exists_sync(destination) {
                return Err(error(
                    JsString::from("Cannot relocate session: destination already exists: ") + destination,
                ));
            }
            if exists_sync(old) {
                copy_session_file_exclusive(old, destination)?;
            }
        }
        if let Some(control_db_path) = self.metadata_control_db_path.as_ref().filter(|path| !path.is_empty()) {
            crate::core::session_control_db::relocate_session_control_data(control_db_path, old, destination)
                .map_err(control_db_error)?;
        }
        Ok(should_copy.then_some(old))
    }

    pub fn get_leaf_id(&self) -> Option<&JsString> {
        self.leaf_id.as_ref()
    }

    pub fn get_leaf_entry(&self) -> Option<&SessionEntry> {
        let id = self.leaf_id.as_ref().filter(|id| !id.is_empty())?;
        self.get_entry(id)
    }

    pub fn get_entry(&self, id: &JsString) -> Option<&SessionEntry> {
        let position = *self.by_id.get(id)?;
        match self.file_entries.get(position)? {
            FileEntry::Entry(entry) => Some(entry),
            FileEntry::Header(_) | FileEntry::Json(_) => None,
        }
    }

    pub fn get_label(&self, id: &JsString) -> Option<&JsString> {
        self.label(id)
    }

    /// List sessions for a directory, preferring control-db metadata when present.
    pub fn list(
        cwd: &JsString,
        session_dir: Option<&JsString>,
        progress: Option<&mut dyn FnMut(usize, usize)>,
        control_db_path: Option<&JsString>,
    ) -> Result<Vec<SessionInfo>, SessionManagerError> {
        let custom_session_dir = session_dir.filter(|dir| !dir.is_empty());
        let dir = resolve_project_session_dir(cwd, custom_session_dir)?;
        if let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) {
            backfill_project_session_index(control_db_path, &dir, custom_session_dir.is_some(), progress)?;
            return list_metadata_sessions(
                control_db_path,
                MetadataScope {
                    cwd: Some(cwd),
                    dir: Some(&dir),
                    archived: false,
                },
            );
        }
        let filter_cwd = custom_session_dir.is_some() && !uses_default_session_dir_for(cwd, &dir)?;
        let resolved_cwd = resolve(cwd)?;
        let mut sessions = list_sessions_from_dir(&dir, progress, None)?;
        if filter_cwd {
            sessions.retain(|session| session_cwd_matches(Some(&session.cwd), &resolved_cwd));
        }
        sessions.retain(|session| !is_resident_session(session));
        sort_session_infos(&mut sessions);
        Ok(sessions)
    }

    /// Find a local active session by its exact ID, including sub-agent sessions.
    pub fn find_project_session_path_by_id(
        id: &JsString,
        cwd: &JsString,
        session_dir: Option<&JsString>,
        control_db_path: Option<&JsString>,
    ) -> Result<Option<JsString>, SessionManagerError> {
        let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) else {
            let sessions = Self::list(cwd, session_dir, None, None)?;
            return Ok(sessions
                .into_iter()
                .find(|session| &session.id == id)
                .map(|session| session.path));
        };
        let custom_session_dir = session_dir.filter(|dir| !dir.is_empty());
        let dir = resolve_project_session_dir(cwd, custom_session_dir)?;
        backfill_project_session_index(control_db_path, &dir, custom_session_dir.is_some(), None)?;
        find_metadata_session_path_by_id(control_db_path, id, cwd, &dir)
    }

    /// List archived sessions across all project directories.
    pub fn list_archived(
        session_dir: Option<&JsString>,
        control_db_path: Option<&JsString>,
    ) -> Result<Vec<SessionInfo>, SessionManagerError> {
        let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) else {
            return Ok(Vec::new());
        };
        let dir = session_dir.filter(|dir| !dir.is_empty()).map(resolve).transpose()?;
        list_metadata_sessions(
            control_db_path,
            MetadataScope {
                cwd: None,
                dir: dir.as_ref(),
                archived: true,
            },
        )
    }

    /// [`Self::list_archived`] through a read-only connection; a missing control DB lists nothing
    /// and is not created.
    pub fn list_archived_read_only(
        session_dir: Option<&JsString>,
        control_db_path: &JsString,
    ) -> Result<Vec<SessionInfo>, SessionManagerError> {
        let dir = session_dir.filter(|dir| !dir.is_empty()).map(resolve).transpose()?;
        list_metadata_sessions_read_only(
            control_db_path,
            MetadataScope {
                cwd: None,
                dir: dir.as_ref(),
                archived: true,
            },
        )
    }

    /// List sessions across all project directories (or one custom directory).
    pub fn list_all(
        session_dir: Option<&JsString>,
        progress: Option<&mut dyn FnMut(usize, usize)>,
        control_db_path: Option<&JsString>,
    ) -> Result<Vec<SessionInfo>, SessionManagerError> {
        if let Some(dir) = session_dir.map(resolve).transpose()?.filter(|dir| !dir.is_empty()) {
            if let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) {
                backfill_session_index(control_db_path, &dir, |indexed_paths| {
                    list_sessions_from_dir(&dir, progress, Some(indexed_paths))
                })?;
                return list_metadata_sessions(
                    control_db_path,
                    MetadataScope {
                        cwd: None,
                        dir: Some(&dir),
                        archived: false,
                    },
                );
            }
            let mut sessions = list_sessions_from_dir(&dir, progress, None)?;
            sessions.retain(|session| !is_resident_session(session));
            sort_session_infos(&mut sessions);
            return Ok(sessions);
        }
        if let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) {
            let root = get_sessions_dir()?;
            backfill_session_index(control_db_path, &root, |indexed_paths| {
                list_default_session_root(progress, Some(indexed_paths))
            })?;
            return list_metadata_sessions(
                control_db_path,
                MetadataScope {
                    cwd: None,
                    dir: None,
                    archived: false,
                },
            );
        }
        let mut sessions = list_default_session_root(progress, None)?;
        sessions.retain(|session| !is_resident_session(session));
        Ok(sessions)
    }
}

fn generate_entry_id() -> Result<JsString, SessionManagerError> {
    random_uuid()
        .map(JsString::from)
        .map_err(|error| Box::new(error).into())
}

mod appending;
mod branching;
mod context;
#[cfg(all(test, target_os = "linux"))]
mod context_memory;
mod fork_tree;
mod loading;
mod metadata;
mod metadata_listing;
mod migration;
mod opening;
mod persistence;
mod records;
mod session_info;

pub use context::*;
use fork_tree::*;
pub use loading::*;
pub use metadata::is_running_goal;
use metadata_listing::*;
pub use migration::*;
pub use records::*;
pub use session_info::*;
