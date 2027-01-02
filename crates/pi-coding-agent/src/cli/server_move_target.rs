//! Receiving, writing, and registering transcripts for `move_session_receive`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use pi_js_compat::node_fs::{
    exists_sync, node_file_write_error_record, node_fs_dest_error, node_fs_error, node_read_error, node_rm_error,
};

use crate::cli::server_command::CommandContext;
use crate::cli::server_move_folder::{MoveError, folder_plan_from_frame, is_directory, prepare_folder, target_folder};
use crate::cli::server_worker::control_db_path;
use crate::core::session_archive_storage::ARCHIVED_SESSION_SUFFIX;
use crate::core::session_control_db::{
    SessionMetadata, WritableSessionMetadata, find_active_session_metadata_by_id, list_archived_session_metadata,
    remove_deleted_sessions_control_data, write_session_goal, write_session_metadata,
};
use crate::core::session_manager::get_default_session_dir;

const MOVE_TEMP_MARKER: &str = ".move-temp-";

/// One transcript of a moving session: the main one first, then its sub-agent transcripts.
#[derive(Debug, Clone)]
pub struct MovedFile {
    pub source_path: JsString,
    pub size: u64,
    pub metadata: SessionMetadata,
}

struct ReceivingFile {
    moved: MovedFile,
    target_path: JsString,
    temp_path: JsString,
    written: u64,
}

enum ReceiveError {
    Protocol(MoveError),
    Internal(JsString),
}

type ReceiveResult = Result<(), ReceiveError>;

impl From<MoveError> for ReceiveError {
    fn from(error: MoveError) -> Self {
        Self::Protocol(error)
    }
}

impl From<JsString> for ReceiveError {
    fn from(error: JsString) -> Self {
        Self::Internal(error)
    }
}

fn protocol_error(code: &str, message: impl Into<JsString>) -> ReceiveError {
    ReceiveError::Protocol(MoveError::new(code, message))
}

static TRANSFERS: OnceLock<Mutex<HashMap<JsString, Vec<ReceivingFile>>>> = OnceLock::new();

fn transfers() -> &'static Mutex<HashMap<JsString, Vec<ReceivingFile>>> {
    TRANSFERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn session_dir_for(cwd: &JsString) -> Result<JsString, JsString> {
    let env_directory =
        pi_js_compat::process_env::get(&crate::config::env_session_dir()).filter(|directory| !directory.is_empty());
    let configured = if let Some(directory) = env_directory {
        Some(crate::config::expand_tilde_path(directory).map_err(|error| error.message().clone())?)
    } else {
        let cwd_now = crate::utils::paths::process_cwd().map_err(|error| error.message().clone())?;
        let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
        let manager = crate::core::settings_manager::SettingsManager::create(
            &cwd_now,
            Some(&agent_dir),
            crate::core::settings_manager::SettingsManagerCreateOptions {
                project_trusted: Some(false),
            },
        )
        .map_err(|error| error.message().clone())?;
        manager.get_session_dir().map_err(|error| error.message().clone())?
    };
    let Some(configured) = configured.filter(|directory| !directory.is_empty()) else {
        return get_default_session_dir(cwd, None).map_err(|error| error.message().clone());
    };
    fs::create_dir_all(encode_node_utf8(&configured)).map_err(|error| node_fs_error(&error, "mkdir", &configured))?;
    Ok(configured)
}

fn existing_session_path(session_id: &JsString) -> Result<Option<JsString>, JsString> {
    let db = control_db_path().map_err(|error| error.message().clone())?;
    find_active_session_metadata_by_id(db, session_id.clone())
        .map_err(|error| error.message().clone())
        .map(|sessions| {
            sessions
                .into_iter()
                .find(|session| &session.id == session_id)
                .map(|session| session.session_path)
        })
}

fn plain_and_archived(path: &JsString) -> (JsString, JsString) {
    if let Some(plain) = path.strip_suffix(ARCHIVED_SESSION_SUFFIX) {
        (plain, path.clone())
    } else {
        (path.clone(), path.clone() + ARCHIVED_SESSION_SUFFIX)
    }
}

