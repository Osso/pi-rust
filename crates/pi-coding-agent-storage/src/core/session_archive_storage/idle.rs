//! Idle session archiving.

use std::collections::HashSet;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::exists_sync;
use rusqlite::Connection;

use crate::core::detached_job_cleanup::read_linux_process_references;
use crate::core::resident_session::is_resident_session;
use crate::core::session_control_db::{
    WritableSessionMetadata, list_runtime_mailbox_listeners, parse_process_identity, process_identity_is_alive,
    read_session_metadata, relocate_and_archive_session, relocate_and_unarchive_session, write_session_metadata,
};
use crate::core::session_manager::build_session_info;
use crate::core::sqlite::{
    ControlDbError, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS, configure_read_only_sqlite_database,
    create_read_only_sqlite_database,
};
use crate::utils::lockfile::{LockError, LockErrorCode, LockGuard, LockOptions};
use crate::utils::paths::{node_join, node_resolve};

#[cfg(test)]
#[path = "idle_tests.rs"]
mod tests;

const IDLE_AGE_MS: f64 = 30.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// An `.archive-temp-` file this old belongs to an archive or restore that died before cleanup.
const ABANDONED_TEMP_AGE_MS: f64 = 60.0 * 60.0 * 1000.0;
const ARCHIVE_TEMP_MARKER: &str = ".jsonl.archive-temp-";
const COMPARE_BUFFER_SIZE: usize = 64 * 1024;
const ACTIVE_AGENT_TRANSCRIPTS_SQL: &str = "
 SELECT session_path AS path FROM multi_agent_agents
 WHERE NOT json_valid(data) OR COALESCE(json_extract(data, '$.lifecycle'), '') NOT IN ('completed', 'failed', 'aborted')
 UNION SELECT json_extract(data, '$.transcript.path') AS path FROM multi_agent_agents
 WHERE json_valid(data) AND COALESCE(json_extract(data, '$.lifecycle'), '') NOT IN ('completed', 'failed', 'aborted')
";
/// `ACTIVE_AGENT_TRANSCRIPTS_SQL` without detached Bash/Pyrun job rows, which carry no transcript.
const ACTIVE_OWNER_AGENT_TRANSCRIPTS_SQL: &str = "
 SELECT session_path AS path FROM multi_agent_agents
 WHERE NOT json_valid(data) OR COALESCE(json_extract(data, '$.lifecycle'), '') NOT IN ('completed', 'failed', 'aborted')
   AND NOT (json_extract(data, '$.detached') IS 1 AND json_extract(data, '$.worker.adapter') IS 'runtime')
 UNION SELECT json_extract(data, '$.transcript.path') AS path FROM multi_agent_agents
 WHERE json_valid(data) AND COALESCE(json_extract(data, '$.lifecycle'), '') NOT IN ('completed', 'failed', 'aborted')
";
const RUNTIME_OWNERS_SQL: &str =
    "SELECT session_path, process_identity FROM multi_agent_runtime_owners WHERE process_identity IS NOT NULL";
/// `RUNTIME_OWNERS_SQL` without the runners of detached Bash/Pyrun jobs.
const SESSION_RUNTIME_OWNERS_SQL: &str = "
 SELECT owner.session_path, owner.process_identity FROM multi_agent_runtime_owners AS owner
 WHERE owner.process_identity IS NOT NULL AND NOT EXISTS (
   SELECT 1 FROM multi_agent_agents AS agent
   WHERE agent.session_path = owner.session_path AND agent.agent_id = owner.agent_id AND json_valid(agent.data)
     AND json_extract(agent.data, '$.detached') IS 1 AND json_extract(agent.data, '$.worker.adapter') IS 'runtime')
";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdleSessionArchiveResult {
    pub archived_paths: Vec<JsString>,
    pub errors: Vec<JsString>,
}

#[derive(Debug, Clone, Default)]
pub struct IdleSessionArchiveOptions {
    pub agent_dir: Option<JsString>,
    pub now: Option<f64>,
    pub current_session_path: Option<JsString>,
}

