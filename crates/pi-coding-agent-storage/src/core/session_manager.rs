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
    list_session_metadata_paths, mark_session_root_indexed, normalize_session_name, read_session_goal,
    read_session_metadata, read_session_name_state, read_session_sandbox_profile, write_session_goal,
    write_session_metadata, write_session_model, write_session_name, write_session_sandbox_profile,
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

fn filesystem_error(cause: std::io::Error, syscall: &str, path: &JsString) -> SessionManagerError {
    let record = pi_js_compat::node_fs::node_fs_error_record(&cause, syscall, path);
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
// Wire records
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeaderTag {
    Session,
}

/// The parsed header object is the only stored authority. Mutations update it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionHeader {
    pub fields: JsObject,
}

impl Serialize for SessionHeader {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        pi_js_compat::js_json::serialize_object(&self.fields, serializer)
    }
}

impl<'de> Deserialize<'de> for SessionHeader {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = pi_js_compat::js_json::deserialize_object(deserializer)?;
        if fields.get("type").and_then(JsValue::as_string) != Some(&JsString::from("session")) {
            return Err(serde::de::Error::custom("session header type must be session"));
        }
        Ok(Self { fields })
    }
}

fn empty_js_string() -> &'static JsString {
    static EMPTY: std::sync::OnceLock<JsString> = std::sync::OnceLock::new();
    EMPTY.get_or_init(JsString::default)
}

impl SessionHeader {
    pub fn new(id: JsString, timestamp: JsString, cwd: Option<JsString>, parent_session: Option<JsString>) -> Self {
        let mut fields = JsObject::new();
        fields.insert("type".into(), JsValue::String("session".into()));
        fields.insert("version".into(), JsValue::Number(CURRENT_SESSION_VERSION));
        fields.insert("id".into(), JsValue::String(id));
        fields.insert("timestamp".into(), JsValue::String(timestamp));
        if let Some(cwd) = cwd {
            fields.insert("cwd".into(), JsValue::String(cwd));
        }
        if let Some(parent) = parent_session {
            fields.insert("parentSession".into(), JsValue::String(parent));
        }
        Self { fields }
    }
    pub fn id(&self) -> &JsString {
        self.fields
            .get("id")
            .and_then(JsValue::as_string)
            .unwrap_or_else(|| empty_js_string())
    }
    pub fn timestamp(&self) -> &JsString {
        self.fields
            .get("timestamp")
            .and_then(JsValue::as_string)
            .unwrap_or_else(|| empty_js_string())
    }
    pub fn version(&self) -> Option<f64> {
        self.fields.get("version").and_then(JsValue::as_f64)
    }
    pub fn cwd(&self) -> Option<&JsString> {
        self.fields.get("cwd").and_then(JsValue::as_string)
    }
    pub fn parent_session(&self) -> Option<&JsString> {
        self.fields.get("parentSession").and_then(JsValue::as_string)
    }
    fn set_version(&mut self, version: f64) {
        self.fields.insert("version".into(), JsValue::Number(version));
    }
}

/// Options for creating a new session.
#[derive(Debug, Clone, Default)]
pub struct NewSessionOptions {
    pub id: Option<JsString>,
    pub parent_session: Option<JsString>,
    pub is_subagent: bool,
    pub subagent_name: Option<JsString>,
}

/// JSON stored at an untyped persistence boundary, retaining UTF-16 strings/keys.
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedJsonValue(pi_js_compat::js_json::JsValue);
impl PersistedJsonValue {
    pub(crate) fn as_value(&self) -> &JsValue {
        &self.0
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self.0, JsValue::Null)
    }
}
impl Serialize for PersistedJsonValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_lossless(&self.0, serializer)
    }
}
impl<'de> Deserialize<'de> for PersistedJsonValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        JsValue::deserialize(deserializer).map(Self)
    }
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PersistedJsonObject(pi_js_compat::js_json::JsObject);
impl<'de> Deserialize<'de> for PersistedJsonObject {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        pi_js_compat::js_json::deserialize_object(deserializer).map(Self)
    }
}
fn serialize_lossless<S: serde::Serializer>(
    value: &pi_js_compat::js_json::JsValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let raw = serde_json::value::RawValue::from_string(pi_js_compat::js_json::stringify_lossless(value))
        .map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}