fn target_path_for(file: &MovedFile) -> Result<JsString, JsString> {
    let directory = session_dir_for(&file.metadata.cwd)?;
    let named = crate::utils::paths::node_join(&directory, crate::utils::paths::node_basename(&file.source_path));
    let aliases = plain_and_archived(&named);
    if !exists_sync(&aliases.0) && !exists_sync(&aliases.1) {
        return Ok(named);
    }
    let timestamp = crate::utils::iso_time::now_iso_string().replace([':', '.'], "-");
    let suffix = if file.source_path.ends_with(ARCHIVED_SESSION_SUFFIX) {
        ".jsonl.zst"
    } else {
        ".jsonl"
    };
    Ok(crate::utils::paths::node_join(
        directory,
        pi_js_compat::js_format!("{}_{}{}", timestamp, file.metadata.id, suffix),
    ))
}

fn map_source_path(files: &[ReceivingFile], path: Option<&JsString>) -> Option<JsString> {
    let path = path?;
    let aliases = plain_and_archived(path);
    files
        .iter()
        .find(|file| {
            let source = plain_and_archived(&file.moved.source_path);
            source.0 == aliases.0 || source.0 == aliases.1 || source.1 == aliases.0 || source.1 == aliases.1
        })
        .map(|file| file.target_path.clone())
}

fn register_file(file: &ReceivingFile, files: &[ReceivingFile]) -> Result<(), JsString> {
    let metadata = &file.moved.metadata;
    let parent_session_path =
        map_source_path(files, metadata.parent_session_path.as_ref()).or_else(|| metadata.parent_session_path.clone());
    let writable = WritableSessionMetadata {
        session_path: file.target_path.clone(),
        id: metadata.id.clone(),
        cwd: metadata.cwd.clone(),
        name: metadata.name.clone(),
        parent_session_path,
        archived_at: metadata.archived_at.clone(),
        is_archived: None,
        is_subagent: metadata.is_subagent,
        subagent_name: metadata.subagent_name.clone(),
        model_provider: metadata.model_provider.clone(),
        model_id: metadata.model_id.clone(),
        thinking_level: metadata.thinking_level.clone(),
        created_at: metadata.created_at.clone().into(),
        modified_at: metadata.modified_at.clone().into(),
        message_count: metadata.message_count,
        first_message: metadata.first_message.clone(),
    };
    let db = control_db_path().map_err(|error| error.message().clone())?;
    write_session_metadata(db.clone(), &writable).map_err(|error| error.message().clone())?;
    if let Some(goal) = &metadata.goal_json {
        write_session_goal(db, file.target_path.clone(), Some(goal)).map_err(|error| error.message().clone())?;
    }
    Ok(())
}

fn discard(files: &[ReceivingFile]) {
    for file in files {
        let _ = fs::remove_file(encode_node_utf8(&file.temp_path));
    }
}

fn archived_path_aliases(path: &JsString) -> [JsString; 2] {
    match path.strip_suffix(ARCHIVED_SESSION_SUFFIX) {
        Some(plain) => [plain, path.clone()],
        None => [path.clone(), path.clone() + ARCHIVED_SESSION_SUFFIX],
    }
}

/// Removes the older archives of `replaced_ids`. A copy that links older history replaces none:
/// an archive here can hold the only full transcript.
fn remove_archived_copies(files: &[ReceivingFile], replaced_ids: &HashSet<JsString>) -> Result<(), JsString> {
    let db = control_db_path().map_err(|error| error.message().clone())?;
    let arriving_paths = files
        .iter()
        .map(|file| file.target_path.clone())
        .collect::<HashSet<_>>();
    let stale_paths = list_archived_session_metadata(db.clone())
        .map_err(|error| error.message().clone())?
        .into_iter()
        .filter(|session| replaced_ids.contains(&session.id) && !arriving_paths.contains(&session.session_path))
        .map(|session| session.session_path)
        .collect::<Vec<_>>();
    for path in &stale_paths {
        for alias in archived_path_aliases(path) {
            let encoded = encode_node_utf8(&alias);
            let _copy = crate::core::session_history::lock_and_remove_search_copy(std::path::Path::new(&encoded))
                .map_err(|error| node_rm_error(&error, &alias))?;
            match fs::remove_file(encoded) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(node_rm_error(&error, &alias)),
            }
        }
    }
    remove_deleted_sessions_control_data(db, &stale_paths).map_err(|error| error.message().clone())
}

pub(crate) fn moved_file_to_frame(file: &MovedFile) -> Result<JsValue, JsString> {
    let metadata = serde_json::to_string(&file.metadata).map_err(|error| JsString::from(error.to_string()))?;
    let metadata = parse_lossless(&metadata).map_err(|error| JsString::from(error.to_string()))?;
    Ok(JsValue::object([
        ("sourcePath", JsValue::String(file.source_path.clone())),
        ("size", JsValue::Number(file.size as f64)),
        ("metadata", metadata),
    ]))
}