type ClaimCheck = dyn Fn() -> Result<(), CallbackError> + Send + Sync;

/// Runs blocking compression/IO off the caller's async executor thread.
pub async fn archive_idle_session_transcripts(
    db: &JsString,
    options: IdleSessionArchiveOptions,
) -> Result<IdleSessionArchiveResult, CallbackError> {
    let root = archive_root(&options)?;
    if !exists_sync(&root) {
        return Ok(IdleSessionArchiveResult::default());
    }
    let compromised = Arc::new(Mutex::new(None::<LockError>));
    let callback_state = Arc::clone(&compromised);
    let lock_options = LockOptions {
        on_compromised: Some(Arc::new(move |error| {
            *callback_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error);
        })),
        ..LockOptions::default()
    };
    let guard = match crate::utils::lockfile::acquire(Path::new(&encode_node_utf8(&root)), &lock_options).await {
        Ok(guard) => guard,
        Err(error) if error.code == LockErrorCode::Locked => return Ok(IdleSessionArchiveResult::default()),
        Err(error) if !exists_sync(&root) && error.message.contains("No such file or directory") => {
            return Ok(IdleSessionArchiveResult::default());
        }
        Err(error) => return Err(CallbackError::new(error.message)),
    };
    let guard = Arc::new(guard);
    let pass_state = Arc::clone(&compromised);
    let pass_guard = Arc::clone(&guard);
    let pass_check = move || assert_live_archive_claim(&pass_state, &pass_guard);
    let db = db.clone();
    let result = tokio::task::spawn_blocking(move || archive_pass(&db, &root, &options, &pass_check))
        .await
        .map_err(|error| CallbackError::new(error.to_string()))?;
    assert_live_archive_claim(&compromised, &guard)?;
    let guard = Arc::try_unwrap(guard).map_err(|_| CallbackError::new("Archive claim still has active references"))?;
    release_archive_claim(guard)?;
    result
}

fn archive_root(options: &IdleSessionArchiveOptions) -> Result<JsString, CallbackError> {
    let agent_dir = match &options.agent_dir {
        Some(path) => path.clone(),
        None => crate::config::get_agent_dir().map_err(CallbackError::from)?,
    };
    Ok(node_join(agent_dir, "sessions"))
}

fn assert_live_archive_claim(
    compromised: &Arc<Mutex<Option<LockError>>>,
    guard: &LockGuard,
) -> Result<(), CallbackError> {
    assert_archive_claim(compromised)?;
    if guard.is_released() {
        return Err(compromised_claim_error(
            "Unable to update lock within the stale threshold",
            Some(guard.path()),
        ));
    }
    Ok(())
}

fn assert_archive_claim(compromised: &Arc<Mutex<Option<LockError>>>) -> Result<(), CallbackError> {
    let error = compromised
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(error) = error else {
        return Ok(());
    };
    Err(compromised_claim_error(error.message, error.file))
}

/// `Date.prototype.toISOString` on an invalid date throws this RangeError.
fn invalid_time_value() -> CallbackError {
    NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::RangeError,
        "Invalid time value",
    )
    .into()
}

fn compromised_claim_error(message: impl Into<JsString>, file: Option<std::path::PathBuf>) -> CallbackError {
    let mut native =
        NativeNodeError::new("Error", message).with_property("code", JsValue::String("ECOMPROMISED".into()));
    if let Some(path) = file {
        native = native.with_property(
            "file",
            JsValue::String(pi_js_compat::node_fs::decode_node_path(path.as_os_str())),
        );
    }
    native.into()
}

fn release_archive_claim(guard: LockGuard) -> Result<(), CallbackError> {
    if guard.is_released() {
        return Ok(());
    }
    guard.release().map_err(|error| CallbackError::new(error.message))
}

