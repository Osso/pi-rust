//! Forking the active session at an entry, in memory or from persisted history.

use super::*;

impl AgentSessionRuntime {
    /// Swaps the runtime to `session_manager` and runs the replacement callback.
    async fn replace_with_fork(
        &self,
        cwd: &JsString,
        mut session_manager: SessionManager,
        previous_session_file: Option<JsString>,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<(), CallbackError> {
        if let Some(source_file) = previous_session_file.as_ref() {
            let session = self.session();
            let source = session.session_manager();
            session_manager
                .inherit_session_sandbox_profile(
                    source.get_metadata_control_db_path(),
                    source_file,
                    source.get_session_id(),
                )
                .map_err(CallbackError::from)?;
        }
        self.teardown_current(SessionShutdownReason::Fork, session_manager.get_session_file().cloned())
            .await?;
        self.activate_forked_session(cwd, session_manager, previous_session_file, with_session)
            .await
    }

    async fn activate_forked_session(
        &self,
        cwd: &JsString,
        session_manager: SessionManager,
        previous_session_file: Option<JsString>,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<(), CallbackError> {
        let result = self
            .create_runtime(
                cwd,
                session_manager,
                SessionStartReason::Fork,
                previous_session_file,
                None,
            )
            .await?;
        self.apply(result);
        self.finish_session_replacement(with_session).await?;
        Ok(())
    }

    /// Forks the current session at an entry.
    pub(super) async fn fork_unlocked(
        &self,
        entry_id: &JsString,
        position: ForkPosition,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<ForkResult, CallbackError> {
        let extension_position = match position {
            ForkPosition::Before => ExtensionForkPosition::Before,
            ForkPosition::At => ExtensionForkPosition::At,
        };
        if self.emit_before_fork(entry_id, extension_position).await {
            let selected_text = match position {
                ForkPosition::Before => self
                    .session()
                    .session_manager()
                    .get_entry(entry_id)
                    .and_then(user_message_text),
                ForkPosition::At => None,
            };
            return Ok(ForkResult {
                cancelled: true,
                selected_text,
            });
        }
        let selected_entry = self
            .session()
            .session_manager()
            .get_entry(entry_id)
            .cloned()
            .ok_or_else(|| JsString::from("Invalid entry ID for forking"))?;
        let (target_leaf_id, selected_text) = match position {
            ForkPosition::At => (selected_entry.id().cloned(), None),
            ForkPosition::Before => {
                let text =
                    user_message_text(&selected_entry).ok_or_else(|| JsString::from("Invalid entry ID for forking"))?;
                (selected_entry.parent_id().cloned(), Some(text))
            }
        };

        let previous_session_file = self.session().session_file();
        let is_persisted = self.session().session_manager().is_persisted();
        if is_persisted {
            return self
                .fork_persisted(target_leaf_id, selected_text, previous_session_file, with_session)
                .await;
        }
        self.fork_in_memory(target_leaf_id, previous_session_file, with_session)
            .await?;
        Ok(ForkResult {
            cancelled: false,
            selected_text,
        })
    }

    /// Forks a non-persisted session by branching its in-memory manager.
    async fn fork_in_memory(
        &self,
        target_leaf_id: Option<JsString>,
        previous_session_file: Option<JsString>,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<(), CallbackError> {
        let session_manager_handle = self.session().session_manager_handle();
        let target_session_file = lock(&session_manager_handle).get_session_file().cloned();
        let cwd = self.cwd().to_owned();
        self.teardown_current(SessionShutdownReason::Fork, target_session_file)
            .await?;
        {
            let mut manager = lock(&session_manager_handle);
            match &target_leaf_id {
                None => {
                    manager
                        .new_session(Some(crate::core::session_manager::NewSessionOptions {
                            id: None,
                            parent_session: previous_session_file.clone(),
                            is_subagent: false,
                            subagent_name: None,
                        }))
                        .map_err(CallbackError::from)?;
                }
                Some(target_leaf_id) => {
                    manager
                        .create_branched_session(target_leaf_id)
                        .map_err(CallbackError::from)?;
                }
            }
        }
        let session_manager = lock(&session_manager_handle).clone();
        self.activate_forked_session(&cwd, session_manager, previous_session_file, with_session)
            .await
    }

    async fn fork_persisted(
        &self,
        target_leaf_id: Option<JsString>,
        selected_text: Option<JsString>,
        previous_session_file: Option<JsString>,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<ForkResult, CallbackError> {
        let current_session_file = self
            .session()
            .session_file()
            .ok_or_else(|| JsString::from("Persisted session is missing a session file"))?;
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        let (cwd, session_manager) = match target_leaf_id {
            None => (
                self.cwd().to_owned(),
                self.create_child_session_manager(&session_dir, current_session_file)?,
            ),
            Some(target_leaf_id) => {
                let session_manager =
                    self.open_branched_session_manager(&current_session_file, &session_dir, &target_leaf_id)?;
                (session_manager.get_cwd().to_owned(), session_manager)
            }
        };
        self.replace_with_fork(&cwd, session_manager, previous_session_file, with_session)
            .await?;
        Ok(ForkResult {
            cancelled: false,
            selected_text,
        })
    }

    /// Creates a new persisted session whose parent is the current session file.
    fn create_child_session_manager(
        &self,
        session_dir: &JsString,
        parent_session_file: JsString,
    ) -> Result<SessionManager, CallbackError> {
        let mut session_manager =
            SessionManager::create(&self.cwd(), Some(session_dir), None).map_err(CallbackError::from)?;
        session_manager
            .new_session(Some(crate::core::session_manager::NewSessionOptions {
                id: None,
                parent_session: Some(parent_session_file),
                is_subagent: false,
                subagent_name: None,
            }))
            .map_err(CallbackError::from)?;
        Ok(session_manager)
    }

    /// Reopens the current session file and branches it into a new session at `target_leaf_id`.
    fn open_branched_session_manager(
        &self,
        current_session_file: &JsString,
        session_dir: &JsString,
        target_leaf_id: &JsString,
    ) -> Result<SessionManager, CallbackError> {
        let cwd = self.cwd().to_owned();
        let control_db_path = self.session().session_manager().get_metadata_control_db_path().cloned();
        let mut session_manager = SessionManager::open_with_control_db(
            current_session_file,
            Some(session_dir),
            Some(&cwd),
            control_db_path.as_ref(),
        )
        .map_err(CallbackError::from)?;
        let forked_session_path = session_manager
            .create_branched_session(target_leaf_id)
            .map_err(CallbackError::from)?;
        if forked_session_path.is_none() {
            return Err("Failed to create forked session".into());
        }
        Ok(session_manager)
    }
}

/// The text of a user-message entry; `None` for every other entry.
fn user_message_text(entry: &crate::core::session_manager::SessionEntry) -> Option<JsString> {
    match entry.as_message()?.message.as_ref() {
        pi_agent_core::agent::types::AgentMessage::User(user) => Some(user_content_text(&user.content)),
        _ => None,
    }
}
