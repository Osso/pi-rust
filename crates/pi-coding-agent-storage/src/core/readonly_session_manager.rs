//! Extension-facing live session access with owned read snapshots.

use super::session_history::{HistorySession, RestoreHistory, SessionHistoryReverse};
use super::session_manager::{
    KnownSessionEntry, SessionEntry, SessionHeader, SessionManager, SessionManagerError, SessionTreeNode,
};
use pi_js_compat::js_json::{JsString, JsValue};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// Read-only view: isolated reads plus the two explicitly allowed goal mutators.
#[derive(Clone)]
pub struct ReadonlySessionManager {
    session: Arc<Mutex<SessionManager>>,
    restore_history: Weak<RestoreHistory>,
}

pub fn create_readonly_session_manager(session: Arc<Mutex<SessionManager>>) -> ReadonlySessionManager {
    ReadonlySessionManager {
        session,
        restore_history: Weak::new(),
    }
}

impl ReadonlySessionManager {
    /// A walk of compacted history for one `session_start`. It continues the walk that an earlier start saved.
    pub fn start_restore_history(&self) -> RestoreHistory {
        RestoreHistory::new(self.lock_session().get_metadata_control_db_path().cloned())
    }

    pub fn with_restore_history(mut self, history: Weak<RestoreHistory>) -> Self {
        self.restore_history = history;
        self
    }

