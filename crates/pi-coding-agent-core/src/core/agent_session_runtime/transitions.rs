use super::*;

impl AgentSessionRuntime {
    pub(super) fn apply(&self, result: CreateAgentSessionRuntimeResult) {
        {
            let mut state = lock(&self.inner.state);
            state.session = result.session;
            state.services = result.services;
            state.diagnostics = result.diagnostics;
            state.model_fallback_message = result.model_fallback_message;
        }
        self.bind_session_runtime_actions();
    }

    pub(super) async fn finish_session_replacement(
        &self,
        with_session: Option<ReplacedSessionCallback>,
    ) -> Result<(), CallbackError> {
        let rebind = lock(&self.inner.state).rebind_session.clone();
        if let Some(rebind) = rebind {
            rebind(self.session().clone()).await?;
        }
        if let Some(with_session) = with_session {
            let sender = lock(&self.inner.state).replacement_user_messages.clone();
            with_session(self.session().create_replaced_session_context(sender)).await?;
        }
        Ok(())
    }

    pub(super) async fn teardown_current(
        &self,
        reason: SessionShutdownReason,
        target_session_file: Option<JsString>,
    ) -> Result<(), CallbackError> {
        let session = self.session();
        let runner = session.extension_runner();
        emit_session_shutdown_event(
            &runner,
            SessionShutdownEvent {
                reason,
                target_session_file: target_session_file.clone(),
                close_transcript: (reason == SessionShutdownReason::Quit)
                    .then(|| build_close_transcript_handler(session.clone())),
            },
        )
        .await;
        let handler = lock(&self.inner.state).before_session_invalidate.clone();
        if let Some(handler) = handler {
            handler()?;
        }
        crate::core::empty_session_cleanup::remove_abandoned_empty_session(
            &session.session_manager(),
            target_session_file.as_ref(),
        )?;
        session.dispose();
        let services = self.services();
        services.auth_storage.settled().await;
        // Node keeps running until queued settings writes finish; the detached drain worker does
        // not keep this process alive, so settle the queue before a shutdown can exit.
        crate::core::settings_manager::lock_settings_manager(&services.settings_manager).flush();
        Ok(())
    }

    pub(super) async fn emit_before_switch(
        &self,
        reason: SessionSwitchReason,
        target_session_file: Option<JsString>,
    ) -> bool {
        let runner = self.session().extension_runner();
        if !runner.has_handlers("session_before_switch") {
            return false;
        }
        let mut event = ExtensionEvent::SessionBeforeSwitch(SessionBeforeSwitchEvent {
            reason,
            target_session_file,
        });
        matches!(
            runner.emit(&mut event).await,
            EmitResult::SessionBeforeSwitch(result) if result.cancel == Some(true)
        )
    }

    pub(super) async fn emit_before_fork(&self, entry_id: &JsString, position: ExtensionForkPosition) -> bool {
        let runner = self.session().extension_runner();
        if !runner.has_handlers("session_before_fork") {
            return false;
        }
        let mut event = ExtensionEvent::SessionBeforeFork(SessionBeforeForkEvent {
            entry_id: entry_id.to_owned(),
            position,
        });
        matches!(
            runner.emit(&mut event).await,
            EmitResult::SessionBeforeFork(result) if result.cancel == Some(true)
        )
    }

    pub(super) async fn create_runtime(
        &self,
        cwd: &JsString,
        session_manager: SessionManager,
        reason: SessionStartReason,
        previous_session_file: Option<JsString>,
        project_trust_context: Option<ProjectTrustContext>,
    ) -> Result<CreateAgentSessionRuntimeResult, CallbackError> {
        (self.inner.create_runtime)(CreateAgentSessionRuntimeOptions {
            project_trust_context,
            no_supervisor: Some(self.session().no_supervisor()),
            cwd: cwd.to_owned(),
            agent_dir: self.services().agent_dir.clone(),
            session_manager,
            session_start_event: Some(SessionStartEvent {
                reason,
                previous_session_file,
            }),
        })
        .await
    }

