//! One Claude mirror per Pi session; rebuilds use Pi history as authority.

use super::{
    convert, native_prefix,
    session_records::{self, RecordWriter},
};
use pi_ai::types::{Context, Message};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn association_io_error(error: &std::io::Error, syscall: &str, path: &Path) -> CallbackError {
    CallbackError::new(pi_js_compat::node_fs::node_fs_error(
        error,
        syscall,
        &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
    ))
}

fn remove_session_transcript(path: &Path) -> Result<(), CallbackError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CallbackError::new(error.to_string())),
    }
}

fn remove_session_companion_dir(path: &Path) -> Result<(), CallbackError> {
    match std::fs::remove_dir_all(path.with_extension("")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CallbackError::new(error.to_string())),
    }
}

struct Mirror {
    id: String,
    cursor: usize,
    cwd: PathBuf,
    rebuild: bool,
    rotate: bool,
}

pub struct SessionStore {
    pub claude_dir: PathBuf,
    agent_dir: PathBuf,
    mirrors: HashMap<JsString, Mirror>,
    pub verification_logs: Option<super::logging::Logs>,
    pub verification_ui: Option<Arc<dyn crate::core::extensions::types::ExtensionUiContext>>,
}

impl SessionStore {
    pub fn from_environment() -> Result<Self, CallbackError> {
        let claude_dir = match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(
                pi_js_compat::node_os::homedir()
                    .map_err(|e| CallbackError::new(e.to_string()))?
                    .to_utf8()
                    .map_err(|e| CallbackError::new(e.to_string()))?,
            )
            .join(".claude"),
        };
        let agent_dir = PathBuf::from(
            crate::config::get_agent_dir()
                .map_err(|e| CallbackError::new(e.to_string()))?
                .to_utf8()
                .map_err(|e| CallbackError::new(e.to_string()))?,
        );
        Ok(Self::at(claude_dir, agent_dir))
    }
    pub fn at(claude_dir: PathBuf, agent_dir: PathBuf) -> Self {
        Self {
            claude_dir,
            agent_dir,
            mirrors: HashMap::new(),
            verification_ui: None,
            verification_logs: None,
        }
    }

    fn association_path(&self, key: &JsString) -> Result<PathBuf, CallbackError> {
        let encoded = pi_js_compat::string::encode_uri_component(key).map_err(|e| CallbackError::new(e.to_string()))?;
        Ok(self
            .agent_dir
            .join("claude-bridge-sessions")
            .join(format!("{encoded}.json")))
    }
    fn recorded(&self, key: &JsString, cwd: &Path) -> Result<Option<String>, CallbackError> {
        if key == "(none)" {
            return Ok(None);
        }
        let path = self.association_path(key)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                let path = path
                    .to_str()
                    .map(JsString::from)
                    .ok_or_else(|| CallbackError::new("Invalid Claude association path"))?;
                return Err(CallbackError::new(pi_js_compat::node_fs::node_read_error(
                    &error, &path,
                )));
            }
        };
        // readFileSync(recordPath(piSessionId), "utf8")
        let text = String::from_utf8_lossy(&bytes);
        let value = match js_json::parse_lossless(text.as_ref()) {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        if value
            .get("cwd")
            .and_then(JsValue::as_string)
            .is_some_and(|v| cwd.to_str().is_some_and(|cwd| v == cwd))
        {
            value
                .get("sessionId")
                .and_then(JsValue::as_string)
                .map(|s| s.to_utf8().map_err(|e| CallbackError::new(e.to_string())))
                .transpose()
        } else {
            Ok(None)
        }
    }
    fn read_recorded_session(&self, key: &JsString, cwd: &Path) -> Result<Option<String>, CallbackError> {
        match self.recorded(key, cwd) {
            Ok(id) => Ok(id),
            Err(error) => {
                if let Some(logs) = &self.verification_logs {
                    logs.debug_error(
                        pi_js_compat::js_format!(
                            "WARNING: could not read the recorded session for pi session {}:",
                            key
                        ),
                        &error,
                    )?;
                }
                Ok(None)
            }
        }
    }

    fn read_previous_session(&self, id: &str, cwd: &Path) -> Result<Vec<JsValue>, CallbackError> {
        let records = session_records::session_path(&self.claude_dir, cwd, id)
            .and_then(|path| session_records::read_records(&path));
        match records {
            Ok(records) => Ok(records),
            Err(error) => {
                if let Some(logs) = &self.verification_logs {
                    logs.debug_error(
                        pi_js_compat::js_format!("WARNING: could not read session {}:", JsString::from(id).slice(0, 8)),
                        &error,
                    )?;
                }
                Ok(Vec::new())
            }
        }
    }

    pub fn record(&mut self, key: &JsString, id: String, cursor: usize, cwd: &Path) -> Result<(), CallbackError> {
        self.mirrors.insert(
            key.clone(),
            Mirror {
                id: id.clone(),
                cursor,
                cwd: cwd.to_path_buf(),
                rebuild: false,
                rotate: false,
            },
        );
        if key == "(none)" {
            return Ok(());
        }
        if let Err(error) = self.write_association(key, &id, cwd)
            && let Some(logs) = &self.verification_logs
        {
            logs.debug_error(
                pi_js_compat::js_format!(
                    "WARNING: could not record session {} for pi session {}:",
                    JsString::from(id).slice(0, 8),
                    key
                ),
                &error,
            )?;
        }
        Ok(())
    }

    fn write_association(&self, key: &JsString, id: &str, cwd: &Path) -> Result<(), CallbackError> {
        let cwd = cwd
            .to_str()
            .ok_or_else(|| CallbackError::new("Invalid Claude working directory"))?;
        let path = self.association_path(key)?;
        let parent = path
            .parent()
            .ok_or_else(|| CallbackError::new("Invalid Claude association path"))?;
        std::fs::create_dir_all(parent).map_err(|error| association_io_error(&error, "mkdir", parent))?;
        let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let content = JsValue::object([
            ("sessionId", JsValue::String(id.into())),
            ("cwd", JsValue::String(cwd.into())),
        ]);
        std::fs::write(&temp, js_json::stringify_lossless(&content))
            .map_err(|error| association_io_error(&error, "open", &temp))?;
        std::fs::rename(&temp, &path).map_err(|error| {
            CallbackError::new(pi_js_compat::node_fs::node_fs_dest_error(
                &error,
                "rename",
                &pi_js_compat::node_fs::decode_node_path(temp.as_os_str()),
                &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
            ))
        })
    }
    pub fn complete(&mut self, key: &JsString, id: String, cursor: usize, cwd: &Path) -> Result<(), CallbackError> {
        let old = self.mirrors.get(key);
        let cursor = old.map_or(cursor, |m| m.cursor.max(cursor));
        if let Some(logs) = &self.verification_logs {
            logs.debug(pi_js_compat::js_format!(
                "provider: query done, session={}, cursor={}",
                super::logging::truncate_session_id(&id),
                cursor
            ))?;
        }
        let rebuild = old.is_some_and(|m| m.rebuild);
        let rotate = old.is_some_and(|m| m.rotate);
        self.record(key, id, cursor, cwd)?;
        if rebuild {
            self.mark_rebuild(key, rotate);
        }
        Ok(())
    }

    pub fn seed_live_session(&mut self, key: &JsString, id: String, cwd: &Path) {
        self.mirrors.entry(key.clone()).or_insert(Mirror {
            id,
            cursor: 0,
            cwd: cwd.to_path_buf(),
            rebuild: true,
            rotate: true,
        });
    }

    pub fn advance_cursor(&mut self, key: &JsString, cursor: usize) {
        if let Some(mirror) = self.mirrors.get_mut(key) {
            mirror.cursor = cursor;
        }
    }

    pub fn preserve_unowned(&self, key: &JsString, context: &Context) -> bool {
        let prior = context
            .messages
            .iter()
            .rev()
            .take_while(|m| matches!(m, Message::User(_)))
            .count();
        let count = context.messages.len() - prior;
        key == "(none)" && self.mirrors.get(key).is_some_and(|m| !m.rebuild && count < m.cursor)
    }

    pub fn delete_ephemeral(&self, key: &JsString, id: &str, cwd: &Path) -> Result<(), CallbackError> {
        if self.mirrors.get(key).is_some_and(|mirror| mirror.id == id) {
            if let Some(logs) = &self.verification_logs {
                logs.debug(pi_js_compat::js_format!(
                    "provider: query done, ignoring captured session {} to preserve shared session",
                    super::logging::truncate_session_id(id)
                ))?;
            }
            return Ok(());
        }
        let path = session_records::session_path(&self.claude_dir, cwd, id)?;
        remove_session_transcript(&path)?;
        if let Some(logs) = &self.verification_logs {
            logs.debug(pi_js_compat::js_format!(
                "provider: query done, deleted ephemeral session {} to preserve shared session",
                super::logging::truncate_session_id(id)
            ))?;
            logs.debug(pi_js_compat::js_format!(
                "provider: query done, ignoring captured session {} to preserve shared session",
                super::logging::truncate_session_id(id)
            ))?;
        }
        remove_session_companion_dir(&path)
    }

    pub(super) fn mirror_id(&self, key: &JsString) -> Option<&str> {
        self.mirrors.get(key).map(|m| m.id.as_str())
    }
    pub(super) fn mirror_count(&self) -> usize {
        self.mirrors.len()
    }
    pub fn clear(&mut self) {
        self.mirrors.clear();
    }

    #[cfg(test)]
    pub(super) fn needs_rebuild(&self, key: &JsString) -> bool {
        self.mirrors.get(key).is_some_and(|m| m.rebuild)
    }
    pub(super) fn debug_shared_session(&self, key: &JsString) -> JsValue {
        self.mirrors
            .get(key)
            .or_else(|| self.mirrors.get(&JsString::from("(none)")))
            .map_or(JsValue::Null, |m| {
                JsValue::object([
                    ("sessionId", JsValue::String(super::logging::truncate_session_id(&m.id))),
                    ("cursor", JsValue::Number(m.cursor as f64)),
                ])
            })
    }
    pub fn mark_rebuild(&mut self, key: &JsString, rotate: bool) {
        if let Some(mirror) = self.mirrors.get_mut(key) {
            mirror.rebuild = true;
            mirror.rotate |= rotate;
        }
    }

    pub fn sync(
        &mut self,
        key: &JsString,
        context: &Context,
        cwd: &Path,
        model: &str,
    ) -> Result<Option<String>, CallbackError> {
        let mut start = context.messages.len();
        while start > 0 && matches!(context.messages[start - 1], Message::User(_)) {
            start -= 1;
        }
        let prior = &context.messages[..start];
        if let Some(id) = self.reuse_session(key, prior, cwd)? {
            return Ok(Some(id));
        }
        let mirror = self.mirrors.get(key);
        if key == "(none)" && mirror.is_some_and(|m| !m.rebuild && prior.len() < m.cursor) {
            if let (Some(logs), Some(mirror)) = (&self.verification_logs, mirror) {
                logs.debug(pi_js_compat::js_format!(
                    "Case 1 synthetic: clean start for shorter context, preserving shared session {}, cursor={}",
                    super::logging::truncate_session_id(&mirror.id),
                    mirror.cursor
                ))?;
                logs.debug(format!(
                    "syncResult: path=clean-start preserve-shared sessionId={} cursor={}",
                    mirror.id, mirror.cursor
                ))?;
            }
            return Ok(None);
        }
        if prior.is_empty() {
            if let Some(logs) = &self.verification_logs {
                logs.debug(format!(
                    "Case 1: clean start, {} total messages",
                    context.messages.len()
                ))?;
                logs.debug("syncResult: path=clean-start")?;
            }
            return Ok(None);
        }
        self.rebuild_session(key, context, prior, cwd, model)
    }

    fn reuse_session(
        &mut self,
        key: &JsString,
        prior: &[Message],
        cwd: &Path,
    ) -> Result<Option<String>, CallbackError> {
        let mirror_in_cwd = self.mirrors.get(key).filter(|mirror| mirror.cwd == cwd);
        let Some(mirror) = mirror_in_cwd.filter(|mirror| !mirror.rebuild && prior.len() >= mirror.cursor) else {
            return Ok(None);
        };
        let missed = &prior[mirror.cursor..];
        if !(missed.is_empty() || matches!(missed, [Message::Assistant(_)])) {
            return Ok(None);
        }
        let id = mirror.id.clone();
        if let Some(logs) = &self.verification_logs {
            logs.debug(if missed.is_empty() {
                pi_js_compat::js_format!(
                    "Case 3: resuming session {}, cursor={}",
                    super::logging::truncate_session_id(&id),
                    mirror.cursor
                )
            } else {
                pi_js_compat::js_format!(
                    "Case 3: advanced cursor past trailing assistant, resuming session {}, cursor={}",
                    super::logging::truncate_session_id(&id),
                    prior.len()
                )
            })?;
        }
        if let Some(logs) = &self.verification_logs {
            logs.debug(format!(
                "syncResult: path=reuse sessionId={} cursor={}",
                id,
                prior.len()
            ))?;
        }
        if !missed.is_empty()
            && let Some(mirror) = self.mirrors.get_mut(key)
        {
            mirror.cursor = prior.len();
        }
        Ok(Some(id))
    }

    fn rebuild_session(
        &mut self,
        key: &JsString,
        context: &Context,
        prior: &[Message],
        cwd: &Path,
        model: &str,
    ) -> Result<Option<String>, CallbackError> {
        let mirror = self.mirrors.get(key);
        let (old_id, native) = self.read_rebuild_source(key, mirror, cwd)?;
        let mirror_preserving_id = mirror.filter(|mirror| !mirror.rotate);
        if let Some(mirror) = mirror_preserving_id.filter(|mirror| mirror.cwd != cwd) {
            let previous_path = session_records::session_path(&self.claude_dir, &mirror.cwd, &mirror.id)?;
            remove_session_files(&previous_path)?;
        }
        let id = match mirror_preserving_id {
            Some(m) => m.id.clone(),
            None => session_records::new_id()?,
        };
        let writer = self.import_session_records(context, prior, &native, &id, cwd, model)?;
        let path = self.replace_session_records(cwd, &id, &writer.records)?;
        self.verify_rebuilt_session(&path, &id, cwd, writer.records.len())?;
        if let Some(logs) = &self.verification_logs {
            log_rebuild_case(logs, mirror, old_id.as_deref(), &id, prior.len(), writer.records.len())?;
            logs.debug_session_paths(&super::logging::truncate_session_id(&id), cwd, &path)?;
            log_rebuild_result(logs, mirror, &id, prior.len())?;
        }
        self.record(key, id.clone(), prior.len(), cwd)?;
        Ok(Some(id))
    }

    /// The session the rebuild starts from and its native records (empty when there is none).
    fn read_rebuild_source(
        &self,
        key: &JsString,
        mirror: Option<&Mirror>,
        cwd: &Path,
    ) -> Result<(Option<String>, Vec<JsValue>), CallbackError> {
        let old_id = match mirror {
            Some(mirror) => Some(mirror.id.clone()),
            None => self.read_recorded_session(key, cwd)?,
        };
        let previous_cwd = mirror.map_or(cwd, |mirror| mirror.cwd.as_path());
        let native = match old_id.as_deref() {
            Some(id) => self.read_previous_session(id, previous_cwd)?,
            None => Vec::new(),
        };
        Ok((old_id, native))
    }

    /// Writes `records` as session `id`, replacing any existing transcript.
    fn replace_session_records(&self, cwd: &Path, id: &str, records: &[JsValue]) -> Result<PathBuf, CallbackError> {
        let path = session_records::session_path(&self.claude_dir, cwd, id)?;
        if path.exists() {
            remove_session_files(&path)?;
        }
        session_records::write_records(&path, records)?;
        Ok(path)
    }

    fn verify_rebuilt_session(
        &self,
        path: &Path,
        id: &str,
        cwd: &Path,
        record_count: usize,
    ) -> Result<(), CallbackError> {
        for warning in super::session_verify::verify_written_session(path, id, record_count)? {
            if let Some(logs) = &self.verification_logs {
                logs.session_warning(path, cwd, &warning)?;
            }
            if let Some(ui) = &self.verification_ui {
                let cwd: JsString = cwd
                    .to_str()
                    .ok_or_else(|| CallbackError::new("Invalid Claude working directory"))?
                    .into();
                ui.notify(
                    &super::session_verify::warning_message(&warning, &cwd)?,
                    Some(crate::core::extensions::types::NotifyType::Warning),
                )?;
            }
        }
        Ok(())
    }

    fn import_session_records(
        &self,
        context: &Context,
        prior: &[Message],
        native: &[JsValue],
        id: &str,
        cwd: &Path,
        model: &str,
    ) -> Result<RecordWriter, CallbackError> {
        let converted = self.convert_prior_messages(context, prior)?;
        let (mut prefix, covered) = native_prefix::native_prefix(native, &converted)?;
        self.log_native_prefix(native.len(), prefix.len(), covered, converted.len())?;
        let (attachments, skipped) = native_prefix::tail_attachments(native, &prefix, &converted, covered)?;
        self.log_attachments(skipped, &attachments)?;
        for record in &mut prefix {
            if let JsValue::Object(fields) = record {
                fields.insert("sessionId".into(), JsValue::String(id.into()));
            }
        }
        let mut writer = RecordWriter::new(id, cwd, model, prefix)?;
        for (index, message) in converted[covered..].iter().enumerate() {
            writer.import_message(message)?;
            for attachment in attachments.get(&index).into_iter().flatten() {
                writer.attachment(attachment.clone())?;
            }
        }
        Ok(writer)
    }

    /// Converts prior Pi messages to Claude messages and repairs tool-call pairing.
    fn convert_prior_messages(&self, context: &Context, prior: &[Message]) -> Result<Vec<JsValue>, CallbackError> {
        let tool_names = convert::custom_tool_name_map(context.tools.as_deref().unwrap_or_default());
        let report = convert::convert_messages_report(prior, &tool_names)?;
        if let Some(logs) = &self.verification_logs {
            logs.debug_conversion(prior.len(), &report)?;
        }
        let converted = super::repair::repair_tool_pairing(&report.messages);
        if converted.len() != report.messages.len()
            && let Some(logs) = &self.verification_logs
        {
            logs.debug(format!(
                "convertAndImportMessages: repairToolPairing {} → {} msgs",
                report.messages.len(),
                converted.len()
            ))?;
        }
        Ok(converted)
    }

    fn log_native_prefix(
        &self,
        native_count: usize,
        kept: usize,
        covered: usize,
        converted_count: usize,
    ) -> Result<(), CallbackError> {
        let Some(logs) = self.verification_logs.as_ref().filter(|_| native_count != 0) else {
            return Ok(());
        };
        logs.debug(format!(
            "convertAndImportMessages: kept {kept} of {native_count} CC records, covering {covered}/{converted_count} msgs"
        ))
    }

    /// `attachments` maps tail message indexes to the attachments carried onto them.
    fn log_attachments(
        &self,
        skipped: Vec<JsString>,
        attachments: &std::collections::HashMap<usize, Vec<JsValue>>,
    ) -> Result<(), CallbackError> {
        let Some(logs) = &self.verification_logs else {
            return Ok(());
        };
        if !skipped.is_empty() {
            logs.debug(pi_js_compat::js_format!(
                "convertAndImportMessages: dropped {} carried attachment(s): {}",
                skipped.len(),
                JsString::join(skipped, "; ")
            ))?;
        }
        if !attachments.is_empty() {
            let carried = attachments.values().map(Vec::len).sum::<usize>();
            logs.debug(format!(
                "convertAndImportMessages: carrying {carried} attachment(s) across the rebuild"
            ))?;
        }
        Ok(())
    }
}

