use super::*;

impl AgentSession {
    /// The resumed child's listener stayed live while its original tool calls settled.
    /// The recovery prompt drains queued mail through its normal checkpoints.
    pub fn resume_child_mailbox_after_recovery(&self) {
        if self.inner.multi_agent_runtime_role != Some(MultiAgentRuntimeRole::Child) || self.inner.no_supervisor {
            return;
        }
        self.inner
            .disable_runtime_coordination_inbound
            .store(false, Ordering::SeqCst);
        self.start_runtime_mailbox_polling();
    }

    pub(super) fn start_runtime_mailbox_polling(&self) {
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst) {
            return;
        }
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return;
        };
        if lock(&self.inner.runtime_mailbox.poll_token).is_some()
            && lock(&self.inner.runtime_mailbox.control_db_path).as_ref() == Some(&control_db_path)
        {
            return;
        }
        self.stop_runtime_mailbox_polling();
        *lock(&self.inner.terminal_outbox_last_cleanup_at) = None;
        *lock(&self.inner.runtime_mailbox.control_db_path) = Some(control_db_path.clone());
        let release = crate::core::session_control_db::retain_control_db_connection(&control_db_path)
            .expect("control db connection must be retainable");
        *lock(&self.inner.runtime_mailbox.control_db_release) = Some(release);
        let controller_token = AbortController::new();
        let token = controller_token.signal();
        *lock(&self.inner.runtime_mailbox.poll_token) = Some(controller_token);
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval_at(
                tokio::time::Instant::now() + RUNTIME_MAILBOX_POLL_INTERVAL,
                RUNTIME_MAILBOX_POLL_INTERVAL,
            );
            loop {
                tokio::select! {
                    _ = token.wait() => break,
                    _ = interval.tick() => {
                        let Some(inner) = weak.upgrade() else { break };
                        let session = AgentSession { inner };
                        session.adopt_stored_session_name();
                        session.recover_dead_job_runners();
                        session.drain_runtime_mailbox_on_wake().await;
                    }
                }
            }
        });
    }

    /// Shows a name that another process stored for this session, such as a rename from its
    /// session picker (QA r145 EED F2). The control DB is the source of truth for names; a
    /// rename by this session already wrote it there, so it is not announced again.
    fn adopt_stored_session_name(&self) {
        let adopted = lock(&self.inner.session_manager).adopt_stored_session_name();
        match adopted {
            Ok(false) => {}
            Ok(true) => {
                if let Err(error) = self.announce_session_name(self.session_name()) {
                    eprintln!("Failed to announce the stored session name: {error}");
                }
            }
            Err(error) => {
                crate::core::sqlite::report_background_sqlite_error("Failed to read the stored session name:", &error)
            }
        }
    }

    /// Finds this session's background jobs whose runner process died while the session is open
    /// (QA r137 F1). Recovery stops the job's payload and queues its `lost_runtime` notice, which
    /// the drain that follows delivers. The recovery API scans every session's jobs, as at startup;
    /// it runs only while this session owns a running job, so an idle session pays one query.
    fn recover_dead_job_runners(&self) {
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return;
        };
        let Some(persistence) = self
            .inner
            .multi_agent_store
            .as_ref()
            .and_then(|store| store.get_persistence_target())
        else {
            return;
        };
        let recovered = crate::core::session_control_db::session_owns_running_detached_job(
            &control_db_path,
            &persistence.session_path,
        )
        .and_then(|owns_running_job| {
            if !owns_running_job {
                return Ok(0);
            }
            crate::core::lifecycle_coordinator::LifecycleCoordinator::reconcile_dead_detached_runtimes(
                &control_db_path,
                &crate::utils::iso_time::now_iso_string(),
                Some(&self.inner.agent_dir),
            )
        });
        if let Err(error) = recovered {
            crate::core::sqlite::report_background_sqlite_error(
                "Failed to recover dead background job runners:",
                &error,
            );
        }
    }

    /// Wakes the session for mail queued while no listener could receive its wake signal, such as
    /// a detached job that finished while this session was closed. Call it once the session is
    /// bound and its mode observes events; delivery runs as an idle-triggered turn.
    pub fn wake_runtime_mailbox(&self) {
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            if let Some(inner) = weak.upgrade() {
                AgentSession { inner }.drain_runtime_mailbox_on_wake().await;
            }
        });
    }

    /// The drain a wake signal, a poll tick or [`Self::wake_runtime_mailbox`] runs. Print mode
    /// awaits it before the user's prompt, so pending mail gets its own turn first.
    pub async fn drain_runtime_mailbox_on_wake(&self) {
        if let Err(error) = self.drain_runtime_coordination().await {
            crate::core::sqlite::report_background_sqlite_error(
                "Failed to drain runtime coordination messages:",
                &error,
            );
        }
    }

    pub(super) fn stop_runtime_mailbox_polling(&self) {
        let token = lock(&self.inner.runtime_mailbox.poll_token).take();
        if let Some(token) = token {
            token.abort(None);
        }
        lock(&self.inner.runtime_mailbox.control_db_release).take();
        *lock(&self.inner.runtime_mailbox.control_db_path) = None;
    }

    /// The first registration can throw (for example
    /// `SessionOpenElsewhereError`); only heartbeat refreshes are reported and ignored.
    /// A tool session keeps its listener, heartbeat and SIGUSR2 handler so it stays live and a
    /// wake signal cannot kill it; its disabled inbound coordination makes every drain a no-op.
    pub(super) fn start_runtime_mailbox_signal_wake(&self) -> Result<(), AgentSessionError> {
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst) && !self.inner.keep_runtime_liveness {
            return Ok(());
        }
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(());
        };
        let agent_id = self.inner.multi_agent_agent_id.clone();
        self.register_runtime_mailbox_listeners(&control_db_path, agent_id.as_ref())?;
        let recipient = self.runtime_mailbox_recipient();
        if let Err(error) =
            crate::core::session_control_db::initialize_shared_channel_cursor_at_tail(&control_db_path, &recipient)
        {
            eprintln!("Failed to initialize shared channel cursor: {error}");
        }
        self.start_runtime_mailbox_heartbeat();
        self.start_runtime_mailbox_signal_handler();
        Ok(())
    }

    pub(super) fn register_runtime_mailbox_listeners(
        &self,
        control_db_path: &JsString,
        agent_id: Option<&JsString>,
    ) -> Result<(), ControlDbError> {
        let recipient = self.runtime_mailbox_recipient();
        let session_file = if agent_id.is_none() { self.session_file() } else { None };
        let entries = lock(&self.inner.session_manager).get_entries();
        let is_accepted: Arc<RuntimeMailboxAcceptanceCheck> = Arc::new(move |store_ref: &RuntimeMailboxStoreRef| {
            crate::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted(&entries, store_ref)
        });
        let options = RuntimeMailboxRegistrationOptions {
            is_mailbox_store_ref_accepted: Some(is_accepted),
            ..Default::default()
        };
        crate::core::session_control_db::register_runtime_mailbox_listener(
            control_db_path,
            &recipient,
            std::process::id(),
            session_file.as_ref(),
            options,
        )
    }

    pub(super) fn start_runtime_mailbox_heartbeat(&self) {
        if lock(&self.inner.runtime_mailbox.heartbeat_token).is_some() {
            return;
        }
        let controller_token = AbortController::new();
        let token = controller_token.signal();
        *lock(&self.inner.runtime_mailbox.heartbeat_token) = Some(controller_token);
        let agent_id = self.inner.multi_agent_agent_id.clone();
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval_at(
                tokio::time::Instant::now() + RUNTIME_MAILBOX_HEARTBEAT_INTERVAL,
                RUNTIME_MAILBOX_HEARTBEAT_INTERVAL,
            );
            loop {
                tokio::select! {
                    _ = token.wait() => break,
                    _ = interval.tick() => {
                        let Some(inner) = weak.upgrade() else { break };
                        let session = AgentSession { inner };
                        let Some(control_db_path) = session.runtime_mailbox_control_db_path() else {
                            continue;
                        };
                        if let Err(error) = session.register_runtime_mailbox_listeners(&control_db_path, agent_id.as_ref()) {
                            crate::core::sqlite::report_background_sqlite_error(
                                "Failed to refresh runtime mailbox listeners:",
                                &error,
                            );
                        }
                    }
                }
            }
        });
    }

    pub(super) fn stop_runtime_mailbox_signal_wake(&self) {
        let token = lock(&self.inner.runtime_mailbox.heartbeat_token).take();
        if let Some(token) = token {
            token.abort(None);
        }
        self.retire_runtime_mailbox_listeners();
        let token = lock(&self.inner.runtime_mailbox.signal_token).take();
        if let Some(token) = token {
            token.abort(None);
        }
    }

    pub(super) fn retire_runtime_mailbox_listeners(&self) {
        if self.inner.no_supervisor {
            return;
        }
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return;
        };
        let recipient = self.runtime_mailbox_recipient();
        if let Err(error) = crate::core::session_control_db::retire_runtime_mailbox_listener(
            &control_db_path,
            &recipient,
            std::process::id(),
        ) {
            eprintln!("Failed to retire runtime mailbox listeners: {error}");
        }
    }

    pub(super) fn start_runtime_mailbox_signal_handler(&self) {
        #[cfg(unix)]
        {
            if lock(&self.inner.runtime_mailbox.signal_token).is_some() {
                return;
            }
            let mut signal = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2()) {
                Ok(signal) => signal,
                Err(error) => {
                    eprintln!("Failed to install runtime mailbox signal handler: {error}");
                    return;
                }
            };
            crate::core::session_control_db::mark_runtime_mailbox_signal_keepalive_installed();
            let controller_token = AbortController::new();
            let token = controller_token.signal();
            *lock(&self.inner.runtime_mailbox.signal_token) = Some(controller_token);
            let weak = Arc::downgrade(&self.inner);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = token.wait() => break,
                        received = signal.recv() => {
                            if received.is_none() {
                                break;
                            }
                            let Some(inner) = weak.upgrade() else { break };
                            AgentSession { inner }.drain_runtime_mailbox_on_wake().await;
                        }
                    }
                }
            });
        }
    }
}
