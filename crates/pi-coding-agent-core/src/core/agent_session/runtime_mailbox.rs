use super::*;
use crate::core::runtime_mailbox_acceptance::RuntimeMailboxAcceptanceRef;

fn mailbox_images(messages: &[RuntimeMailboxMessage]) -> Vec<pi_ai::types::ImageContent> {
    messages
        .iter()
        .flat_map(|message| message.images.iter().map(|image| image.content()))
        .collect()
}

/// Claimed mail that becomes one user message, and the mail that follows it in the same run.
pub(super) struct MailboxPrompt {
    pub(super) text: JsString,
    pub(super) source: InputSource,
    pub(super) messages: Vec<RuntimeMailboxMessage>,
    pub(super) following: Vec<MailboxPrompt>,
}

impl MailboxPrompt {
    pub(super) fn user_message(&self) -> AgentMessage {
        create_user_message(&self.text, &mailbox_images(&self.messages), Some(self.source))
    }
}

/// Each message the user typed stays a separate interactive prompt with exactly that text; other
/// mail that arrived in a row shares one extension prompt.
fn group_mailbox_prompts(
    messages: Vec<RuntimeMailboxMessage>,
    recipient_session_id: &JsString,
) -> Result<Vec<MailboxPrompt>, AgentSessionError> {
    let mut prompts: Vec<MailboxPrompt> = Vec::new();
    for message in messages {
        let text =
            crate::core::runtime_coordination_format::format_runtime_mailbox_prompt(&message, recipient_session_id)
                .map_err(error)?;
        let source = if message.from_user == Some(true) {
            InputSource::Interactive
        } else {
            InputSource::Extension
        };
        match prompts.last_mut() {
            Some(previous) if source == InputSource::Extension && previous.source == source => {
                previous.text = JsString::join([previous.text.clone(), text], "\n\n");
                previous.messages.push(message);
            }
            _ => prompts.push(MailboxPrompt {
                text,
                source,
                messages: vec![message],
                following: Vec::new(),
            }),
        }
    }
    Ok(prompts)
}

fn mailbox_acceptance_refs(messages: &[RuntimeMailboxMessage]) -> Vec<RuntimeMailboxAcceptanceRef> {
    messages.iter().map(RuntimeMailboxAcceptanceRef::from).collect()
}