fn moved_file_from_frame(value: &JsValue) -> Option<MovedFile> {
    let source_path = value.get("sourcePath")?.as_string()?.clone();
    let size = match value.get("size")? {
        JsValue::Number(size) => *size,
        _ => return None,
    };
    if !size.is_finite() || size < 0.0 || size.fract() != 0.0 || size > 9_007_199_254_740_991.0 {
        return None;
    }
    let metadata = serde_json::from_value(value.get("metadata")?.to_serde().ok()?).ok()?;
    Some(MovedFile {
        source_path,
        size: size as u64,
        metadata,
    })
}

fn required_string(frame: &JsObject, key: &str) -> Option<JsString> {
    frame.get(key).and_then(JsValue::as_string).cloned()
}

fn probe(context: &CommandContext<'_>) -> ReceiveResult {
    let Some(session_id) = required_string(context.frame, "sessionId") else {
        return Err(MoveError::new("invalid_request", "sessionId and cwd are required").into());
    };
    let Some(cwd) = required_string(context.frame, "cwd") else {
        return Err(MoveError::new("invalid_request", "sessionId and cwd are required").into());
    };
    let existing = existing_session_path(&session_id)?;
    let mut result = JsObject::new();
    result.insert("cwdExists".into(), JsValue::Bool(is_directory(&target_folder(&cwd))));
    result.insert(
        "existingSession".into(),
        existing.map_or(JsValue::Null, JsValue::String),
    );
    context.respond(JsValue::Object(result));
    Ok(())
}

async fn prepare_cwd(context: &CommandContext<'_>) -> ReceiveResult {
    let Some(cwd) = required_string(context.frame, "cwd") else {
        return Err(MoveError::new("invalid_request", "cwd and a folder plan are required").into());
    };
    let plan = folder_plan_from_frame(context.frame.get("plan"))?;
    let message = prepare_folder(&cwd, &plan).await?;
    context.respond(JsValue::object([("message", JsValue::String(message))]));
    Ok(())
}

/// The transcripts a `begin` frame lists, the main one first; `None` when any is invalid.
fn requested_files(frame: &JsObject) -> Option<Vec<MovedFile>> {
    let Some(JsValue::Array(values)) = frame.get("files") else {
        return None;
    };
    let files = values.iter().map(moved_file_from_frame).collect::<Option<Vec<_>>>()?;
    (!files.is_empty()).then_some(files)
}

fn receiving_files(files: Vec<MovedFile>, transfer_id: &JsString) -> Result<Vec<ReceivingFile>, JsString> {
    files
        .into_iter()
        .map(|moved| {
            let target_path = target_path_for(&moved)?;
            Ok(ReceivingFile {
                moved,
                temp_path: target_path.clone() + MOVE_TEMP_MARKER + transfer_id,
                target_path,
                written: 0,
            })
        })
        .collect()
}

/// Creates each owner-only temp file, removing them all when one cannot be created.
fn create_temp_files(receiving: &[ReceivingFile]) -> Result<(), JsString> {
    for file in receiving {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if let Err(error) = options.open(encode_node_utf8(&file.temp_path)) {
            discard(receiving);
            return Err(node_fs_error(&error, "open", &file.temp_path));
        }
    }
    Ok(())
}

fn begin(context: &CommandContext<'_>) -> ReceiveResult {
    let files = requested_files(context.frame).ok_or_else(|| {
        protocol_error(
            "invalid_request",
            "files must list the session's transcripts, the main one first",
        )
    })?;
    if let Some(existing) = existing_session_path(&files[0].metadata.id)? {
        return Err(protocol_error(
            "already_exists",
            pi_js_compat::js_format!("The session is already on this machine: {}", existing),
        ));
    }
    let transfer_id: JsString = pi_ai::utils::random_uuid::random_uuid()
        .map_err(|error| JsString::from(error.to_string()))?
        .into();
    let receiving = receiving_files(files, &transfer_id)?;
    create_temp_files(&receiving)?;
    let paths = receiving
        .iter()
        .map(|file| JsValue::String(file.target_path.clone()))
        .collect();
    transfers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(transfer_id.clone(), receiving);
    context.respond(JsValue::object([
        ("transferId", JsValue::String(transfer_id)),
        ("paths", JsValue::Array(paths)),
    ]));
    Ok(())
}

