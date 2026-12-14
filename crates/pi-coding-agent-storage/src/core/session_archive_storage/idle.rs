//! Idle session archiving.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::exists_sync;
use rusqlite::Connection;

use crate::core::session_control_db::{
    list_runtime_mailbox_listeners, parse_process_identity, process_identity_is_alive,
};
use crate::core::sqlite::{
    ControlDbError, DEFAULT_SHARED_SQLITE_BUSY_TIMEOUT_MS, configure_read_only_sqlite_database,
    create_read_only_sqlite_database,
};
use crate::utils::lockfile::{LockError, LockErrorCode, LockGuard, LockOptions};
use crate::utils::paths::{node_join, node_resolve};

/// Archiving reads file modes, inode identities and Linux process references, so it builds on Unix only.
#[cfg(unix)]
mod archive;
#[cfg(unix)]
use archive::archive_pass;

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

/// Without Linux process references no transcript can be proven closed, so the pass skips every
/// transcript, as it does on Linux without `/proc`.
#[cfg(not(unix))]
fn archive_pass(
    _db: &JsString,
    _root: &JsString,
    _options: &IdleSessionArchiveOptions,
    _assert_claim: &ClaimCheck,
) -> Result<IdleSessionArchiveResult, CallbackError> {
    Ok(IdleSessionArchiveResult::default())
}

#[cfg(unix)]
fn is_process_present(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return true;
    };
    !matches!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH))
}

#[cfg(not(unix))]
fn is_process_present(pid: u32) -> bool {
    crate::core::runtime_process::process_exists(pid)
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
            && super::super::session_health::probe_listener_pid(
                listener.foreign_namespace,
                &listener.updated_at,
                listener.pid,
                is_process_present,
            )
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

const HEALTH_PATHS_SQL: &str =
    "SELECT metadata.session_path, health.pid, listener.runtime_instance_id, listener.updated_at
         FROM session_metadata AS metadata JOIN session_health AS health ON health.session_id = metadata.id
         LEFT JOIN runtime_mailbox_listeners AS listener ON listener.recipient_session_id = metadata.id
           AND listener.recipient_agent_id_key = '' AND listener.pid = health.pid
         WHERE health.pid IS NOT NULL";

fn extend_live_health_paths(connection: &Connection, paths: &mut HashSet<JsString>) -> Result<(), CallbackError> {
    let mut statement = connection
        .prepare(HEALTH_PATHS_SQL)
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, JsString>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(ControlDbError::from)
        .map_err(CallbackError::from)?;
    for row in rows {
        let (path, pid, instance, updated_at) = row.map_err(ControlDbError::from).map_err(CallbackError::from)?;
        let namespace = crate::core::session_control_db::foreign_listener_namespace(instance.as_deref());
        if super::super::session_health::probe_listener_pid(
            namespace,
            updated_at.as_deref().unwrap_or_default(),
            pid,
            is_process_present,
        ) {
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
            && let Ok(identity) = parse_process_identity(identity)
            && process_identity_is_alive(connection, &identity).map_err(CallbackError::from)?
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