/// Starts the archive without blocking runtime creation and returns its task for disposal to await.
pub fn run_idle_session_archive(
    db: &JsString,
    agent_dir: &JsString,
    current: Option<&JsString>,
) -> tokio::task::JoinHandle<()> {
    let db = db.clone();
    let options = IdleSessionArchiveOptions {
        agent_dir: Some(agent_dir.clone()),
        current_session_path: current.cloned(),
        now: None,
    };
    tokio::spawn(async move {
        match archive_idle_session_transcripts(&db, options).await {
            Ok(result) => report_archive_errors(result),
            Err(error) => eprintln!(
                "Idle session archive failed: {}",
                encode_node_utf8(&crate::utils::uncaught::format_console_error(&error))
            ),
        }
    })
}

fn report_archive_errors(result: IdleSessionArchiveResult) {
    for error in result.errors {
        eprintln!("Idle session archive: {}", encode_node_utf8(&error));
    }
}

fn archive_pass(
    db: &JsString,
    root: &JsString,
    options: &IdleSessionArchiveOptions,
    assert_claim: &ClaimCheck,
) -> Result<IdleSessionArchiveResult, CallbackError> {
    let mut result = IdleSessionArchiveResult::default();
    if !exists_sync(root) {
        return Ok(result);
    }
    let Some(references) = read_linux_process_references().map_err(CallbackError::from)? else {
        return Ok(result);
    };
    let mut protected = read_live_session_paths(db)?;
    if let Some(current) = options.current_session_path.as_ref().filter(|path| !path.is_empty()) {
        protected.insert(node_resolve("", current).map_err(CallbackError::from)?);
    }
    let now = options.now.unwrap_or_else(pi_js_compat::date::js_now_millis);
    remove_abandoned_archive_temps(root, &references, now, &mut result)?;
    let cutoff = now - IDLE_AGE_MS;
    for path in list_project_transcripts(root)? {
        assert_claim()?;
        let outcome = (|| {
            if references.contains(&realpath(&path)?)
                || protected.contains(&node_resolve("", &path).map_err(CallbackError::from)?)
            {
                return Ok(false);
            }
            archive_transcript(db, &path, cutoff, assert_claim)
        })();
        match outcome {
            Ok(true) => result.archived_paths.push(path + ".zst"),
            Ok(false) => {}
            Err(error) => result
                .errors
                .push(pi_js_compat::js_format!("{}: {}", path, error.message)),
        }
    }
    assert_claim()?;
    Ok(result)
}

fn node_io(error: &std::io::Error, syscall: &str, path: &JsString) -> CallbackError {
    NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(error, syscall, path)).into()
}

fn realpath(path: &JsString) -> Result<JsString, CallbackError> {
    fs::canonicalize(encode_node_utf8(path))
        .map(|path| pi_js_compat::node_fs::decode_node_path(path.as_os_str()))
        .map_err(|error| node_io(&error, "realpath", path))
}

/// Removes temp files left by a killed archive or restore: old enough and open in no process.
fn remove_abandoned_archive_temps(
    root: &JsString,
    references: &HashSet<JsString>,
    now: f64,
    result: &mut IdleSessionArchiveResult,
) -> Result<(), CallbackError> {
    for path in list_project_files(root, |name| name.contains(ARCHIVE_TEMP_MARKER))? {
        let outcome = (|| {
            let metadata =
                fs::symlink_metadata(encode_node_utf8(&path)).map_err(|error| node_io(&error, "lstat", &path))?;
            if mtime_ms(&metadata) > now - ABANDONED_TEMP_AGE_MS || references.contains(&realpath(&path)?) {
                return Ok(());
            }
            remove_force(&path)
        })();
        if let Err(error) = outcome {
            result
                .errors
                .push(pi_js_compat::js_format!("{}: {}", path, error.message));
        }
    }
    Ok(())
}

fn list_project_transcripts(root: &JsString) -> Result<Vec<JsString>, CallbackError> {
    list_project_files(root, |name| name.ends_with(".jsonl"))
}

