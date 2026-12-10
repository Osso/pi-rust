use super::*;

impl AgentSession {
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
                        if let Err(error) = session
                            .drain_runtime_coordination_messages(DrainCoordinationOptions {
                                checkpoint: None,
                                include_next_model_call: false,
                                trigger_if_idle: true,
                            })
                            .await
                        {
                            crate::core::sqlite::report_background_sqlite_error(
                                "Failed to drain runtime coordination messages:",
                                &error,
                            );
                        }
                    }
                }
            }
        });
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
                            let session = AgentSession { inner };
                            if let Err(error) = session
                                .drain_runtime_coordination_messages(DrainCoordinationOptions {
                                    checkpoint: None,
                                    include_next_model_call: false,
                                    trigger_if_idle: true,
                                })
                                .await
                            {
                                crate::core::sqlite::report_background_sqlite_error(
                                    "Failed to drain runtime coordination messages:",
                                    &error,
                                );
                            }
                        }
                    }
                }
            });
        }
    }
}