fn frame_number(frame: &JsObject, key: &str) -> Option<f64> {
    match frame.get(key)? {
        JsValue::Number(number) => Some(*number),
        _ => None,
    }
}

fn chunk_index(frame: &JsObject) -> Result<usize, ReceiveError> {
    let index = frame_number(frame, "index").unwrap_or(f64::NAN);
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
        return Err(protocol_error("invalid_request", "index and data are required"));
    }
    Ok(index as usize)
}

/// Appends a chunk that starts at the file's written offset and returns the new offset.
fn append_chunk(file: &mut ReceivingFile, offset: Option<f64>, bytes: &[u8]) -> Result<u64, ReceiveError> {
    if offset != Some(file.written as f64) {
        let received = offset.map_or_else(|| "undefined".to_owned(), |value| value.to_string());
        return Err(protocol_error(
            "invalid_request",
            format!("Expected offset {}, got {}", file.written, received),
        ));
    }
    if file.written + bytes.len() as u64 > file.moved.size {
        return Err(protocol_error("invalid_request", "The chunk exceeds the file size"));
    }
    let mut output = OpenOptions::new()
        .append(true)
        .open(encode_node_utf8(&file.temp_path))
        .map_err(|error| node_fs_error(&error, "open", &file.temp_path))?;
    output
        .write_all(bytes)
        .map_err(|error| node_file_write_error_record(&error).message)?;
    file.written += bytes.len() as u64;
    Ok(file.written)
}

fn chunk(context: &CommandContext<'_>) -> ReceiveResult {
    let transfer_id = required_string(context.frame, "transferId").unwrap_or_default();
    let index = chunk_index(context.frame)?;
    let data = required_string(context.frame, "data")
        .ok_or_else(|| protocol_error("invalid_request", "index and data are required"))?;
    let offset = frame_number(context.frame, "offset");
    let bytes = pi_js_compat::base64::buffer_from_base64(data);
    let mut guard = transfers().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let files = guard
        .get_mut(&transfer_id)
        .ok_or_else(|| protocol_error("not_found", "No transfer with this transferId is open here"))?;
    let file = files
        .get_mut(index)
        .ok_or_else(|| protocol_error("invalid_request", "index and data are required"))?;
    let written = append_chunk(file, offset, &bytes)?;
    drop(guard);
    context.respond(JsValue::object([("written", JsValue::Number(written as f64))]));
    Ok(())
}

/// The received transcript bytes, decompressed when the transcript is archived.
fn read_received_transcript(file: &ReceivingFile, archived: bool) -> Result<Vec<u8>, JsString> {
    let bytes =
        fs::read(encode_node_utf8(&file.temp_path)).map_err(|error| node_read_error(&error, &file.temp_path))?;
    if !archived {
        return Ok(bytes);
    }
    zstd::stream::decode_all(bytes.as_slice()).map_err(|error| JsString::from(error.to_string()))
}

fn write_received_transcript(file: &ReceivingFile, archived: bool, text: String) -> Result<(), JsString> {
    let output = if archived {
        zstd::stream::encode_all(text.as_bytes(), 0).map_err(|error| JsString::from(error.to_string()))?
    } else {
        text.into_bytes()
    };
    let mut transcript = File::create(encode_node_utf8(&file.temp_path))
        .map_err(|error| node_fs_error(&error, "open", &file.temp_path))?;
    transcript
        .write_all(&output)
        .map_err(|error| node_file_write_error_record(&error).message)
}

/// The transcript text with its header's `parentSession` mapped to the moved parent, or
/// `None` when the header needs no change.
fn remap_parent_header(text: &str, files: &[ReceivingFile]) -> Result<Option<String>, JsString> {
    let (header_line, remainder) = match text.split_once('\n') {
        Some((header, rest)) => (header, Some(rest)),
        None => (text, None),
    };
    let mut header = parse_lossless(header_line)
        .map_err(|error| JsString::from(error.to_string()))?
        .into_object()
        .ok_or_else(|| JsString::from("Moved transcript header is not an object"))?;
    let parent = header.get("parentSession").and_then(JsValue::as_string).cloned();
    let Some(target_parent) = map_source_path(files, parent.as_ref()) else {
        return Ok(None);
    };
    if parent.as_ref() == Some(&target_parent) {
        return Ok(None);
    }
    header.insert("parentSession".into(), JsValue::String(target_parent));
    let header = stringify_lossless(&JsValue::Object(header));
    Ok(Some(match remainder {
        Some(rest) => format!("{}\n{}", header, rest),
        None => header,
    }))
}