    /// Switches to an existing session file.
    pub(super) async fn switch_session_unlocked(
        &self,
        session_path: &JsString,
        options: SwitchSessionOptions,
    ) -> Result<SessionTransitionResult, CallbackError> {
        // Opening a missing path would create an empty session and rebind the index entry to it.
        let transcript = crate::core::session_transcript::read_session_transcript_path(session_path);
        if !pi_js_compat::node_fs::exists_sync(&transcript) {
            return Err((JsString::from("Session not found: ") + session_path).into());
        }
        if self
            .emit_before_switch(SessionSwitchReason::Resume, Some(session_path.to_owned()))
            .await
        {
            return Ok(SessionTransitionResult { cancelled: true });
        }
        let previous_session_file = self.session().session_file();
        let session_manager = self.open_switch_target(session_path, options.cwd_override.as_ref())?;
        let cwd = session_manager.get_cwd().to_owned();
        self.teardown_current(
            SessionShutdownReason::Resume,
            session_manager.get_session_file().cloned(),
        )
        .await?;
        let context = options
            .project_trust_context_factory
            .as_ref()
            .map(|factory| factory(&cwd))
            .transpose()?;
        let result = self
            .create_runtime(
                &cwd,
                session_manager,
                SessionStartReason::Resume,
                previous_session_file,
                context,
            )
            .await?;
        // The switch has committed: record the requesting tool call's result in the outgoing
        // transcript. Its agent loop was disposed in teardown and can no longer persist it.
        if let Some(tool_result) = options.source_tool_result.clone() {
            self.session()
                .session_manager()
                .append_message(pi_agent_core::agent::types::AgentMessage::ToolResult(tool_result))
                .map_err(CallbackError::from)?;
        }
        self.apply(result);
        self.finish_session_replacement(options.with_session).await?;
        Ok(SessionTransitionResult { cancelled: false })
    }

    /// Restores the target from its archive if needed and opens it, refusing a missing cwd or a
    /// session another live Pi process owns.
    pub(super) fn open_switch_target(
        &self,
        session_path: &JsString,
        cwd_override: Option<&JsString>,
    ) -> Result<SessionManager, CallbackError> {
        let control_db_path = self.current_session_control_db_path()?;
        let restored_path =
            crate::core::session_archive_storage::restore_archived_session(&control_db_path, session_path)
                .map_err(CallbackError::from)?;
        let mut session_manager =
            SessionManager::open_with_control_db(&restored_path, None, cwd_override, Some(&control_db_path))
                .map_err(CallbackError::from)?;
        session_manager
            .set_metadata_control_db_path(
                Some(&control_db_path),
                SetMetadataControlDbPathOptions {
                    cwd_override: cwd_override.cloned(),
                    ..Default::default()
                },
            )
            .map_err(CallbackError::from)?;
        assert_session_cwd_exists(&session_manager, &self.cwd())?;
        assert_main_session_runtime_available(&control_db_path, session_manager.get_session_id())
            .map_err(CallbackError::from)?;
        Ok(session_manager)
    }

    pub(super) fn current_session_control_db_path(&self) -> Result<JsString, CallbackError> {
        self.session()
            .session_manager()
            .get_metadata_control_db_path()
            .filter(|path| !path.is_empty())
            .cloned()
            .ok_or_else(|| "Current session has no control database path".into())
    }

    pub(super) async fn reload_unlocked(
        &self,
        before_session_start: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    ) -> Result<(), CallbackError> {
        let session = self.session();
        if session.is_streaming() {
            return Err("Wait for the current response to finish before reloading.".into());
        }
        if session.is_compacting() {
            return Err("Wait for compaction to finish before reloading.".into());
        }
        session.reload(before_session_start).await.map_err(CallbackError::from)
    }

    pub(super) fn persist_session_for_process_restart(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let model = session.model();
        let thinking = session.thinking_level();
        let mut manager = session.session_manager();
        manager
            .set_session_model(&model.provider.as_str().into(), &model.id.as_str().into())
            .map_err(CallbackError::from)?;
        manager
            .set_session_thinking_level(&thinking.as_str().into())
            .map_err(CallbackError::from)?;
        manager.persist_for_recovery().map_err(CallbackError::from)
    }