/// Regular files one directory below `root` whose names match `select`.
fn list_project_files(root: &JsString, select: impl Fn(&JsString) -> bool) -> Result<Vec<JsString>, CallbackError> {
    let directories = read_directory_entries(root)?;
    let mut paths = Vec::new();
    for directory in directories {
        if !directory
            .file_type()
            .map_err(|error| node_io(&error, "scandir", root))?
            .is_dir()
        {
            continue;
        }
        let dir = node_join(
            root,
            pi_js_compat::node_fs::decode_node_path(directory.file_name().as_os_str()),
        );
        for file in read_directory_entries(&dir)? {
            let name = pi_js_compat::node_fs::decode_node_path(file.file_name().as_os_str());
            if file
                .file_type()
                .map_err(|error| node_io(&error, "scandir", &dir))?
                .is_file()
                && select(&name)
            {
                paths.push(node_join(&dir, name));
            }
        }
    }
    Ok(paths)
}

fn read_directory_entries(path: &JsString) -> Result<Vec<fs::DirEntry>, CallbackError> {
    let entries = fs::read_dir(encode_node_utf8(path)).map_err(|error| node_io(&error, "scandir", path))?;
    let mut entries = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| node_io(&error, "scandir", path))?;
    // Keep deterministic native filename-byte order before the Node UTF-8 decode boundary.
    entries.sort_by_key(std::fs::DirEntry::file_name);
    Ok(entries)
}

fn is_process_present(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return true;
    };
    !matches!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH))
}

/// Resolved transcript paths that a live Pi process or an unfinished agent still owns; archiving
/// them would pull the file out from under its writer. Running background jobs count.
pub fn read_live_session_paths(db: &JsString) -> Result<HashSet<JsString>, CallbackError> {
    read_live_paths(db, ACTIVE_AGENT_TRANSCRIPTS_SQL, RUNTIME_OWNERS_SQL)
}

/// `read_live_session_paths` without detached Bash/Pyrun jobs and their runners: a job runner
/// does not have the session open, and deletion stops its jobs (QA r137 F4).
pub fn read_live_session_owner_paths(db: &JsString) -> Result<HashSet<JsString>, CallbackError> {
    read_live_paths(db, ACTIVE_OWNER_AGENT_TRANSCRIPTS_SQL, SESSION_RUNTIME_OWNERS_SQL)
}

fn read_live_paths(db: &JsString, agents_sql: &str, owners_sql: &str) -> Result<HashSet<JsString>, CallbackError> {
    let mut paths = HashSet::new();
    for listener in list_runtime_mailbox_listeners(db).map_err(CallbackError::from)? {
        if let Some(path) = listener.session_path.filter(|path| !path.is_empty())
            && is_process_present(listener.pid)
        {
            paths.insert(node_resolve("", JsString::from(path)).map_err(CallbackError::from)?);
        }
    }
    let connection = create_read_only_sqlite_database(&encode_node_utf8(db)).map_err(CallbackError::from)?;
    configure_read_only_sqlite_database(&connection, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS)
        .map_err(CallbackError::from)?;
    for path in read_path_rows(&connection, agents_sql)? {
        paths.insert(node_resolve("", path).map_err(CallbackError::from)?);
    }
    paths.extend(read_live_runtime_owner_paths(&connection, owners_sql)?);
    extend_live_health_paths(&connection, &mut paths)?;
    Ok(paths)
}

fn extend_live_health_paths(connection: &Connection, paths: &mut HashSet<JsString>) -> Result<(), CallbackError> {
    let mut statement = connection.prepare("SELECT metadata.session_path AS path, health.pid FROM session_metadata AS metadata JOIN session_health AS health ON health.session_id = metadata.id WHERE health.pid IS NOT NULL").map_err(ControlDbError::from).map_err(CallbackError::from)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, JsString>(0)?, row.get::<_, u32>(1)?)))
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    for row in rows {
        let (path, pid) = row.map_err(ControlDbError::from).map_err(CallbackError::from)?;
        if is_process_present(pid) {
            paths.insert(node_resolve("", path).map_err(CallbackError::from)?);
        }
    }
    Ok(())
}