/// Removes a session transcript and its companion directory.
fn remove_session_files(path: &Path) -> Result<(), CallbackError> {
    remove_session_transcript(path)?;
    remove_session_companion_dir(path)
}

fn log_rebuild_case(
    logs: &super::logging::Logs,
    mirror: Option<&Mirror>,
    old_id: Option<&str>,
    id: &str,
    prior_count: usize,
    record_count: usize,
) -> Result<(), CallbackError> {
    match mirror {
        None => logs.debug(pi_js_compat::js_format!("Case 2: first turn with {} prior messages → session {}{}, {} records", prior_count, super::logging::truncate_session_id(id), old_id.map(|old| pi_js_compat::js_format!(" seeded from recorded session {}", super::logging::truncate_session_id(old))).unwrap_or_default(), record_count))?,
        Some(m) if !m.rotate => logs.debug(pi_js_compat::js_format!("Case 4: {} missed messages, {} total → rewrote session {} (same id), {} records", (prior_count as i64 - m.cursor as i64), prior_count, super::logging::truncate_session_id(id), record_count))?,
        Some(m) => logs.debug(pi_js_compat::js_format!("Case 4 post-abort: {} total → new session {} (was {}, rotated to avoid race with orphan writer), {} records", prior_count, super::logging::truncate_session_id(id), super::logging::truncate_session_id(&m.id), record_count))?,
    }
    Ok(())
}

fn log_rebuild_result(
    logs: &super::logging::Logs,
    mirror: Option<&Mirror>,
    id: &str,
    prior_count: usize,
) -> Result<(), CallbackError> {
    logs.debug(format!(
        "syncResult: path=rebuild sessionId={} priors={} {}",
        id,
        prior_count,
        if mirror.is_none() {
            "first"
        } else if mirror.is_some_and(|m| !m.rotate) {
            "preserved"
        } else {
            "rotated-post-abort"
        }
    ))
}

#[cfg(test)]
mod persistence_read_tests;

#[cfg(test)]
mod utf8_tests;
