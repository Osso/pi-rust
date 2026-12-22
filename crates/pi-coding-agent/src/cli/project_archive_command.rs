//! Private one-shot archive, restore, rename, and delete for ended managed-project sessions.

use std::fs;
use std::path::Path;

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;

use crate::config::get_user_state_root;
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_archive_storage::{
    ARCHIVED_SESSION_SUFFIX, archive_persisted_session, read_live_session_paths, restore_archived_session,
};
use crate::core::session_control_db::{
    SessionMetadata, get_control_db_path, read_session_identity, read_session_metadata, retain_control_db_connection,
    write_session_name,
};
use crate::core::session_delete::{SessionDeleteResult, delete_session_tree};
use crate::core::session_manager::read_session_header;
use crate::utils::paths::node_resolve;

const FLAG: &str = "--project-archive";
const USAGE: &str = "usage: pi --project-archive archive|restore|delete <session-id> <absolute-original-jsonl-path>\n       pi --project-archive rename <session-id> <absolute-original-jsonl-path> <name>";

enum Operation {
    Archive,
    Restore,
    Rename(JsString),
    Delete,
}

impl Operation {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Restore => "restore",
            Self::Rename(_) => "rename",
            Self::Delete => "delete",
        }
    }
}

struct ProjectArchiveCommand {
    operation: Operation,
    session_id: JsString,
    original_path: JsString,
}

impl ProjectArchiveCommand {
    fn archived_path(&self) -> JsString {
        self.original_path.clone() + ARCHIVED_SESSION_SUFFIX
    }
}

/// Handles only the private flag. Other argv continues through normal CLI startup.
pub fn run_project_archive_command(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some(FLAG) {
        return None;
    }
    let result = parse_command(args).and_then(|command| {
        let root = get_user_state_root().map_err(|error| encode_node_utf8(error.message()))?;
        change_persisted_session(&get_control_db_path(root), &command)
    });
    Some(match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("pi --project-archive: {message}");
            1
        }
    })
}

fn parse_command(args: &[String]) -> Result<ProjectArchiveCommand, String> {
    let [_, operation, session_id, original_path, extra @ ..] = args else {
        return Err(USAGE.to_owned());
    };
    if session_id.is_empty() {
        return Err(USAGE.to_owned());
    }
    let operation = match (operation.as_str(), extra) {
        ("archive", []) => Operation::Archive,
        ("restore", []) => Operation::Restore,
        ("delete", []) => Operation::Delete,
        ("rename", [name]) => Operation::Rename(JsString::from(name)),
        _ => return Err(USAGE.to_owned()),
    };
    if !Path::new(original_path).is_absolute() || !original_path.ends_with(".jsonl") {
        return Err("expected an absolute original .jsonl path, without the .zst suffix".to_owned());
    }
    Ok(ProjectArchiveCommand {
        operation,
        session_id: JsString::from(session_id),
        original_path: JsString::from(original_path),
    })
}

struct PersistedMetadata {
    active: Option<SessionMetadata>,
    archived: Option<SessionMetadata>,
}

struct SelectedMetadata {
    metadata: SessionMetadata,
    completed: bool,
}

fn change_persisted_session(db: &JsString, command: &ProjectArchiveCommand) -> Result<(), String> {
    let persisted = read_persisted_metadata(db, command)?;
    let is_unlisted = persisted.active.is_none() && persisted.archived.is_none();
    if is_unlisted && matches!(command.operation, Operation::Delete) {
        return delete_unlisted_session(db, command);
    }
    let selected = select_metadata(command, persisted)?;
    validate_session(db, command, &selected.metadata)?;
    if selected.completed {
        return Ok(());
    }
    apply_operation(db, command)
}

/// Deletes a session that has no metadata. An already deleted session succeeds, so that the server
/// can repeat the operation after it failed to remove its own record.
fn delete_unlisted_session(db: &JsString, command: &ProjectArchiveCommand) -> Result<(), String> {
    validate_transcript_id(command)?;
    validate_inactive(db, command)?;
    delete_session_files(db, &command.original_path)
}