    fn lock_session(&self) -> MutexGuard<'_, SessionManager> {
        self.session.lock().expect("session manager poisoned")
    }

    pub fn get_cwd(&self) -> JsString {
        self.lock_session().get_cwd().clone()
    }
    pub fn get_session_dir(&self) -> JsString {
        self.lock_session().get_session_dir().clone()
    }
    pub fn get_session_id(&self) -> JsString {
        self.lock_session().get_session_id().clone()
    }
    pub fn get_session_root_ref(&self) -> Result<String, SessionManagerError> {
        let session = self.lock_session();
        let id = session.get_session_id();
        if let Some(db) = session.get_metadata_control_db_path()
            && let Some(root) = super::session_control_db::read_session_root_ref(db, id)
                .map_err(super::session_manager::control_db_error)?
        {
            return Ok(root);
        }
        let host = pi_coding_agent_base::server_wire::server_host_id();
        Ok(format!("{}/{}", host.to_utf8_lossy(), id.to_utf8_lossy()))
    }
    pub fn get_session_file(&self) -> Option<JsString> {
        self.lock_session().get_session_file().cloned()
    }
    pub fn is_computer_use_enabled(&self) -> Result<bool, SessionManagerError> {
        self.lock_session().is_computer_use_enabled()
    }
    pub fn get_leaf_id(&self) -> Option<JsString> {
        self.lock_session().get_leaf_id().cloned()
    }
    pub fn get_leaf_entry(&self) -> Option<SessionEntry> {
        self.lock_session().get_leaf_entry().cloned()
    }
    pub fn get_entry(&self, id: &JsString) -> Option<SessionEntry> {
        self.lock_session().get_entry(id).cloned()
    }
    /// Check fork provenance across the whole transcript, without expanding the live context.
    pub fn contains_history_entry(&self, id: &JsString) -> Result<bool, SessionManagerError> {
        let session = self.lock_session();
        if session.get_entry(id).is_some() {
            return Ok(true);
        }
        let Some(path) = session.get_session_file().filter(|_| session.has_active_slice).cloned() else {
            return Ok(false);
        };
        drop(session);
        super::session_history::contains_entry_id(&path, id)
    }
    pub fn get_label(&self, id: &JsString) -> Option<JsString> {
        self.lock_session().get_label(id).cloned()
    }
    pub fn get_branch(&self, from_id: Option<&JsString>) -> Vec<SessionEntry> {
        self.lock_session().get_branch(from_id)
    }
    /// Capture the searchable branch and its context membership under one lock.
    pub fn search_history(&self) -> Option<(HistorySession, HashSet<JsString>)> {
        HistorySession::current_snapshot(&self.lock_session())
    }

    /// `data` of each `custom` entry with `custom_type` on the active branch, newest first,
    /// continuing into persisted ancestors.
    pub fn custom_entry_data_reverse(
        &self,
        custom_type: &'static str,
    ) -> impl Iterator<Item = Result<Option<JsValue>, SessionManagerError>> {
        SessionHistoryReverse::custom_snapshot(&self.lock_session(), custom_type)
            .with_restore_history(self.restore_history.upgrade())
            .filter_map(move |entry| match entry {
                Err(error) => Some(Err(error)),
                Ok(entry) => match entry.known().as_deref() {
                    Some(KnownSessionEntry::Custom(custom)) if custom.custom_type == custom_type => {
                        Some(Ok(custom.data.clone()))
                    }
                    _ => None,
                },
            })
    }
    pub fn build_context_entries(&self) -> Vec<SessionEntry> {
        self.lock_session().build_context_entries()
    }
    pub fn get_header(&self) -> Option<SessionHeader> {
        self.lock_session().get_header().cloned()
    }
    pub fn get_entries(&self) -> Vec<SessionEntry> {
        self.lock_session().get_entries()
    }
    /// Include queued results and mailbox receipts outside the loaded compaction slice, back to the
    /// first entry older than the mailbox retention window.
    pub fn read_question_entries(&self) -> Result<Vec<SessionEntry>, SessionManagerError> {
        let session = self.lock_session();
        let Some(path) = session.get_session_file().filter(|_| session.has_active_slice).cloned() else {
            return Ok(session.get_entries());
        };
        drop(session);
        super::session_history::read_question_entries(&path)
    }
    pub fn loaded_assistant_usage(&self) -> (super::usage_totals::UsageTotals, Option<f64>) {
        let mut usage_totals = super::usage_totals::create_usage_totals();
        let mut latest_cache_hit_rate = None;
        let session = self.lock_session();
        for entry in session.loaded_entries() {
            if entry.entry_type() != "message" {
                continue;
            }
            if let Some(KnownSessionEntry::Message(message)) = entry.known().as_deref()
                && let pi_agent_core::agent::AgentMessage::Assistant(assistant) = message.message.as_ref()
            {
                super::usage_totals::add_usage_to_totals(&mut usage_totals, &assistant.usage);
                let latest_prompt_tokens =
                    assistant.usage.input + assistant.usage.cache_read + assistant.usage.cache_write;
                latest_cache_hit_rate =
                    (latest_prompt_tokens > 0.0).then(|| assistant.usage.cache_read / latest_prompt_tokens * 100.0);
            }
        }
        (usage_totals, latest_cache_hit_rate)
    }
    pub fn get_tree(&self) -> Vec<SessionTreeNode> {
        self.lock_session().get_tree()
    }
    pub fn get_session_name(&self) -> Option<JsString> {
        self.lock_session().get_session_name()
    }
    pub fn has_session_name_state(&self) -> bool {
        self.lock_session().has_session_name_state()
    }
    pub fn get_session_goal_json(&self) -> Result<Option<JsString>, SessionManagerError> {
        self.lock_session().get_session_goal_json()
    }
    pub fn get_session_goal_json_for_session(&self, file: &JsString) -> Result<Option<JsString>, SessionManagerError> {
        self.lock_session().get_session_goal_json_for_session(file)
    }
    pub fn set_session_goal_json(&self, goal: &JsString) -> Result<(), SessionManagerError> {
        self.lock_session().set_session_goal_json(goal)
    }
    pub fn clear_session_goal_json(&self) -> Result<(), SessionManagerError> {
        self.lock_session().clear_session_goal_json()
    }
    pub fn is_subagent_session(&self) -> bool {
        self.lock_session().is_subagent_session()
    }
    pub fn get_subagent_name(&self) -> Option<JsString> {
        self.lock_session().get_subagent_name().cloned()
    }
}
