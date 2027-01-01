//! Persist the sessions owned by this server so it can reopen them on restart.

use pi_js_compat::js_json::JsValueParts;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::sync::Mutex;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless_pretty};
use pi_js_compat::node_fs::{node_file_write_error_record, node_fs_dest_error, node_fs_error, node_read_error};

// The read/modify/write must not interleave with another daemon command.
static OWNED_SESSIONS_WRITE: Mutex<()> = Mutex::new(());

pub fn owned_sessions_path() -> Result<JsString, JsString> {
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
    Ok(crate::utils::paths::node_join(agent_dir, "server-sessions.json"))
}

pub fn read_owned_sessions(path: &JsString) -> Result<Vec<JsObject>, JsString> {
    Ok(read_records(path)?
        .into_iter()
        .filter(|record| !is_stopped(record) && !is_archived(record))
        .collect())
}

fn is_stopped(record: &JsObject) -> bool {
    record.contains_key("projectFile") && record.get("stopped") == Some(&JsValue::Bool(true))
}

pub(crate) fn is_archived(record: &JsObject) -> bool {
    record.contains_key("projectFile") && record.get("archived") == Some(&JsValue::Bool(true))
}

pub(crate) fn saved_sessions() -> Result<Vec<JsObject>, JsString> {
    read_records(&owned_sessions_path()?)
}

pub(crate) fn update_project_name(id: &JsString, file: &JsString, name: Option<&JsString>) -> Result<(), JsString> {
    let path = owned_sessions_path()?;
    let _write = OWNED_SESSIONS_WRITE
        .lock()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut records = read_records(&path)?;
    let Some(record) = records
        .iter_mut()
        .find(|row| is_session_id(row, id) && row.get("projectFile").and_then(JsValue::as_string) == Some(file))
    else {
        return Ok(());
    };
    set_project_name(record, name);
    write_owned_sessions(&path, records)
}

pub(crate) fn set_project_archived(id: &JsString, file: &JsString, archived: bool) -> Result<(), JsString> {
    let path = owned_sessions_path()?;
    let _write = OWNED_SESSIONS_WRITE
        .lock()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut records = read_records(&path)?;
    let Some(record) = records
        .iter_mut()
        .find(|row| is_session_id(row, id) && row.get("projectFile").and_then(JsValue::as_string) == Some(file))
    else {
        return Err("Matching saved managed session record not found".into());
    };
    record.insert("stopped".into(), JsValue::Bool(true));
    if archived {
        record.insert("archived".into(), JsValue::Bool(true));
    } else {
        record.shift_remove("archived");
    }
    write_owned_sessions(&path, records)
}

pub(crate) fn remove_project_record(id: &JsString, file: &JsString) -> Result<(), JsString> {
    let path = owned_sessions_path()?;
    let _write = OWNED_SESSIONS_WRITE
        .lock()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut records = read_records(&path)?;
    records
        .retain(|row| !(is_session_id(row, id) && row.get("projectFile").and_then(JsValue::as_string) == Some(file)));
    write_owned_sessions(&path, records)
}

fn set_project_name(record: &mut JsObject, name: Option<&JsString>) {
    if let Some(name) = name {
        record.insert("name".into(), JsValue::String(name.clone()));
    } else {
        record.shift_remove("name");
    }
}

fn read_records(path: &JsString) -> Result<Vec<JsObject>, JsString> {
    let bytes = match fs::read(encode_node_utf8(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(node_read_error(&error, path)),
    };
    if let Some(sessions) = parse_owned_sessions(&String::from_utf8_lossy(&bytes)) {
        return Ok(sessions);
    }
    let warning = js_format!("pi server: ignoring {}: not a list of {}", path, "{ sessionId, cwd }");
    eprintln!("{}", encode_node_utf8(&warning));
    Ok(Vec::new())
}

fn parse_owned_sessions(text: &str) -> Option<Vec<JsObject>> {
    let JsValueParts::Array(sessions) = parse_lossless(text).ok()?.into_parts() else {
        return None;
    };
    sessions.into_iter().map(validate_owned_session).collect()
}

fn validate_owned_session(value: JsValue) -> Option<JsObject> {
    let JsValueParts::Object(session) = value.into_parts() else {
        return None;
    };
    session.get("sessionId")?.as_string()?;
    session.get("cwd")?.as_string()?;
    Some(session)
}

pub fn remember_owned_session(path: &JsString, session_id: &JsString, cwd: &JsString) -> Result<(), JsString> {
    remember_worker(path, session_id, cwd, None)
}

pub(crate) fn remember_worker(
    path: &JsString,
    session_id: &JsString,
    cwd: &JsString,
    project_file: Option<(JsString, Option<JsString>)>,
) -> Result<(), JsString> {
    let _write = OWNED_SESSIONS_WRITE
        .lock()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut sessions = read_records(path)?;
    if sessions
        .iter()
        .any(|record| is_session_id(record, session_id) && record.contains_key("projectFile") != project_file.is_some())
    {
        return Err("Session already belongs to a different account".into());
    }
    sessions.retain(|record| !is_session_id(record, session_id));
    let mut record = JsObject::new();
    record.insert("sessionId".into(), JsValue::String(session_id.clone()));
    record.insert("cwd".into(), JsValue::String(cwd.clone()));
    if let Some((file, name)) = project_file {
        set_project_name(&mut record, name.as_ref());
        record.insert("projectFile".into(), JsValue::String(file));
    }
    sessions.push(record);
    write_owned_sessions(path, sessions)
}

pub fn forget_owned_session(path: &JsString, session_id: &JsString) -> Result<(), JsString> {
    let _write = OWNED_SESSIONS_WRITE
        .lock()
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut sessions = read_records(path)?;
    if let Some(record) = sessions
        .iter_mut()
        .find(|r| is_session_id(r, session_id) && r.contains_key("projectFile"))
    {
        record.insert("stopped".into(), JsValue::Bool(true));
        return write_owned_sessions(path, sessions);
    }
    let count = sessions.len();
    sessions.retain(|record| !is_session_id(record, session_id));
    if sessions.len() == count {
        return Ok(());
    }
    write_owned_sessions(path, sessions)
}

fn is_session_id(record: &JsObject, session_id: &JsString) -> bool {
    record.get("sessionId").and_then(JsValue::as_string) == Some(session_id)
}

fn write_owned_sessions(path: &JsString, sessions: Vec<JsObject>) -> Result<(), JsString> {
    let temp = js_format!("{}.tmp", path);
    let mut file_options = OpenOptions::new();
    file_options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file_options, 0o600);
    let mut file = file_options
        .open(encode_node_utf8(&temp))
        .map_err(|error| node_fs_error(&error, "open", &temp))?;
    let content = JsValue::Array(sessions.into_iter().map(JsValue::Object).collect());
    let text = format!("{}\n", stringify_lossless_pretty(&content));
    file.write_all(text.as_bytes())
        .map_err(|error| node_file_write_error_record(&error).message)?;
    drop(file);
    fs::rename(encode_node_utf8(&temp), encode_node_utf8(path))
        .map_err(|error| node_fs_dest_error(&error, "rename", &temp, path))
}