fn deserialize_receipt_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PersistedJsonValue>, D::Error> {
    PersistedJsonValue::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessageEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub message: Box<AgentMessage>,
    /// Raw persisted receipt value; None omits the key, Some(Null) preserves it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_receipt_value"
    )]
    pub mailbox_store_refs: Option<PersistedJsonValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingLevelChangeEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub thinking_level: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChangeEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub provider: JsString,
    pub model_id: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactionEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    pub tokens_before: f64,
    pub extra: PersistedJsonObject,
    pub duration_ms: Option<f64>,
    pub details: Option<Box<JsValue>>,
    pub provider_native: Option<Box<JsValue>>,
    pub from_hook: Option<bool>,
    /// Legacy v1 compaction field converted during migration.
    pub first_kept_entry_index: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactionEntryFields {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    #[serde(serialize_with = "js_number::serialize")]
    pub tokens_before: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub duration_ms: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<Box<JsValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_native: Option<Box<JsValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_hook: Option<bool>,
    /// Legacy v1 compaction field converted during migration.
    #[serde(
        rename = "firstKeptEntryIndex",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub first_kept_entry_index: Option<f64>,
}

impl<'de> Deserialize<'de> for CompactionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let mut object = value
            .as_object()
            .cloned()
            .ok_or_else(|| serde::de::Error::custom("expected summary object"))?;
        let fields: CompactionEntryFields =
            pi_js_compat::js_json::from_value(&value).map_err(serde::de::Error::custom)?;
        for key in [
            "id",
            "parentId",
            "timestamp",
            "summary",
            "firstKeptEntryId",
            "tokensBefore",
            "durationMs",
            "details",
            "providerNative",
            "fromHook",
            "firstKeptEntryIndex",
        ] {
            object.shift_remove(key);
        }
        object.shift_remove("type");
        Ok(Self {
            id: fields.id,
            parent_id: fields.parent_id,
            timestamp: fields.timestamp,
            summary: fields.summary,
            first_kept_entry_id: fields.first_kept_entry_id,
            tokens_before: fields.tokens_before,
            duration_ms: fields.duration_ms,
            details: fields.details,
            provider_native: fields.provider_native,
            from_hook: fields.from_hook,
            first_kept_entry_index: fields.first_kept_entry_index,
            extra: PersistedJsonObject(object),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummaryEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub from_id: JsString,
    pub summary: JsString,
    pub details: Option<JsValue>,
    pub extra: PersistedJsonObject,
    pub from_hook: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchSummaryEntryFields {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub from_id: JsString,
    pub summary: JsString,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_hook: Option<bool>,
}

impl<'de> Deserialize<'de> for BranchSummaryEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let mut object = value
            .as_object()
            .cloned()
            .ok_or_else(|| serde::de::Error::custom("expected summary object"))?;
        let fields: BranchSummaryEntryFields =
            pi_js_compat::js_json::from_value(&value).map_err(serde::de::Error::custom)?;
        for key in [
            "id",
            "parentId",
            "timestamp",
            "fromId",
            "summary",
            "details",
            "fromHook",
        ] {
            object.shift_remove(key);
        }
        object.shift_remove("type");
        Ok(Self {
            id: fields.id,
            parent_id: fields.parent_id,
            timestamp: fields.timestamp,
            from_id: fields.from_id,
            summary: fields.summary,
            details: fields.details,
            from_hook: fields.from_hook,
            extra: PersistedJsonObject(object),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEntry {
    pub custom_type: JsString,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub data: Option<JsValue>,
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessageEntry {
    pub custom_type: JsString,
    pub content: CustomMessageContent,
    pub display: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub target_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
}

fn insert_serialized<T: Serialize + ?Sized>(
    object: &mut pi_js_compat::js_json::JsObject,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let parsed = pi_js_compat::js_json::parse_lossless(&json).map_err(|e| e.to_string())?;
    object.insert(key.into(), parsed);
    Ok(())
}
impl CompactionEntry {
    fn lossless_object(&self) -> Result<pi_js_compat::js_json::JsObject, String> {
        let mut object = pi_js_compat::js_json::JsObject::new();
        insert_serialized(&mut object, "id", &self.id)?;
        insert_serialized(&mut object, "parentId", &self.parent_id)?;
        insert_serialized(&mut object, "timestamp", &self.timestamp)?;
        insert_serialized(&mut object, "summary", &self.summary)?;
        insert_serialized(&mut object, "firstKeptEntryId", &self.first_kept_entry_id)?;
        insert_serialized(&mut object, "tokensBefore", &self.tokens_before)?;
        object.extend(self.extra.0.clone());
        if let Some(value) = &self.duration_ms {
            insert_serialized(&mut object, "durationMs", value)?;
        }
        if let Some(value) = &self.details {
            insert_serialized(&mut object, "details", value)?;
        }
        if let Some(value) = &self.provider_native {
            insert_serialized(&mut object, "providerNative", value)?;
        }
        if let Some(value) = &self.from_hook {
            insert_serialized(&mut object, "fromHook", value)?;
        }
        if let Some(value) = &self.first_kept_entry_index {
            insert_serialized(&mut object, "firstKeptEntryIndex", value)?;
        }
        Ok(object)
    }
}
impl Serialize for CompactionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let object = self.lossless_object().map_err(serde::ser::Error::custom)?;
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}
impl BranchSummaryEntry {
    fn lossless_object(&self) -> Result<pi_js_compat::js_json::JsObject, String> {
        let mut object = pi_js_compat::js_json::JsObject::new();
        insert_serialized(&mut object, "id", &self.id)?;
        insert_serialized(&mut object, "parentId", &self.parent_id)?;
        insert_serialized(&mut object, "timestamp", &self.timestamp)?;
        insert_serialized(&mut object, "fromId", &self.from_id)?;
        insert_serialized(&mut object, "summary", &self.summary)?;
        if let Some(value) = &self.details {
            insert_serialized(&mut object, "details", value)?;
        }
        object.extend(self.extra.0.clone());
        if let Some(value) = &self.from_hook {
            insert_serialized(&mut object, "fromHook", value)?;
        }
        Ok(object)
    }
}
impl Serialize for BranchSummaryEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let object = self.lossless_object().map_err(serde::ser::Error::custom)?;
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}

/// Closed set of known session entry shapes.
#[derive(Debug, Clone, PartialEq)]
pub enum KnownSessionEntry {
    Message(SessionMessageEntry),
    ThinkingLevelChange(ThinkingLevelChangeEntry),
    ModelChange(ModelChangeEntry),
    Compaction(CompactionEntry),
    BranchSummary(BranchSummaryEntry),
    Custom(CustomEntry),
    CustomMessage(CustomMessageEntry),
    Label(LabelEntry),
    SessionInfo(SessionInfoEntry),
}

impl<'de> Deserialize<'de> for KnownSessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let tag = value.get("type").and_then(JsValue::as_string);
        if tag == Some(&JsString::from("message")) {
            return pi_js_compat::js_json::from_value::<SessionMessageEntry>(&value)
                .map(Self::Message)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("thinking_level_change")) {
            return pi_js_compat::js_json::from_value::<ThinkingLevelChangeEntry>(&value)
                .map(Self::ThinkingLevelChange)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("model_change")) {
            return pi_js_compat::js_json::from_value::<ModelChangeEntry>(&value)
                .map(Self::ModelChange)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("compaction")) {
            return pi_js_compat::js_json::from_value::<CompactionEntry>(&value)
                .map(Self::Compaction)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("branch_summary")) {
            return pi_js_compat::js_json::from_value::<BranchSummaryEntry>(&value)
                .map(Self::BranchSummary)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("custom")) {
            return pi_js_compat::js_json::from_value::<CustomEntry>(&value)
                .map(Self::Custom)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("custom_message")) {
            return pi_js_compat::js_json::from_value::<CustomMessageEntry>(&value)
                .map(Self::CustomMessage)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("label")) {
            return pi_js_compat::js_json::from_value::<LabelEntry>(&value)
                .map(Self::Label)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("session_info")) {
            return pi_js_compat::js_json::from_value::<SessionInfoEntry>(&value)
                .map(Self::SessionInfo)
                .map_err(serde::de::Error::custom);
        }
        Err(serde::de::Error::custom("unknown session entry type"))
    }
}

impl Serialize for KnownSessionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (tag, json) = match self {
            Self::Message(entry) => ("message", serde_json::to_string(entry)),
            Self::ThinkingLevelChange(entry) => ("thinking_level_change", serde_json::to_string(entry)),
            Self::ModelChange(entry) => ("model_change", serde_json::to_string(entry)),
            Self::Compaction(entry) => ("compaction", serde_json::to_string(entry)),
            Self::BranchSummary(entry) => ("branch_summary", serde_json::to_string(entry)),
            Self::Custom(entry) => ("custom", serde_json::to_string(entry)),
            Self::CustomMessage(entry) => ("custom_message", serde_json::to_string(entry)),
            Self::Label(entry) => ("label", serde_json::to_string(entry)),
            Self::SessionInfo(entry) => ("session_info", serde_json::to_string(entry)),
        };
        let json = json.map_err(serde::ser::Error::custom)?;
        let fields = pi_js_compat::js_json::parse_lossless(&json).map_err(serde::ser::Error::custom)?;
        let pi_js_compat::js_json::JsValueParts::Object(fields) = fields.into_parts() else {
            return Err(serde::ser::Error::custom("session entry must be an object"));
        };
        let mut object = pi_js_compat::js_json::JsObject::new();
        object.insert("type".into(), pi_js_compat::js_json::JsValue::String(tag.into()));
        object.extend(fields);
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}