fn read_live_runtime_owner_paths(connection: &Connection, sql: &str) -> Result<Vec<JsString>, CallbackError> {
    let mut statement = connection.prepare(sql).map_err(ControlDbError::from)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, JsString>(0)?, row.get::<_, JsString>(1)?)))
        .map_err(ControlDbError::from)?;
    let mut paths = Vec::new();
    for row in rows {
        let (path, identity) = row.map_err(ControlDbError::from)?;
        if !path.is_empty()
            && parse_process_identity(identity).is_ok_and(|identity| process_identity_is_alive(&identity))
        {
            paths.push(node_resolve("", path).map_err(CallbackError::from)?);
        }
    }
    Ok(paths)
}

fn read_path_rows(connection: &Connection, sql: &str) -> Result<Vec<JsString>, CallbackError> {
    let mut statement = connection
        .prepare(sql)
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    let rows = statement
        .query_map([], |row| row.get::<_, Option<JsString>>(0))
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    let rows = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    Ok(rows.into_iter().flatten().filter(|path| !path.is_empty()).collect())
}

fn archive_transcript(
    db: &JsString,
    path: &JsString,
    cutoff: f64,
    assert_claim: &ClaimCheck,
) -> Result<bool, CallbackError> {
    let before = fs::symlink_metadata(encode_node_utf8(path)).map_err(|error| node_io(&error, "lstat", path))?;
    if !before.is_file() {
        return Ok(false);
    }
    let archive = path.clone() + ".zst";
    let recovers_publication = exists_sync(&archive);
    // Most transcripts are young; skip them before the metadata reads, which cost a control DB open each.
    if !recovers_publication && mtime_ms(&before) >= cutoff {
        return Ok(false);
    }
    let metadata = match read_session_metadata(db, path).map_err(CallbackError::from)? {
        Some(metadata) => Some(metadata),
        None => read_session_metadata(db, &archive).map_err(CallbackError::from)?,
    };
    if metadata
        .as_ref()
        .is_some_and(|metadata| crate::core::resident_session::is_resident_session_identity(&metadata.id, path))
    {
        return Ok(false);
    }
    if recovers_publication {
        return recover_published_archive(db, path, &before, assert_claim);
    }
    let temp = path.clone() + ".archive-temp-" + &pi_ai::utils::random_uuid::random_uuid()?;
    let outcome = compress_and_publish_archive(db, path, &temp, &before, metadata.is_none(), assert_claim);
    remove_force(&temp)?;
    outcome
}

fn compress_and_publish_archive(
    db: &JsString,
    path: &JsString,
    temp: &JsString,
    before: &Metadata,
    needs_index: bool,
    assert_claim: &ClaimCheck,
) -> Result<bool, CallbackError> {
    compress_transcript(path, temp, before.mode() & 0o777)?;
    assert_claim()?;
    if !archive_matches_original(path, temp)? {
        return Err(CallbackError::new(pi_js_compat::js_format!(
            "Archive differs from original: {}",
            path
        )));
    }
    if needs_index && !index_transcript(db, path, assert_claim)? {
        return Ok(false);
    }
    assert_claim()?;
    if !can_publish(db, path, before)? {
        return Ok(false);
    }
    preserve_archive_metadata(temp, before)?;
    publish_archive(db, path, temp)?;
    Ok(true)
}

fn preserve_archive_metadata(temp: &JsString, before: &Metadata) -> Result<(), CallbackError> {
    fs::set_permissions(
        encode_node_utf8(temp),
        fs::Permissions::from_mode(before.mode() & 0o777),
    )
    .map_err(|error| node_io(&error, "chmod", temp))?;
    let times = FileTimes::new()
        .set_accessed(stat_date_time(before.atime(), before.atime_nsec()))
        .set_modified(stat_date_time(before.mtime(), before.mtime_nsec()));
    File::open(encode_node_utf8(temp))
        .map_err(|error| node_io(&error, "open", temp))?
        .set_times(times)
        .map_err(|error| node_io(&error, "utime", temp))
}

