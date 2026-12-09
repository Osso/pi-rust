use super::*;

fn mailbox_images(messages: &[RuntimeMailboxMessage]) -> Vec<pi_ai::types::ImageContent> {
    messages
        .iter()
        .flat_map(|message| message.images.iter().map(|image| image.content()))
        .collect()
}

impl AgentSession {
    /// Delivers terminal-outbox projections to the multi-agent store.
    pub fn drain_terminal_outbox_projections(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        use crate::core::terminal_outbox_delivery::{
            DeliverTerminalOutboxOptions, deliver_terminal_outbox_projections, is_terminal_outbox_cleanup_due,
            terminal_outbox_retention_threshold,
        };

        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(());
        };
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let now = now_millis();
        let last_cleanup = *lock(&self.inner.terminal_outbox_last_cleanup_at);
        // Synchronous errors propagate to the caller.
        if is_terminal_outbox_cleanup_due(last_cleanup.map(|time| time as f64), now as f64) {
            let threshold = terminal_outbox_retention_threshold(now as f64)
                .map_err(|error| pi_js_compat::callback_error::CallbackError::from(*error))?;
            crate::core::session_control_db::cleanup_multi_agent_terminal_outbox(&control_db_path, &threshold)?;
            *lock(&self.inner.terminal_outbox_last_cleanup_at) = Some(now);
        }
        deliver_terminal_outbox_projections(&DeliverTerminalOutboxOptions {
            artifact_root: Some(self.inner.agent_dir.clone()),
            claim_id: self.inner.terminal_outbox_claim_id.clone().into(),
            control_db_path,
            now: Arc::new(|| Ok(crate::utils::iso_time::now_iso_string().into())),
            store: Arc::clone(store),
        })?;
        Ok(())
    }

    /// Drains runtime mailbox and shared-channel messages (TS `drainRuntimeCoordination`).
    pub async fn drain_runtime_coordination(&self) -> Result<(), AgentSessionError> {
        self.drain_runtime_coordination_messages(DrainCoordinationOptions {
            checkpoint: None,
            include_next_model_call: false,
            trigger_if_idle: true,
        })
        .await
        .map(|_| ())
    }

    pub(super) async fn drain_runtime_coordination_messages(
        &self,
        options: DrainCoordinationOptions,
    ) -> Result<bool, AgentSessionError> {
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst)
            || self.inner.disposed.load(Ordering::SeqCst)
        {
            return Ok(false);
        }
        if let Some(store) = &self.inner.multi_agent_store {
            store.expire_mailbox_messages(now_millis() as f64)?;
        }
        // Catch and log errors from this drain only.
        if let Err(error) = self.drain_terminal_outbox_projections() {
            crate::core::sqlite::report_background_sqlite_error("Failed to drain terminal outbox projections:", &error);
        }
        let mailbox_queued = self.drain_runtime_mailbox_messages(options).await?;
        let channel_queued = if options.checkpoint == Some(SteeringCheckpoint::AfterToolResult) {
            false
        } else {
            self.drain_shared_channel_messages(options).await?
        };
        Ok(mailbox_queued || channel_queued)
    }

    pub(super) fn runtime_mailbox_recipient(&self) -> crate::core::session_control_db::RuntimeMailboxAddress {
        crate::core::session_control_db::RuntimeMailboxAddress {
            agent_id: self.inner.multi_agent_agent_id.clone(),
            session_id: self.session_id(),
        }
    }

    pub(super) fn read_blocked_turn_mailbox_action(&self) -> Result<bool, AgentSessionError> {
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(false);
        };
        let recipient = self.runtime_mailbox_recipient();
        let messages = self.messages();
        let global_settings = lock(&self.inner.settings_manager).get_global_settings();
        crate::core::blocked_turn_mailbox::read_blocked_turn_mailbox_action(
            &control_db_path,
            &recipient,
            &messages,
            &global_settings,
            self.inner.tool_detach_registry.as_deref(),
        )
        .map_err(AgentSessionError::from)
    }

    pub(super) async fn drain_runtime_mailbox_messages(
        &self,
        options: DrainCoordinationOptions,
    ) -> Result<bool, AgentSessionError> {
        let can_steer_active_turn = self.is_streaming() && options.checkpoint.is_some();
        if self.is_streaming() {
            if !can_steer_active_turn {
                if !self.read_blocked_turn_mailbox_action()? {
                    return Ok(false);
                }
                self.stop_agent_run().await;
                return Box::pin(self.drain_runtime_mailbox_messages(options)).await;
            }
        } else if !options.trigger_if_idle {
            return Ok(false);
        }
        let control_db_path = match self.runtime_mailbox_control_db_path() {
            Some(path) => path,
            None => return Ok(false),
        };
        let drain_guard = self.inner.runtime_mailbox.drain_lock.lock().await;
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if can_steer_active_turn {
            return self
                .deliver_ready_runtime_mailbox_messages(
                    &control_db_path,
                    options,
                    MailboxDeliveryMode::Steer,
                    None,
                    drain_guard,
                )
                .await;
        }
        let guard = self.inner.turn_start_lock.lock().await;
        let mode = if self.model_cooldown_blocks_wake() {
            MailboxDeliveryMode::Cooldown
        } else {
            MailboxDeliveryMode::Prompt
        };
        self.deliver_ready_runtime_mailbox_messages(&control_db_path, options, mode, Some(guard), drain_guard)
            .await
    }

    pub(super) fn own_multi_agent_lifecycle(&self) -> Option<AgentLifecycle> {
        let agent_id = self.inner.multi_agent_agent_id.as_ref()?;
        Some(self.inner.multi_agent_store.as_ref()?.get_agent(agent_id)?.lifecycle)
    }

    pub(super) async fn deliver_ready_runtime_mailbox_messages(
        &self,
        control_db_path: &JsString,
        options: DrainCoordinationOptions,
        mode: MailboxDeliveryMode,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
        drain_guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, AgentSessionError> {
        if mode != MailboxDeliveryMode::Steer {
            let model = self.inner.agent.model();
            if !self.inner.model_registry.has_configured_auth(&model)? {
                return Ok(false);
            }
            // A closed child's aborted turn ends with messages still queued; they must not start another turn.
            if self.own_multi_agent_lifecycle() == Some(AgentLifecycle::Cancelling) {
                return Ok(false);
            }
        }
        let recipient = self.runtime_mailbox_recipient();
        let listener = crate::core::session_control_db::read_runtime_mailbox_listener(control_db_path, &recipient)?;
        if listener
            .as_ref()
            .is_none_or(|listener| listener.pid != std::process::id())
        {
            return Ok(false);
        }
        let mut messages = crate::core::session_control_db::take_runtime_mailbox_messages_for_delivery(
            control_db_path,
            &recipient,
            |message| {
                Ok(mode.can_claim(message) && is_runtime_mailbox_message_due(message, options, self.is_streaming()))
            },
            i64::MAX as usize,
        )?;
        if options.include_next_model_call {
            messages.sort_by_key(runtime_mailbox_checkpoint_priority);
        }
        let refs = messages
            .iter()
            .map(crate::core::runtime_mailbox_acceptance::RuntimeMailboxAcceptanceRef::from)
            .collect::<Vec<_>>();
        let result = self
            .deliver_claimed_runtime_mailbox_messages(messages, &recipient.session_id, mode, guard, drain_guard)
            .await;
        crate::core::runtime_mailbox_acceptance::release_unaccepted_runtime_mailbox_messages(
            &lock(&self.inner.session_manager),
            control_db_path,
            &refs,
        )?;
        result
    }

    pub(super) async fn deliver_claimed_runtime_mailbox_messages(
        &self,
        messages: Vec<RuntimeMailboxMessage>,
        recipient_session_id: &JsString,
        mode: MailboxDeliveryMode,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
        drain_guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, AgentSessionError> {
        let mut prompt_messages = self.accept_intercepted_mailbox_messages(messages).await?;
        if mode == MailboxDeliveryMode::Cooldown {
            // An unhandled service envelope stays pending; it cannot start a model turn.
            prompt_messages.retain(|message| message.from_user == Some(true));
        }
        if prompt_messages.is_empty() {
            return Ok(false);
        }
        let formatted = prompt_messages
            .iter()
            .map(|message| {
                crate::core::runtime_coordination_format::format_runtime_mailbox_prompt(message, recipient_session_id)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        let prompt = JsString::join(formatted, "\n\n");
        let source = if prompt_messages.iter().all(|message| message.from_user == Some(true)) {
            InputSource::Interactive
        } else {
            InputSource::Extension
        };
        if mode == MailboxDeliveryMode::Steer {
            let images = mailbox_images(&prompt_messages);
            let message = create_user_message(&prompt, &images, Some(source));
            self.steer_agent(message.clone());
            self.accept_runtime_mailbox_messages(&prompt_messages, Some(&message))?;
            return Ok(true);
        }
        self.prompt_mailbox_messages(&prompt, &prompt_messages, source, guard, drain_guard)
            .await
    }

    pub(super) async fn accept_intercepted_mailbox_messages(
        &self,
        messages: Vec<RuntimeMailboxMessage>,
    ) -> Result<Vec<RuntimeMailboxMessage>, AgentSessionError> {
        let mut prompt_messages = Vec::new();
        for message in messages {
            if self.intercept_runtime_mailbox_message(&message).await? {
                self.accept_runtime_mailbox_messages(std::slice::from_ref(&message), None)?;
            } else {
                prompt_messages.push(message);
            }
        }
        Ok(prompt_messages)
    }

    pub(super) async fn prompt_mailbox_messages(
        &self,
        prompt: &JsString,
        messages: &[RuntimeMailboxMessage],
        source: InputSource,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
        drain_guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, AgentSessionError> {
        let guard = guard.expect("prompt delivery holds the turn start lock");
        // Release the mailbox drain before starting the prompt: its tool-result
        // checkpoint must be able to drain again while this prompt is running.
        drop(drain_guard);
        let result = Box::pin(self.prompt_turn(
            &JsString::from(prompt),
            PromptOptions {
                expand_prompt_templates: Some(false),
                source: Some(source),
                images: {
                    let images = mailbox_images(messages);
                    (!images.is_empty()).then_some(images)
                },
                ..Default::default()
            },
            guard,
            Some(messages),
        ))
        .await;
        self.complete_runtime_mailbox_steering_turn()?;
        result.map(|_| false)
    }

    pub(super) fn record_detached_tool_call_completion(&self, message: &RuntimeMailboxMessage) {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return;
        };
        let Some(sender_id) = message.sender.agent_id.as_ref() else {
            return;
        };
        let Some(data) = build_detached_tool_call_completion_entry(store.get_agent(sender_id).as_ref()) else {
            return;
        };
        let already_recorded = lock(&self.inner.session_manager).get_entries().iter().any(|entry| {
            if entry.entry_type() != "custom" {
                return false;
            }
            let known = entry.known();
            let Some(crate::core::session_manager::KnownSessionEntry::Custom(custom)) = known.as_deref() else {
                return false;
            };
            if custom.custom_type != DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE {
                return false;
            }
            let Some(existing) = custom.data.as_ref() else {
                return false;
            };
            existing.get("agentId").and_then(JsValue::as_string) == Some(&JsString::from(&data.agent_id))
                && existing.get("toolCallId").and_then(JsValue::as_string) == Some(&JsString::from(&data.tool_call_id))
        });
        if already_recorded {
            return;
        }
        if let Err(error) = lock(&self.inner.session_manager).append_custom_entry(
            &DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE.into(),
            Some(pi_js_compat::js_json::to_value(&data).expect("mailbox delivery serializes")),
        ) {
            eprintln!("Failed to record detached tool call completion: {error}");
        }
    }

    pub(super) async fn intercept_runtime_mailbox_message(
        &self,
        message: &RuntimeMailboxMessage,
    ) -> Result<bool, AgentSessionError> {
        let runner = self.extension_runner();
        if !runner.has_handlers("runtime_mailbox") {
            return Ok(false);
        }
        match runner
            .emit_runtime_mailbox(crate::core::extensions::types::RuntimeMailboxEvent {
                message: message.clone(),
            })
            .await
        {
            Ok(result) => Ok(result.handled),
            Err(cause) => Err(error(cause.message)),
        }
    }

    pub(super) fn accept_runtime_mailbox_messages(
        &self,
        messages: &[RuntimeMailboxMessage],
        accepted: Option<&AgentMessage>,
    ) -> Result<(), AgentSessionError> {
        let control_db_path = self
            .runtime_mailbox_control_db_path()
            .ok_or_else(|| error("Runtime mailbox control database is unavailable"))?;
        let refs = messages
            .iter()
            .map(crate::core::runtime_mailbox_acceptance::RuntimeMailboxAcceptanceRef::from)
            .collect::<Vec<_>>();
        {
            let mut manager = lock(&self.inner.session_manager);
            lock(&self.inner.runtime_mailbox.acceptance).accept_messages(
                &mut manager,
                &control_db_path,
                &refs,
                accepted,
            )?;
        }
        for message in messages {
            self.mark_store_mailbox_message_delivered(message)?;
            self.record_detached_tool_call_completion(message);
        }
        Ok(())
    }

    pub(super) fn mark_store_mailbox_message_delivered(
        &self,
        message: &RuntimeMailboxMessage,
    ) -> Result<(), AgentSessionError> {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let Some(persistence) = store
            .get_persistence_target()
            .filter(|target| message.store_ref.session_path == target.session_path)
        else {
            return Ok(());
        };
        store.expire_mailbox_messages(now_millis() as f64)?;
        if message.kind == crate::core::session_control_db::RuntimeMailboxMessageKind::Steer {
            self.mark_store_steering_delivered(message, &persistence)?;
        }
        Ok(())
    }

    /// Claims already advanced steering lifecycle; acceptance refreshes its projection.
    pub(super) fn mark_store_steering_delivered(
        &self,
        message: &RuntimeMailboxMessage,
        persistence: &crate::core::multi_agent_store::PersistenceTarget,
    ) -> Result<(), AgentSessionError> {
        let Some(agent_id) = message.recipient.agent_id.as_ref() else {
            return Ok(());
        };
        let Some(store) = &self.inner.multi_agent_store else {
            return Ok(());
        };
        let agent = crate::core::session_control_db::read_multi_agent_agent(
            &persistence.control_db_path,
            &persistence.session_path,
            agent_id,
        )?;
        let Some(agent) = agent else {
            return Ok(());
        };
        store.publish_lifecycle_coordinator_snapshot(&agent)?;
        let mut steering = lock(&self.inner.runtime_mailbox.steering_agent_ids);
        if !steering.iter().any(|tracked| tracked == &agent.id) {
            steering.push(agent.id);
        }
        Ok(())
    }

    /// `_completeRuntimeMailboxSteeringTurn`.
    pub(super) fn complete_runtime_mailbox_steering_turn(&self) -> Result<(), CallbackError> {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let agent_ids = lock(&self.inner.runtime_mailbox.steering_agent_ids).clone();
        if agent_ids.is_empty() {
            return Ok(());
        }
        let assistant = self.find_last_assistant_message();
        let lifecycle = runtime_mailbox_steering_lifecycle(assistant.as_ref());
        let detail = assistant
            .as_ref()
            .filter(|message| message.stop_reason != StopReason::Aborted)
            .and_then(runtime_mailbox_steering_detail);
        for agent_id in &agent_ids {
            if self.complete_runtime_mailbox_steered_agent(agent_id, lifecycle, detail.as_ref())? {
                continue;
            }
            if !is_terminal_multi_agent_lifecycle(lifecycle) {
                continue;
            }
            let has_active_descendants = store
                .list_descendants(agent_id)
                .iter()
                .any(|agent| !is_terminal_multi_agent_lifecycle(agent.lifecycle));
            if has_active_descendants {
                self.defer_runtime_mailbox_steered_terminal(agent_id, lifecycle, detail.clone());
            }
        }
        lock(&self.inner.runtime_mailbox.steering_agent_ids).clear();
        Ok(())
    }

    pub(super) fn complete_runtime_mailbox_steered_agent(
        &self,
        agent_id: &JsString,
        lifecycle: AgentLifecycle,
        detail: Option<&JsString>,
    ) -> Result<bool, CallbackError> {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let Some(current) = store.get_agent(agent_id) else {
            return Ok(true);
        };
        if is_terminal_multi_agent_lifecycle(current.lifecycle) {
            return Ok(true);
        }
        if !is_terminal_multi_agent_lifecycle(lifecycle) {
            return Ok(true);
        }
        let completed_detail = detail.filter(|_| lifecycle == AgentLifecycle::Completed);
        let result = completed_detail.map(|summary| crate::core::multi_agent_store::AgentResult {
            summary: Some(summary.to_owned()),
            file_refs: None,
            duration_ms: None,
            tool_call_id: None,
        });
        let error = (lifecycle == AgentLifecycle::Failed).then(|| crate::core::multi_agent_store::AgentError {
            message: detail
                .cloned()
                .unwrap_or_else(|| "Runtime mailbox steering turn failed".into()),
            code: None,
        });
        self.finalize_reserved_multi_agent(&current, lifecycle_name(lifecycle), error.as_ref(), result.as_ref())
    }

    pub(super) fn defer_runtime_mailbox_steered_terminal(
        &self,
        agent_id: &JsString,
        lifecycle: AgentLifecycle,
        detail: Option<JsString>,
    ) {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return;
        };
        lock(&self.inner.runtime_mailbox.pending_terminal)
            .insert(agent_id.to_owned(), PendingSteeringTerminal { lifecycle, detail });
        if lock(&self.inner.runtime_mailbox.pending_terminal_unsubscribe).is_some() {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        let subscription = store.subscribe_agent_updates(move |_previous, _current| {
            if let Some(inner) = weak.upgrade() {
                AgentSession { inner }.retry_runtime_mailbox_steered_terminals()?;
            }
            Ok(())
        });
        *lock(&self.inner.runtime_mailbox.pending_terminal_unsubscribe) = Some(subscription);
    }

    pub(super) fn retry_runtime_mailbox_steered_terminals(&self) -> Result<(), CallbackError> {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let pending: Vec<(JsString, PendingSteeringTerminal)> = lock(&self.inner.runtime_mailbox.pending_terminal)
            .iter()
            .map(|(agent_id, pending)| (agent_id.clone(), pending.clone()))
            .collect();
        for (agent_id, pending) in pending {
            let has_active_descendants = store
                .list_descendants(&agent_id)
                .iter()
                .any(|agent| !is_terminal_multi_agent_lifecycle(agent.lifecycle));
            if has_active_descendants {
                continue;
            }
            lock(&self.inner.runtime_mailbox.pending_terminal).shift_remove(&agent_id);
            if !self.complete_runtime_mailbox_steered_agent(&agent_id, pending.lifecycle, pending.detail.as_ref())? {
                lock(&self.inner.runtime_mailbox.pending_terminal).insert(agent_id, pending);
            }
        }
        if !lock(&self.inner.runtime_mailbox.pending_terminal).is_empty() {
            return Ok(());
        }
        *lock(&self.inner.runtime_mailbox.pending_terminal_unsubscribe) = None;
        Ok(())
    }

    /// `_finalizeReservedMultiAgent`.
    pub(super) fn finalize_reserved_multi_agent(
        &self,
        agent: &crate::core::multi_agent_store::AgentSnapshot,
        terminal_lifecycle: &str,
        error: Option<&crate::core::multi_agent_store::AgentError>,
        result: Option<&crate::core::multi_agent_store::AgentResult>,
    ) -> Result<bool, CallbackError> {
        use crate::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let Some(persistence) = store.get_persistence_target() else {
            return Ok(false);
        };
        let ownership = crate::core::session_control_db::read_multi_agent_runtime_ownership(
            &persistence.control_db_path,
            &persistence.session_path,
            &agent.id,
        )?;
        let Some(ownership) = ownership else {
            return Ok(false);
        };
        let coordinator = crate::core::lifecycle_coordinator::LifecycleCoordinator::new(
            crate::core::lifecycle_coordinator::LifecycleCoordinatorOptions {
                control_db_path: persistence.control_db_path.clone(),
                create_agent_id: Arc::new({
                    let store = Arc::clone(store);
                    move || {
                        store
                            .allocate_agent_id_for_lifecycle_coordinator("agent")
                            .map_err(|error| crate::core::sqlite::ControlDbError::new(error.message))
                    }
                }),
                now: Arc::new(crate::utils::iso_time::now_iso_string),
                process_identity: crate::core::runtime_process_identity::runtime_process_identity().clone(),
                session_path: persistence.session_path,
            },
        );
        let finalized = coordinator.finalize_child(&FinalizeChildCommandInput {
            agent: agent.clone(),
            ownership,
            error: error.cloned(),
            result: result.cloned(),
            terminal_lifecycle: terminal_lifecycle.to_owned(),
        })?;
        if !matches!(finalized, LifecycleCommandResult::Ok { .. }) {
            return Ok(false);
        }
        self.drain_terminal_outbox_projections()?;
        Ok(true)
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
    pub(super) fn start_runtime_mailbox_signal_wake(&self) -> Result<(), AgentSessionError> {
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst) {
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

    pub(super) async fn drain_shared_channel_messages(
        &self,
        options: DrainCoordinationOptions,
    ) -> Result<bool, AgentSessionError> {
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst)
            || self.inner.multi_agent_agent_id.is_some()
        {
            return Ok(false);
        }
        let drain = &self.inner.shared_channel_drain;
        let active = {
            let mut requested = lock(&drain.requested);
            let Ok(active) = drain.active.try_lock() else {
                *requested = true;
                return Ok(false);
            };
            *requested = false;
            active
        };
        let mut queued = false;
        loop {
            let can_deliver = !options.trigger_if_idle || !self.is_streaming();
            if can_deliver {
                queued |= self.drain_shared_channel_messages_inner(options).await?;
            }
            let mut requested = lock(&drain.requested);
            let recheck = std::mem::take(&mut *requested);
            if can_deliver && recheck {
                continue;
            }
            // Release ownership under the request lock so no caller can mark a finished drain.
            drop(active);
            return Ok(queued);
        }
    }

    pub(super) async fn drain_shared_channel_messages_inner(
        &self,
        options: DrainCoordinationOptions,
    ) -> Result<bool, AgentSessionError> {
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(false);
        };
        let recipient = self.runtime_mailbox_recipient();
        let cursor =
            crate::core::session_control_db::initialize_shared_channel_cursor_at_tail(&control_db_path, &recipient)?;
        let last_message_id = crate::core::session_control_db::read_shared_channel_tail(&control_db_path)?;
        let messages = crate::core::session_control_db::list_shared_channel_messages_after(
            &control_db_path,
            cursor,
            i64::MAX,
            last_message_id,
        )?;
        let deliverable: Vec<_> = messages
            .into_iter()
            .filter(|message| !is_own_shared_channel_message(message, &recipient))
            .filter(|message| !is_subagent_shared_channel_message(message))
            .collect();
        if deliverable.is_empty() {
            crate::core::session_control_db::advance_shared_channel_cursor(
                &control_db_path,
                &recipient,
                last_message_id,
            )?;
            return Ok(false);
        }
        if options.trigger_if_idle && !self.is_streaming() && self.model_cooldown_blocks_wake() {
            return Ok(false);
        }
        let prompt =
            crate::core::runtime_coordination_format::format_shared_channel_prompt(&deliverable, &recipient.session_id);
        // Acceptance advances the (monotonic) cursor: an idle delivery resolves only after its whole turn.
        // A failure inside the acceptance callback resurfaces from the advance after the send.
        let accept = || {
            let _ = crate::core::session_control_db::advance_shared_channel_cursor(
                &control_db_path,
                &recipient,
                last_message_id,
            );
        };
        let queued = self.send_shared_channel_prompt(&prompt, options, &accept).await?;
        crate::core::session_control_db::advance_shared_channel_cursor(&control_db_path, &recipient, last_message_id)?;
        if let Some(handler) = self.on_shared_channel_message_delivered() {
            handler(prompt);
        }
        Ok(queued)
    }

    pub(super) async fn send_shared_channel_prompt(
        &self,
        prompt: &JsString,
        options: DrainCoordinationOptions,
        on_accepted: &(dyn Fn() + Send + Sync),
    ) -> Result<bool, AgentSessionError> {
        if options.trigger_if_idle && !self.is_streaming() {
            let message = create_custom_message(
                &"shared_channel".into(),
                CustomMessageContent::Text(prompt.to_owned()),
                true,
                None,
                crate::utils::iso_time::now_iso_string(),
            );
            Box::pin(self.deliver_custom_message(
                message,
                Some(true),
                Some(StreamingBehavior::FollowUp),
                Some(on_accepted),
            ))
            .await?;
            return Ok(false);
        }
        lock(&self.inner.follow_up_messages).push(QueuedMessagePreview {
            text: prompt.clone(),
            input_source: None,
            custom_type: Some("shared_channel".into()),
        });
        self.emit_queue_update();
        self.inner.agent.follow_up(create_custom_message(
            &"shared_channel".into(),
            CustomMessageContent::Text(prompt.to_owned()),
            true,
            None,
            crate::utils::iso_time::now_iso_string(),
        ));
        Ok(true)
    }
}