    /// Restarts the session, optionally as a process restart.
    pub(super) async fn restart_unlocked(
        &self,
        notice: Option<&pi_js_compat::js_json::JsString>,
        process: bool,
    ) -> Result<(), CallbackError> {
        let interrupted_run = self.session().is_streaming();
        let previous_session_file = self.session().session_file();
        let current_session_file = self.session().session_file();
        let is_persisted = self.session().session_manager().is_persisted();
        // Propagate errors before either restart branch.
        self.session().detach_all_running_tools()?;

        if let (true, true, Some(session_file)) = (process, is_persisted, current_session_file.clone()) {
            return self.restart_process(session_file, notice, interrupted_run).await;
        }

        let session_manager = if is_persisted && let Some(file) = current_session_file.as_ref() {
            let (dir, cwd, control_db_path) = {
                let session = self.session();
                let manager = session.session_manager();
                (
                    manager.get_session_dir().to_owned(),
                    manager.get_cwd().to_owned(),
                    manager.get_metadata_control_db_path().cloned(),
                )
            };
            SessionManager::open_with_control_db(file, Some(&dir), Some(&cwd), control_db_path.as_ref())
                .map_err(CallbackError::from)?
        } else {
            self.session().session_manager().clone()
        };
        let mut session_manager = session_manager;
        crate::core::self_restart::resolve_restart_interrupted_tool_calls(&mut session_manager)?;
        if let Some(notice) = notice.filter(|notice| !notice.is_empty()) {
            let mut details = JsObject::new();
            details.insert("interruptedRun".into(), JsValue::Bool(interrupted_run));
            session_manager
                .append_custom_message_entry(
                    &"self_restart".into(),
                    pi_agent_core::harness::messages::CustomMessageContent::Text(notice.clone()),
                    true,
                    Some(JsValue::Object(details)),
                )
                .map_err(CallbackError::from)?;
        }
        let cwd = session_manager.get_cwd().to_owned();
        self.teardown_current(SessionShutdownReason::Restart, current_session_file)
            .await?;
        let result = self
            .create_runtime(
                &cwd,
                session_manager,
                SessionStartReason::Restart,
                previous_session_file,
                None,
            )
            .await?;
        self.apply(result);
        self.finish_session_replacement(None).await?;
        Ok(())
    }

    async fn restart_process(
        &self,
        session_file: JsString,
        notice: Option<&JsString>,
        interrupted_run: bool,
    ) -> Result<(), CallbackError> {
        self.persist_session_for_process_restart()?;
        let handler = lock(&self.inner.state).before_process_restart.clone();
        if let Some(handler) = handler {
            handler().await?;
        }
        self.teardown_current(SessionShutdownReason::Restart, Some(session_file.clone()))
            .await?;
        let restarter = lock(&self.inner.state).process_restarter.clone();
        restarter(ProcessRestartOptions {
            session_file,
            prompt: notice.cloned(),
            interrupted_run,
        })
        .await
    }

    /// Starts a new session.
    pub(super) async fn new_session_unlocked(
        &self,
        options: NewSessionOptions,
    ) -> Result<SessionTransitionResult, CallbackError> {
        if self.emit_before_switch(SessionSwitchReason::New, None).await {
            return Ok(SessionTransitionResult { cancelled: true });
        }
        let previous_session_file = self.session().session_file();
        let session_manager = self.create_new_session_manager(options.parent_session.as_ref())?;
        let cwd = self.cwd().to_owned();
        self.teardown_current(SessionShutdownReason::New, session_manager.get_session_file().cloned())
            .await?;
        let result = self
            .create_runtime(
                &cwd,
                session_manager,
                SessionStartReason::New,
                previous_session_file,
                None,
            )
            .await?;
        self.apply(result);
        if let Some(setup) = options.setup {
            let handle = self.session().session_manager_handle();
            setup(handle.clone()).await?;
            let (context, identities) = lock(&handle).build_session_context_with_identities();
            self.session()
                .agent()
                .set_messages_with_identities(context.messages, identities)
                .map_err(|error| JsString::from(error.message()))?;
        }
        self.finish_session_replacement(options.with_session).await?;
        Ok(SessionTransitionResult { cancelled: false })
    }

    fn create_new_session_manager(&self, parent_session: Option<&JsString>) -> Result<SessionManager, CallbackError> {
        let (is_persisted, session_dir, control_db) = {
            let session = self.session();
            let manager = session.session_manager();
            (
                manager.is_persisted(),
                manager.get_session_dir().to_owned(),
                manager.get_metadata_control_db_path().cloned(),
            )
        };
        let mut session_manager = if is_persisted {
            SessionManager::create(&self.cwd(), Some(&session_dir), None).map_err(CallbackError::from)?
        } else {
            SessionManager::in_memory(Some(&self.cwd()), None).map_err(CallbackError::from)?
        };
        session_manager
            .set_metadata_control_db_path(control_db.as_ref(), Default::default())
            .map_err(CallbackError::from)?;
        if let Some(parent_session) = parent_session.filter(|parent| !parent.is_empty()) {
            session_manager
                .new_session(Some(crate::core::session_manager::NewSessionOptions {
                    id: None,
                    parent_session: Some(parent_session.clone()),
                    is_subagent: false,
                    subagent_name: None,
                }))
                .map_err(CallbackError::from)?;
        }
        Ok(session_manager)
    }
}