fn compress_transcript(source: &JsString, target: &JsString, mode: u32) -> Result<(), CallbackError> {
    let mut input = File::open(encode_node_utf8(source)).map_err(|error| node_io(&error, "open", source))?;
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(encode_node_utf8(target))
        .map_err(|error| node_io(&error, "open", target))?;
    let mut encoder = zstd::stream::Encoder::new(output, 0).map_err(|error| CallbackError::new(error.to_string()))?;
    std::io::copy(&mut input, &mut encoder).map_err(|error| CallbackError::new(error.to_string()))?;
    encoder
        .finish()
        .map_err(|error| CallbackError::new(error.to_string()))?;
    Ok(())
}

fn recover_published_archive(
    db: &JsString,
    path: &JsString,
    before: &Metadata,
    assert_claim: &ClaimCheck,
) -> Result<bool, CallbackError> {
    let archive = path.clone() + ".zst";
    let identical = archive_matches_original(path, &archive)?;
    assert_claim()?;
    if !can_publish(db, path, before)? {
        return Ok(false);
    }
    if !identical {
        if read_session_metadata(db, &archive)
            .map_err(CallbackError::from)?
            .is_some()
        {
            relocate_and_unarchive_session(db, &archive, path).map_err(CallbackError::from)?;
        }
        unlink(&archive)?;
        return Ok(false);
    }
    if read_session_metadata(db, &archive)
        .map_err(CallbackError::from)?
        .is_none()
    {
        if read_session_metadata(db, path).map_err(CallbackError::from)?.is_none()
            && !index_transcript(db, path, assert_claim)?
        {
            return Ok(false);
        }
        assert_claim()?;
        crate::core::session_grants::revoke_session_root_before_removal(db, path);
        assert_claim()?;
        relocate_and_archive_session(db, path, &archive).map_err(CallbackError::from)?;
    }
    unlink(path)?;
    Ok(true)
}

fn can_publish(db: &JsString, path: &JsString, before: &Metadata) -> Result<bool, CallbackError> {
    let Some(references) = read_linux_process_references().map_err(CallbackError::from)? else {
        return Ok(false);
    };
    if references.contains(&realpath(path)?)
        || read_live_session_paths(db)?.contains(&node_resolve("", path).map_err(CallbackError::from)?)
    {
        return Ok(false);
    }
    let after = fs::symlink_metadata(encode_node_utf8(path)).map_err(|error| node_io(&error, "lstat", path))?;
    Ok(before.dev() as f64 == after.dev() as f64
        && before.ino() as f64 == after.ino() as f64
        && before.len() as f64 == after.len() as f64
        && mtime_ms(before) == mtime_ms(&after)
        && ctime_ms(before) == ctime_ms(&after))
}

fn index_transcript(db: &JsString, path: &JsString, assert_claim: &ClaimCheck) -> Result<bool, CallbackError> {
    let Some(info) = build_session_info(path) else {
        return Ok(false);
    };
    assert_claim()?;
    if is_resident_session(&info) {
        return Ok(false);
    }
    let created = pi_js_compat::date::to_iso_string_value(info.created).map_err(|_| invalid_time_value())?;
    let modified = pi_js_compat::date::to_iso_string_value(info.modified).map_err(|_| invalid_time_value())?;
    let metadata = WritableSessionMetadata {
        session_path: path.clone(),
        id: info.id,
        cwd: info.cwd,
        name: None,
        parent_session_path: info.parent_session_path,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: created.into(),
        modified_at: modified.into(),
        message_count: info.message_count as i64,
        first_message: info.first_message,
    };
    write_session_metadata(db, &metadata).map_err(CallbackError::from)?;
    Ok(true)
}