/// True while this process owns the recipient's listener, so it may claim the recipient's mail.
fn is_own_mailbox_listener(
    control_db_path: &JsString,
    recipient: &crate::core::session_control_db::RuntimeMailboxAddress,
) -> Result<bool, AgentSessionError> {
    let listener = crate::core::session_control_db::read_runtime_mailbox_listener(control_db_path, recipient)?;
    Ok(listener.is_some_and(|row| row.foreign_namespace.is_none() && row.pid == std::process::id()))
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

    /// A failed automatic mail check must not interrupt an unrelated prompt or tool result.
    pub(super) async fn check_incoming_mail(&self, options: DrainCoordinationOptions) -> bool {
        match self.drain_runtime_coordination_messages(options).await {
            Ok(ready) => ready,
            Err(error) => {
                self.report_save_failure("runtime_mailbox", error.message());
                false
            }
        }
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
        let turn_started_at = self.inner.agent.last_user_timestamp().unwrap_or(0.0);
        let global_settings = lock(&self.inner.settings_manager).get_global_settings();
        crate::core::blocked_turn_mailbox::read_blocked_turn_mailbox_action(
            &control_db_path,
            &recipient,
            turn_started_at,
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
        match self.is_streaming() {
            true if !can_steer_active_turn => {
                if !self.read_blocked_turn_mailbox_action()? {
                    self.answer_pyrun_bridge_requests().await?;
                    return Ok(false);
                }
                self.stop_agent_run().await;
                return Box::pin(self.drain_runtime_mailbox_messages(options)).await;
            }
            false if !options.trigger_if_idle => return Ok(false),
            _ => {}
        }
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(false);
        };
        self.deliver_ready_runtime_mailbox_messages(&control_db_path, options, can_steer_active_turn)
            .await
    }

    /// Answers detached Pyrun jobs during a turn, which can wait in one tool without a checkpoint.
    /// It does not hold the drain lock: a slow answer must not delay the turn's own mail.
    async fn answer_pyrun_bridge_requests(&self) -> Result<(), AgentSessionError> {
        let Some(control_db_path) = self.runtime_mailbox_control_db_path() else {
            return Ok(());
        };
        let recipient = self.runtime_mailbox_recipient();
        if !is_own_mailbox_listener(&control_db_path, &recipient)? {
            return Ok(());
        }
        let requests = crate::core::session_control_db::take_runtime_mailbox_messages_for_delivery(
            &control_db_path,
            &recipient,
            |message| Ok(message.is_pyrun_bridge_request()),
            i64::MAX as usize,
        )?;
        let refs = mailbox_acceptance_refs(&requests);
        let answered = self.accept_intercepted_mailbox_messages(requests).await;
        self.release_unaccepted_mailbox_messages(&control_db_path, &refs)?;
        answered.map(|_| ())
    }

    fn release_unaccepted_mailbox_messages(
        &self,
        control_db_path: &JsString,
        refs: &[RuntimeMailboxAcceptanceRef],
    ) -> Result<(), AgentSessionError> {
        crate::core::runtime_mailbox_acceptance::release_unaccepted_runtime_mailbox_messages(
            &lock(&self.inner.session_manager),
            control_db_path,
            refs,
        )?;
        Ok(())
    }

    async fn lock_mailbox_turn(
        &self,
        can_steer_active_turn: bool,
    ) -> (MailboxDeliveryMode, Option<tokio::sync::MutexGuard<'_, ()>>) {
        if can_steer_active_turn {
            return (MailboxDeliveryMode::Steer, None);
        }
        let guard = self.inner.turn_start_lock.lock().await;
        let mode = if self.model_cooldown_blocks_wake() {
            MailboxDeliveryMode::Cooldown
        } else {
            MailboxDeliveryMode::Prompt
        };
        (mode, Some(guard))
    }

    pub(super) fn own_multi_agent_lifecycle(&self) -> Option<AgentLifecycle> {
        let agent_id = self.inner.multi_agent_agent_id.as_ref()?;
        Some(self.inner.multi_agent_store.as_ref()?.get_agent(agent_id)?.lifecycle)
    }

    fn claim_local_mailbox_messages(
        &self,
        control_db_path: &JsString,
        mode: MailboxDeliveryMode,
        options: DrainCoordinationOptions,
    ) -> Result<Option<(JsString, Vec<RuntimeMailboxMessage>)>, AgentSessionError> {
        if mode != MailboxDeliveryMode::Steer {
            let model = self.inner.agent.model();
            if !self.inner.model_registry.has_configured_auth(&model)? {
                return Ok(None);
            }
            // A closed child's aborted turn ends with messages still queued; they must not start another turn.
            if self.own_multi_agent_lifecycle() == Some(AgentLifecycle::Cancelling) {
                return Ok(None);
            }
        }
        let recipient = self.runtime_mailbox_recipient();
        if !is_own_mailbox_listener(control_db_path, &recipient)? {
            return Ok(None);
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
        Ok(Some((recipient.session_id, messages)))
    }

    async fn deliver_ready_runtime_mailbox_messages(
        &self,
        control_db_path: &JsString,
        options: DrainCoordinationOptions,
        can_steer_active_turn: bool,
    ) -> Result<bool, AgentSessionError> {
        let drain_guard = self.inner.runtime_mailbox.drain_lock.lock().await;
        if self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let (mode, guard) = self.lock_mailbox_turn(can_steer_active_turn).await;
        // Check after the lock: mail that arrived during the summary before a stop waited there.
        if now_millis() < self.inner.runtime_mailbox.held_until_ms.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let Some((session_id, messages)) = self.claim_local_mailbox_messages(control_db_path, mode, options)? else {
            return Ok(false);
        };
        let refs = mailbox_acceptance_refs(&messages);
        let result = self
            .deliver_claimed_runtime_mailbox_messages(messages, &session_id, mode, guard, drain_guard)
            .await;
        self.release_unaccepted_mailbox_messages(control_db_path, &refs)?;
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
        crate::core::extensions::types::refresh_worker_resume_schedule(recipient_session_id).await?;
        let mut prompts = group_mailbox_prompts(prompt_messages, recipient_session_id)?;
        if mode == MailboxDeliveryMode::Steer {
            self.steer_mailbox_prompts(&prompts)?;
            return Ok(true);
        }
        let mut prompt = prompts.remove(0);
        prompt.following = prompts;
        self.prompt_mailbox_messages(&prompt, guard, drain_guard).await
    }

    pub(super) fn steer_mailbox_prompts(&self, prompts: &[MailboxPrompt]) -> Result<(), AgentSessionError> {
        for prompt in prompts {
            self.accept_and_steer_mail(&prompt.messages, prompt.user_message())?;
        }
        Ok(())
    }

    /// A rejected claim will be retried. Never leave that message in the agent queue too.
    pub(super) fn accept_and_steer_mail(
        &self,
        messages: &[RuntimeMailboxMessage],
        message: AgentMessage,
    ) -> Result<(), AgentSessionError> {
        self.accept_runtime_mailbox_messages(messages, Some(&message))?;
        self.steer_agent_with_mail(message);
        Ok(())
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
        prompt: &MailboxPrompt,
        guard: Option<tokio::sync::MutexGuard<'_, ()>>,
        drain_guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, AgentSessionError> {
        let guard = guard.expect("prompt delivery holds the turn start lock");
        // Release the mailbox drain before starting the prompt: its tool-result
        // checkpoint must be able to drain again while this prompt is running.
        drop(drain_guard);
        let result = Box::pin(self.prompt_turn(
            &prompt.text,
            PromptOptions {
                expand_prompt_templates: Some(false),
                source: Some(prompt.source),
                images: {
                    let images = mailbox_images(&prompt.messages);
                    (!images.is_empty()).then_some(images)
                },
                ..Default::default()
            },
            guard,
            Some(prompt),
        ))
        .await;
        self.complete_runtime_mailbox_steering_turn()?;
        result?;
        // Mail that arrived after the turn's last checkpoint must not wait for the next poll.
        Box::pin(self.drain_runtime_mailbox_messages(DrainCoordinationOptions {
            checkpoint: None,
            include_next_model_call: false,
            trigger_if_idle: true,
        }))
        .await
    }

    /// An accepted detached-job notice (`terminal:` store ref) reports the job's outcome, so the
    /// job's pending completion or failure notification is settled and `wait_agent` does not
    /// report it again.
    fn settle_detached_job_notifications(&self, message: &RuntimeMailboxMessage) -> Result<(), AgentSessionError> {
        let (Some(store), Some(job_id)) = (self.inner.multi_agent_store.as_ref(), message.sender.agent_id.as_ref())
        else {
            return Ok(());
        };
        if !message.store_ref.message_id.starts_with("terminal:") {
            return Ok(());
        }
        store.consume_completion_notifications_for_agent(job_id)?;
        store.consume_failure_notifications_for_agent(job_id)?;
        Ok(())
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
        let refs = mailbox_acceptance_refs(messages);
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
            self.settle_detached_job_notifications(message)?;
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
        // Only the parent's close_agent finishes a foreman (docs/specs/foreman.md).
        if agent.agent_type == "foreman" {
            return Ok(());
        }
        let mut steering = lock(&self.inner.runtime_mailbox.steering_agent_ids);
        if !steering.iter().any(|tracked| tracked == &agent.id) {
            steering.push(agent.id);
        }
        Ok(())
    }

    /// Settles the steered agents once their turn ended. A steer can join a run that is still alive,
    /// for example one that retries a failed request; that run settles them at its own end.
    pub(super) fn complete_runtime_mailbox_steering_turn(&self) -> Result<(), CallbackError> {
        if self.has_active_dispatch() {
            return Ok(());
        }
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let agent_ids = lock(&self.inner.runtime_mailbox.steering_agent_ids).clone();
        if agent_ids.is_empty() {
            return Ok(());
        }
        let assistant = self.find_last_assistant_message();
        let lifecycle = runtime_mailbox_steering_lifecycle(assistant.as_ref());
        let detail = match lifecycle {
            AgentLifecycle::Completed => find_turn_report(&self.inner.agent.messages()),
            AgentLifecycle::Failed => assistant.and_then(|message| message.error_message),
            _ => None,
        }
        .map(|detail| detail.trim())
        .filter(|detail| !detail.is_empty());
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

    /// A new run replaces a recorded end that waits for descendants: its own end decides.
    pub(super) fn reopen_deferred_steered_terminals(&self) {
        let pending = std::mem::take(&mut *lock(&self.inner.runtime_mailbox.pending_terminal));
        let mut steering = lock(&self.inner.runtime_mailbox.steering_agent_ids);
        for (agent_id, _) in pending {
            if !steering.contains(&agent_id) {
                steering.push(agent_id);
            }
        }
        drop(steering);
        *lock(&self.inner.runtime_mailbox.pending_terminal_unsubscribe) = None;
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
        let shared_channel = JsString::from("shared_channel");
        let message = create_custom_message(
            &shared_channel,
            CustomMessageContent::Text(prompt.clone()),
            true,
            None,
            crate::utils::iso_time::now_iso_string(),
        );
        if options.trigger_if_idle && !self.is_streaming() {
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
            sent_at_ms: message.timestamp().and_then(timestamp_millis),
            input_source: None,
            custom_type: Some(shared_channel),
        });
        self.emit_queue_update();
        self.inner.agent.follow_up(message);
        Ok(true)
    }
}