/// Owned sessions the daemon will reopen at startup but has not reopened yet. An attach to
/// one of them waits for its restore instead of reporting the session as not running.
/// A session that is being reopened keeps one of the parallel restore places until it finishes.
#[derive(Default)]
pub struct RestoringSessions {
    pending: Mutex<std::collections::HashMap<JsString, Option<tokio::sync::OwnedSemaphorePermit>>>,
    finished: tokio::sync::Notify,
    #[cfg(target_os = "linux")]
    pub(super) parked: Mutex<std::collections::HashMap<String, ParkedProject>>,
    start_errors: Mutex<std::collections::HashMap<JsString, JsString>>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct ParkedProject {
    pub requests: Vec<super::server_command::RestartRequest>,
    pub stopping: bool,
}

impl RestoringSessions {
    /// Records why the last start of a session failed while the server keeps trying.
    pub fn set_start_error(&self, session_id: &JsString, error: JsString) {
        let mut errors = self.start_errors.lock().expect("start errors lock");
        errors.insert(session_id.clone(), error);
    }

    pub fn clear_start_error(&self, session_id: &JsString) {
        self.start_errors.lock().expect("start errors lock").remove(session_id);
    }

    /// Why the last start failed, for a session that this server still has to start.
    pub fn start_error(&self, session_id: &JsString) -> Option<JsString> {
        let error = self
            .start_errors
            .lock()
            .expect("start errors lock")
            .get(session_id)
            .cloned()?;
        let records = owned_sessions_path().and_then(|path| read_owned_sessions(&path)).ok()?;
        records
            .iter()
            .any(|record| is_session_id(record, session_id))
            .then_some(error)
    }

    /// Marks every recorded owned session pending. Call before serving clients; a manifest
    /// that cannot be read marks nothing, and the restore reports it.
    pub fn mark_recorded(&self) {
        let Ok(records) = owned_sessions_path().and_then(|path| read_owned_sessions(&path)) else {
            return;
        };
        let mut pending = self.pending.lock().expect("restoring sessions lock");
        pending.extend(
            records
                .iter()
                .filter_map(|record| Some((record.get("sessionId")?.as_string()?.clone(), None))),
        );
    }

    /// Marks `session_id` as being reopened in a restore `place`; `finish` gives the place back.
    pub fn begin(&self, session_id: &JsString, place: tokio::sync::OwnedSemaphorePermit) {
        let mut pending = self.pending.lock().expect("restoring sessions lock");
        pending.insert(session_id.clone(), Some(place));
    }

    pub fn finish(&self, session_id: &JsString) {
        self.pending.lock().expect("restoring sessions lock").remove(session_id);
        self.finished.notify_waiters();
    }

    pub fn finish_all(&self) {
        self.pending.lock().expect("restoring sessions lock").clear();
        self.finished.notify_waiters();
    }

    /// The end of the next restore; `None` when no session is pending. Take it before the check that
    /// it repeats, so a restore that finishes in between still wakes the waiter.
    pub fn next_finish(&self) -> Option<tokio::sync::futures::Notified<'_>> {
        let finished = self.finished.notified();
        let pending = self.pending.lock().expect("restoring sessions lock");
        (!pending.is_empty()).then_some(finished)
    }

    /// Waits until `session_id` is not pending; true if it was.
    pub async fn wait_for(&self, session_id: &JsString) -> bool {
        let mut waited = false;
        loop {
            // Created before the check, so a restore finishing in between still wakes it.
            let finished = self.finished.notified();
            if !self
                .pending
                .lock()
                .expect("restoring sessions lock")
                .contains_key(session_id)
            {
                return waited;
            }
            waited = true;
            finished.await;
        }
    }
}