/// Returns whether the transcript links older history.
fn map_parent_header(file: &ReceivingFile, files: &[ReceivingFile]) -> Result<bool, JsString> {
    let archived = file.moved.source_path.ends_with(ARCHIVED_SESSION_SUFFIX);
    let raw = read_received_transcript(file, archived)?;
    if let Some(rewritten) = remap_parent_header(&String::from_utf8_lossy(&raw), files)? {
        write_received_transcript(file, archived, rewritten)?;
    }
    Ok(links_older_history(&raw))
}

fn commit(context: &CommandContext<'_>) -> ReceiveResult {
    let transfer_id = required_string(context.frame, "transferId").unwrap_or_default();
    let files = transfers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&transfer_id)
        .ok_or_else(|| protocol_error("not_found", "No transfer with this transferId is open here"))?;
    let session_path = match persist_received_files(&files) {
        Ok(path) => path,
        Err(error) => {
            discard(&files);
            return Err(error);
        }
    };
    let mut response = JsObject::new();
    if let Some(path) = session_path {
        response.insert("sessionPath".into(), JsValue::String(path));
    }
    context.respond(JsValue::Object(response));
    Ok(())
}

/// Whether the transcript is a shortened copy whose older entries stay in an archive.
fn links_older_history(transcript: &[u8]) -> bool {
    transcript.split(|byte| *byte == b'\n').nth(1).is_some_and(|root| {
        parse_lossless(&*String::from_utf8_lossy(root))
            .ok()
            .and_then(|root| root.get("customType").and_then(JsValue::as_string).cloned())
            .is_some_and(|custom_type| custom_type == "older_history")
    })
}

fn persist_received_files(files: &[ReceivingFile]) -> Result<Option<JsString>, ReceiveError> {
    if let Some(incomplete) = files.iter().find(|file| file.written != file.moved.size) {
        return Err(protocol_error(
            "incomplete",
            format!(
                "Received {} of {} bytes of {}",
                incomplete.written,
                incomplete.moved.size,
                encode_node_utf8(&incomplete.moved.source_path)
            ),
        ));
    }
    let mut replaced_ids = HashSet::new();
    for file in files {
        if !map_parent_header(file, files)? {
            replaced_ids.insert(file.moved.metadata.id.clone());
        }
    }
    for file in files {
        let encoded = encode_node_utf8(&file.target_path);
        let _copy = crate::core::session_history::lock_and_remove_search_copy(std::path::Path::new(&encoded))
            .map_err(|error| node_rm_error(&error, &file.target_path))?;
        fs::rename(encode_node_utf8(&file.temp_path), encoded)
            .map_err(|error| node_fs_dest_error(&error, "rename", &file.temp_path, &file.target_path))?;
    }
    remove_archived_copies(files, &replaced_ids)?;
    for file in files {
        register_file(file, files)?;
    }
    Ok(files.first().map(|file| file.target_path.clone()))
}

fn abort(context: &CommandContext<'_>) {
    let transfer_id = required_string(context.frame, "transferId").unwrap_or_default();
    let files = transfers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&transfer_id)
        .unwrap_or_default();
    discard(&files);
    context.respond(JsValue::object([("aborted", JsValue::Bool(!files.is_empty()))]));
}

/// Handles one allowed step of a session transcript transfer.
pub async fn handle_move_session_receive(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let step = context
        .frame
        .get("step")
        .map(pi_js_compat::js_json::to_js_string)
        .and_then(Result::ok)
        .unwrap_or_else(|| "undefined".into());
    let result = match step.to_utf8_lossy().as_str() {
        "probe" => probe(context),
        "prepare_cwd" => prepare_cwd(context).await,
        "begin" => begin(context),
        "chunk" => chunk(context),
        "commit" => commit(context),
        "abort" => {
            abort(context);
            Ok(())
        }
        _ => {
            context.fail(
                "invalid_request",
                pi_js_compat::js_format!("Unknown move step: {}", step),
            );
            return Ok(());
        }
    };
    match result {
        Ok(()) => Ok(()),
        Err(ReceiveError::Protocol(error)) => {
            context.fail(error.code, error.message);
            Ok(())
        }
        Err(ReceiveError::Internal(error)) => Err(error),
    }
}