/// Imported object: exactly one editable UTF-16/JSON authority, including unknown fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnknownSessionEntry(pub JsObject);
impl From<Map<String, Value>> for UnknownSessionEntry {
    fn from(fields: Map<String, Value>) -> Self {
        Self(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), JsValue::from(value)))
                .collect(),
        )
    }
}
impl std::ops::Deref for UnknownSessionEntry {
    type Target = JsObject;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for UnknownSessionEntry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl<'de> Deserialize<'de> for UnknownSessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        pi_js_compat::js_json::deserialize_object(deserializer).map(Self)
    }
}
impl Serialize for UnknownSessionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        pi_js_compat::js_json::serialize_object(&self.0, serializer)
    }
}

/// One session entry. Unknown `type` values are preserved as raw JSON objects.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SessionEntry {
    Known(KnownSessionEntry),
    Unknown(UnknownSessionEntry),
}
impl<'de> Deserialize<'de> for SessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UnknownSessionEntry::deserialize(deserializer).map(Self::Unknown)
    }
}

impl SessionEntry {
    /// A transient typed projection; imported objects remain the sole stored authority.
    /// Consumers read entries through this view, never by matching `Known` directly.
    pub fn known(&self) -> Option<Cow<'_, KnownSessionEntry>> {
        match self {
            Self::Known(entry) => Some(Cow::Borrowed(entry)),
            Self::Unknown(_) if self.entry_type() == "message" => self
                .as_message()
                .map(|entry| Cow::Owned(KnownSessionEntry::Message(entry.into_owned()))),
            Self::Unknown(object) => pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                .ok()
                .map(Cow::Owned),
        }
    }

    pub fn entry_type(&self) -> JsString {
        match self {
            Self::Known(KnownSessionEntry::Message(_)) => "message".into(),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(_)) => "thinking_level_change".into(),
            Self::Known(KnownSessionEntry::ModelChange(_)) => "model_change".into(),
            Self::Known(KnownSessionEntry::Compaction(_)) => "compaction".into(),
            Self::Known(KnownSessionEntry::BranchSummary(_)) => "branch_summary".into(),
            Self::Known(KnownSessionEntry::Custom(_)) => "custom".into(),
            Self::Known(KnownSessionEntry::CustomMessage(_)) => "custom_message".into(),
            Self::Known(KnownSessionEntry::Label(_)) => "label".into(),
            Self::Known(KnownSessionEntry::SessionInfo(_)) => "session_info".into(),
            Self::Unknown(object) => object
                .get("type")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub fn id(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Custom(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Label(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => Some(&entry.id),
            Self::Unknown(object) => object.get("id").and_then(JsValue::as_string),
        }
    }

    pub fn parent_id(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Compaction(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Custom(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Label(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => entry.parent_id.as_ref(),
            Self::Unknown(object) => object.get("parentId").and_then(JsValue::as_string),
        }
    }

    pub fn timestamp(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Custom(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Label(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => Some(&entry.timestamp),
            Self::Unknown(object) => object.get("timestamp").and_then(JsValue::as_string),
        }
    }

    pub fn as_message(&self) -> Option<Cow<'_, SessionMessageEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "message" => Some(Cow::Owned(SessionMessageEntry {
                id: self.id()?.clone(),
                parent_id: self.parent_id().cloned(),
                timestamp: self.timestamp()?.clone(),
                message: Box::new(self.message()?.into_owned()),
                mailbox_store_refs: object.get("mailboxStoreRefs").cloned().map(PersistedJsonValue),
            })),
            _ => None,
        }
    }

    pub fn as_compaction(&self) -> Option<Cow<'_, CompactionEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "compaction" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    pub fn as_custom_message(&self) -> Option<Cow<'_, CustomMessageEntry>> {
        match self {
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "custom_message" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    pub fn as_label(&self) -> Option<Cow<'_, LabelEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Label(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "label" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    /// Typed view of a `message` record's message, raw objects included.
    pub fn message(&self) -> Option<Cow<'_, AgentMessage>> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(Cow::Borrowed(entry.message.as_ref())),
            Self::Unknown(object) if self.entry_type() == "message" => {
                let message = object.get("message")?.as_object()?;
                Some(Cow::Owned(project_agent_message(message)))
            }
            _ => None,
        }
    }

    pub(crate) fn object(&self) -> Cow<'_, JsObject> {
        match self {
            Self::Unknown(object) => Cow::Borrowed(&object.0),
            Self::Known(_) => {
                let value = pi_js_compat::js_json::to_value(self).expect("known record serializes losslessly");
                let JsValueParts::Object(object) = value.into_parts() else {
                    unreachable!("known record is an object")
                };
                Cow::Owned(object)
            }
        }
    }

    fn object_mut(&mut self) -> &mut JsObject {
        if let Self::Known(_) = self {
            let value = pi_js_compat::js_json::to_value(self).expect("known record serializes losslessly");
            let JsValueParts::Object(object) = value.into_parts() else {
                unreachable!("known record is an object")
            };
            *self = Self::Unknown(UnknownSessionEntry(object));
        }
        let Self::Unknown(object) = self else {
            unreachable!("record converted to raw authority")
        };
        &mut object.0
    }

    fn set_parent_id(&mut self, parent_id: Option<JsString>) {
        self.object_mut().insert(
            "parentId".into(),
            parent_id.map(JsValue::String).unwrap_or(JsValue::Null),
        );
    }

    fn set_id_parent(&mut self, id: JsString, parent_id: Option<JsString>) {
        let object = self.object_mut();
        object.insert("id".into(), JsValue::String(id));
        object.insert(
            "parentId".into(),
            parent_id.map(JsValue::String).unwrap_or(JsValue::Null),
        );
    }

    fn set_hook_role_to_custom(&mut self) {
        if self.entry_type() != "message" {
            return;
        }
        if let Some(message) = self.object_mut().get_mut("message").and_then(JsValue::as_object_mut)
            && message.get("role").and_then(JsValue::as_string) == Some(&JsString::from("hookMessage"))
        {
            message.insert("role".into(), JsValue::String("custom".into()));
        }
    }
}