/// Deletes the transcript, its sub-agent sessions and their metadata.
fn delete_session_files(db: &JsString, original_path: &JsString) -> Result<(), String> {
    // A moved history can hold thousands of sub-agent sessions; each one reads the database.
    let _retained = retain_control_db_connection(db.clone()).map_err(|error| encode_node_utf8(error.message()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    match runtime.block_on(delete_session_tree(original_path, Some(db))) {
        SessionDeleteResult::Success { .. } => Ok(()),
        SessionDeleteResult::Failure { error, .. } => Err(encode_node_utf8(&error)),
    }
}

/// A transcript without metadata must name the requested session in its own header.
fn validate_transcript_id(command: &ProjectArchiveCommand) -> Result<(), String> {
    if !exists_sync(&command.original_path) {
        return Ok(());
    }
    let header = read_session_header(&command.original_path);
    let id = header.as_ref().and_then(|header| header.fields.get("id"));
    if id.and_then(JsValue::as_string) == Some(&command.session_id) {
        Ok(())
    } else {
        Err(exact_metadata_error())
    }
}

fn read_persisted_metadata(db: &JsString, command: &ProjectArchiveCommand) -> Result<PersistedMetadata, String> {
    let original = read_exact_metadata(db, command, &command.original_path)?;
    let compressed = read_exact_metadata(db, command, &command.archived_path())?;
    let (active, legacy_archived) = match original {
        Some(metadata) if is_archived(&metadata) => (None, Some(metadata)),
        Some(metadata) => (Some(metadata), None),
        None => (None, None),
    };
    let compressed_archived = compressed.filter(is_archived);
    if legacy_archived.is_some() && compressed_archived.is_some() {
        return Err(ambiguous_metadata_error());
    }
    Ok(PersistedMetadata {
        active,
        archived: legacy_archived.or(compressed_archived),
    })
}

fn select_metadata(command: &ProjectArchiveCommand, persisted: PersistedMetadata) -> Result<SelectedMetadata, String> {
    let archived_path = command.archived_path();
    match (&command.operation, persisted.active, persisted.archived) {
        (Operation::Archive | Operation::Rename(_) | Operation::Delete, Some(metadata), None)
        | (Operation::Restore, None, Some(metadata)) => Ok(SelectedMetadata {
            metadata,
            completed: false,
        }),
        (Operation::Archive, None, Some(metadata)) => select_archive_retry(command, &archived_path, metadata),
        (Operation::Restore, Some(metadata), None) => select_restore_retry(command, &archived_path, metadata),
        (Operation::Rename(_), None, Some(_)) => {
            Err("archived sessions cannot be renamed by --project-archive".to_owned())
        }
        (Operation::Delete, None, Some(_)) => {
            Err("archived sessions cannot be deleted by --project-archive".to_owned())
        }
        (_, None, None) => Err(exact_metadata_error()),
        (_, Some(_), Some(_)) => Err(ambiguous_metadata_error()),
    }
}

fn select_archive_retry(
    command: &ProjectArchiveCommand,
    archived_path: &JsString,
    metadata: SessionMetadata,
) -> Result<SelectedMetadata, String> {
    if !is_regular_file(archived_path) || exists_sync(&command.original_path) {
        return Err("archived metadata exists, but the completed archive file state could not be verified".to_owned());
    }
    Ok(SelectedMetadata {
        metadata,
        completed: true,
    })
}

fn select_restore_retry(
    command: &ProjectArchiveCommand,
    archived_path: &JsString,
    metadata: SessionMetadata,
) -> Result<SelectedMetadata, String> {
    if !is_regular_file(&command.original_path) || exists_sync(archived_path) {
        return Err("active metadata exists, but the completed restore file state could not be verified".to_owned());
    }
    Ok(SelectedMetadata {
        metadata,
        completed: true,
    })
}

fn apply_operation(db: &JsString, command: &ProjectArchiveCommand) -> Result<(), String> {
    match &command.operation {
        Operation::Archive => archive_persisted_session(db, &command.original_path),
        Operation::Restore => restore_archived_session(db, &command.archived_path()),
        Operation::Delete => return delete_session_files(db, &command.original_path),
        Operation::Rename(name) => return rename_persisted_session(db, &command.original_path, name),
    }
    .map_err(|error| encode_node_utf8(error.message()))?;
    Ok(())
}

fn rename_persisted_session(db: &JsString, original_path: &JsString, name: &JsString) -> Result<(), String> {
    if !is_regular_file(original_path) {
        return Err("cannot rename session without its original session file".to_owned());
    }
    write_session_name(db.clone(), original_path.clone(), Some(name), None)
        .map_err(|error| encode_node_utf8(error.message()))?;
    Ok(())
}

fn read_exact_metadata(
    db: &JsString,
    command: &ProjectArchiveCommand,
    path: &JsString,
) -> Result<Option<SessionMetadata>, String> {
    let metadata =
        read_session_metadata(db.clone(), path.clone()).map_err(|error| encode_node_utf8(error.message()))?;
    if metadata
        .as_ref()
        .is_some_and(|metadata| metadata.id != command.session_id)
    {
        return Err(exact_metadata_error());
    }
    Ok(metadata)
}

fn is_archived(metadata: &SessionMetadata) -> bool {
    metadata.is_archived == Some(true)
}

fn ambiguous_metadata_error() -> String {
    "ambiguous active and archived metadata for the exact session ID and path".to_owned()
}

fn exact_metadata_error() -> String {
    "no resumable main-session metadata matches the exact session ID and path".to_owned()
}

fn validate_session(db: &JsString, command: &ProjectArchiveCommand, metadata: &SessionMetadata) -> Result<(), String> {
    let needs_messages = !matches!(command.operation, Operation::Delete);
    if needs_messages && metadata.message_count <= 0 {
        return Err("session is not resumable: its persisted message count is zero".to_owned());
    }
    if is_resident_session_identity(&metadata.id, &command.original_path) {
        return Err("resident sessions cannot be changed by --project-archive".to_owned());
    }
    let identity = read_session_identity(db, &command.session_id).map_err(|error| encode_node_utf8(error.message()))?;
    if !identity
        .is_some_and(|identity| identity.is_main && identity.session_path == encode_node_utf8(&metadata.session_path))
    {
        return Err("session is not an eligible main session; sub-agent and tool sessions are excluded".to_owned());
    }
    validate_inactive(db, command)
}

fn validate_inactive(db: &JsString, command: &ProjectArchiveCommand) -> Result<(), String> {
    let live = read_live_session_paths(db).map_err(|error| encode_node_utf8(&error.message))?;
    let archived_path = command.archived_path();
    for path in [&command.original_path, &archived_path] {
        let resolved = node_resolve("", path.clone()).map_err(|error| error.to_string())?;
        if live.contains(&resolved) {
            return Err(format!(
                "session is still active; stop it before running {}",
                command.operation.as_str()
            ));
        }
    }
    Ok(())
}

fn is_regular_file(path: &JsString) -> bool {
    fs::metadata(encode_node_utf8(path)).is_ok_and(|metadata| metadata.is_file())
}