fn archive_matches_original(original: &JsString, archive: &JsString) -> Result<bool, CallbackError> {
    let mut source = File::open(encode_node_utf8(original)).map_err(|error| node_io(&error, "open", original))?;
    let compressed = File::open(encode_node_utf8(archive)).map_err(|error| node_io(&error, "open", archive))?;
    let mut decoded =
        zstd::stream::read::Decoder::new(compressed).map_err(|error| archive_decode_error(error, archive, false))?;
    let mut bytes = [0u8; COMPARE_BUFFER_SIZE];
    let mut expected = [0u8; COMPARE_BUFFER_SIZE];
    let mut position = 0u64;
    loop {
        let count = decoded
            .read(&mut bytes)
            .map_err(|error| archive_decode_error(error, archive, position > 0))?;
        if count == 0 {
            break;
        }
        let mut read = 0;
        while read < count {
            let part = source
                .read(&mut expected[read..count])
                .map_err(|error| node_io(&error, "read", original))?;
            if part == 0 {
                return Ok(false);
            }
            read += part;
        }
        if bytes[..count] != expected[..count] {
            return Ok(false);
        }
        position += count as u64;
    }
    Ok(source
        .metadata()
        .map_err(|error| node_io(&error, "fstat", original))?
        .len()
        == position)
}

fn archive_decode_error(error: std::io::Error, archive: &JsString, decoded_any: bool) -> CallbackError {
    if error.raw_os_error().is_some() {
        return node_io(&error, "read", archive);
    }
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        // Unhandled decompressor errors cross the process boundary rather than
        // being caught per file.
        let native = NativeNodeError::new("Error", "unexpected end of file")
            .with_property("errno", pi_js_compat::js_json::JsValue::Number(-5.0))
            .with_property("code", pi_js_compat::js_json::JsValue::String("Z_BUF_ERROR".into()));
        if decoded_any {
            crate::utils::uncaught::throw_native_uncaught(native);
        }
        // Early failures have schedule-dependent catch/uncaught behavior in
        // Node; the approved runtime-oddity policy keeps them catchable.
        return CallbackError::from(native);
    }
    CallbackError::new(error.to_string())
}

fn publish_archive(db: &JsString, source: &JsString, temp: &JsString) -> Result<(), CallbackError> {
    let target = source.clone() + ".zst";
    fs::hard_link(encode_node_utf8(temp), encode_node_utf8(&target)).map_err(|error| {
        let mut native = NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(&error, "link", temp));
        native.message = pi_js_compat::node_fs::node_fs_dest_error(&error, "link", temp, &target);
        CallbackError::from(native.with_property("dest", pi_js_compat::js_json::JsValue::String(target.clone())))
    })?;
    let outcome = (|| {
        crate::core::session_grants::revoke_session_root_before_removal(db, source);
        relocate_and_archive_session(db, source, &target).map_err(CallbackError::from)?;
        if let Err(error) = unlink(source) {
            relocate_and_unarchive_session(db, &target, source).map_err(CallbackError::from)?;
            return Err(error);
        }
        Ok(())
    })();
    if outcome.is_err() {
        remove_force(&target)?;
    }
    outcome
}

fn unlink(path: &JsString) -> Result<(), CallbackError> {
    fs::remove_file(encode_node_utf8(path)).map_err(|error| node_io(&error, "unlink", path))
}

fn remove_force(path: &JsString) -> Result<(), CallbackError> {
    match fs::remove_file(encode_node_utf8(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(node_io(&error, "unlink", path)),
    }
}

fn mtime_ms(metadata: &Metadata) -> f64 {
    metadata.mtime() as f64 * 1000.0 + metadata.mtime_nsec() as f64 / 1_000_000.0
}
fn ctime_ms(metadata: &Metadata) -> f64 {
    metadata.ctime() as f64 * 1000.0 + metadata.ctime_nsec() as f64 / 1_000_000.0
}
fn stat_date_time(seconds: i64, nanoseconds: i64) -> SystemTime {
    let millis = pi_js_compat::number::math_round(seconds as f64 * 1000.0 + nanoseconds as f64 / 1_000_000.0);
    let duration = Duration::from_millis(millis.abs() as u64);
    if millis < 0.0 {
        SystemTime::UNIX_EPOCH - duration
    } else {
        SystemTime::UNIX_EPOCH + duration
    }
}