/// Typed view of a persisted `message` object. Source messages are untyped JSON, so an
/// object that does not fit a `Message` role variant keeps its exact object as `Custom`.
fn project_agent_message(message: &JsObject) -> AgentMessage {
    pi_js_compat::js_json::from_value(&JsValue::Object(message.clone()))
        .unwrap_or_else(|_| AgentMessage::Custom(message.clone()))
}

/// Header or entry as read from a session file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum FileEntry {
    Header(SessionHeader),
    Entry(SessionEntry),
    /// JSON.parse accepts non-record values; preserve them without a fabricated object.
    Json(PersistedJsonValue),
}
impl<'de> Deserialize<'de> for FileEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        if !matches!(value, JsValue::Object(_)) {
            return Ok(Self::Json(PersistedJsonValue(value)));
        }
        let fields = value.into_object().expect("checked object");
        if fields.get("type").and_then(JsValue::as_string) == Some(&JsString::from("session")) {
            Ok(Self::Header(SessionHeader { fields }))
        } else {
            Ok(Self::Entry(SessionEntry::Unknown(UnknownSessionEntry(fields))))
        }
    }
}

impl FileEntry {
    pub fn entry(&self) -> Option<&SessionEntry> {
        match self {
            Self::Header(_) | Self::Json(_) => None,
            Self::Entry(entry) => Some(entry),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModel {
    pub provider: JsString,
    pub model_id: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionContext {
    pub messages: Vec<AgentMessage>,
    pub thinking_level: JsString,
    pub model: Option<SessionModel>,
}

/// Which leaf to walk from. `Last` maps `leafId === undefined`, `None` maps
/// `leafId === null`, and `Id` maps a concrete entry id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeafSelection<'a> {
    #[default]
    Last,
    None,
    Id(&'a JsString),
}

/// Clone, drop and serde are non-recursive; see `session_tree_node`.
#[derive(Debug, PartialEq)]
pub struct SessionTreeNode {
    pub entry: SessionEntry,
    pub children: Vec<SessionTreeNode>,
    pub label: Option<JsString>,
    pub label_timestamp: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub path: JsString,
    pub id: JsString,
    pub cwd: JsString,
    pub name: Option<JsString>,
    pub is_archived: Option<bool>,
    pub parent_session_path: Option<JsString>,
    /// JavaScript Date time value: integral milliseconds or NaN for Invalid Date.
    pub created: f64,
    /// JavaScript Date time value: integral milliseconds or NaN for Invalid Date.
    pub modified: f64,
    pub message_count: usize,
    pub first_message: JsString,
}

/// Progress callback: `(loaded, total)`.
pub type SessionListProgress<'a> = &'a mut dyn FnMut(usize, usize);

/// Selection used by [`SessionManager::fork_from`] for the copied entry range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkEntrySelection {
    All,
    None,
    From(JsString),
}

/// Optional compaction metadata recorded by [`SessionManager::append_compaction`].
#[derive(Debug, Clone, Default)]
pub struct CompactionAppendOptions {
    pub details: Option<JsValue>,
    pub from_hook: Option<bool>,
    pub duration_ms: Option<f64>,
    pub provider_native: Option<ProviderNativeContext>,
}

// =============================================================================
// Pure helpers
// =============================================================================

/// Persisted session settings read from control-db metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersistedSessionSettings {
    pub model: Option<PersistedSessionModel>,
    pub sandbox_profile: Option<crate::core::permissions::presets::SandboxProfileName>,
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
    has_active_slice: bool,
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
        if persist && !manager.session_dir.is_empty() && !exists_sync(&manager.session_dir) {
            fs::create_dir_all(encode_node_utf8(&manager.session_dir))
                .map_err(|cause| filesystem_error(cause, "mkdir", &manager.session_dir))?;
        }
        match session_file {
            Some(path) => manager.set_session_file(path)?,
            None => {
                manager.new_session(options)?;
            }
        }
        Ok(manager)
    }

    fn timestamp(&self) -> JsString {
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
        let header = self
            .header()
            .ok_or_else(|| error("Cannot relocate session without a session header"))?;
        let _ = header;

        let old_session_file = self.session_file.clone();
        let should_move_to_target_default_dir =
            self.persist && self.session_dir == get_default_session_dir_path(&self.cwd, &agent_dir)?;
        let target_session_dir = if should_move_to_target_default_dir {
            get_default_session_dir(&resolved_target_cwd, Some(&agent_dir))?
        } else {
            self.session_dir.clone()
        };
        let destination = if !self.persist {
            None
        } else {
            old_session_file.as_ref().map(|old| {
                if should_move_to_target_default_dir {
                    node_join(&target_session_dir, node_basename(old))
                } else {
                    old.clone()
                }
            })
        };
        let should_copy = destination.is_some() && old_session_file.is_some() && destination != old_session_file;
        if should_copy
            && let Some(destination) = destination.as_ref()
            && exists_sync(destination)
        {
            return Err(error(
                JsString::from("Cannot relocate session: destination already exists: ") + destination,
            ));
        }
        if should_copy
            && let (Some(old), Some(destination)) = (old_session_file.as_ref(), destination.as_ref())
            && exists_sync(old)
        {
            copy_session_file_exclusive(old, destination)?;
        }
        if let Some(control_db_path) = self.metadata_control_db_path.as_ref().filter(|path| !path.is_empty())
            && let (Some(old), Some(destination)) = (old_session_file.as_ref(), destination.as_ref())
        {
            crate::core::session_control_db::relocate_session_control_data(control_db_path, old, destination)
                .map_err(control_db_error)?;
        }

        self.cwd = resolved_target_cwd;
        self.session_dir = target_session_dir;
        if let Some(destination) = destination {
            if self.unterminated_session_file.as_ref() == self.session_file.as_ref() {
                self.unterminated_session_file = Some(destination.clone());
            }
            self.session_file = Some(destination);
        }
        if should_copy
            && let Some(old) = old_session_file.as_ref()
            && exists_sync(old)
        {
            fs::remove_file(encode_node_utf8(old)).map_err(|cause| filesystem_error(cause, "unlink", old))?;
        }
        self.write_metadata_snapshot()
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

    pub fn get_children(&self, parent_id: &JsString) -> Vec<SessionEntry> {
        self.file_entries
            .iter()
            .filter_map(|entry| match entry {
                FileEntry::Entry(entry) if entry.parent_id() == Some(parent_id) => Some(entry.clone()),
                _ => None,
            })
            .collect()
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
        let dir = match custom_session_dir {
            Some(dir) => resolve(dir)?,
            None => get_default_session_dir_path(cwd, &get_agent_dir()?)?,
        };
        if let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) {
            if custom_session_dir.is_some() {
                backfill_session_index(control_db_path, &dir, |indexed_paths| {
                    list_sessions_from_dir(&dir, progress, Some(indexed_paths))
                })?;
            } else {
                let root = get_sessions_dir()?;
                backfill_session_index(control_db_path, &root, |indexed_paths| {
                    list_default_session_root(progress, Some(indexed_paths))
                })?;
            }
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

mod appending;
mod branching;
mod context;
mod fork_tree;
mod loading;
mod metadata;
mod metadata_listing;
mod migration;
mod opening;
mod persistence;
mod session_info;

pub use context::*;
use fork_tree::*;
pub use loading::*;
use metadata_listing::*;
pub use migration::*;
pub use session_info::*;
