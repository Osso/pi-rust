use super::*;

fn queue_update_entries(previews: &[QueuedMessagePreview]) -> (Vec<JsString>, Vec<Option<i64>>) {
    previews
        .iter()
        .map(|preview| (preview.text.clone(), preview.sent_at_ms))
        .unzip()
}

fn read_runtime_process_identity() -> crate::core::runtime_process::ProcessIdentity {
    // Parse this during session construction; a failure propagates.
    let instance_id = crate::core::session_control_db::get_runtime_process_instance_id()
        .expect("runtime process identity must be readable");
    serde_json::from_str(instance_id).expect("runtime process identity must be valid JSON")
}

impl AgentSession {
    pub(super) fn find_tool_definition(&self, name: &str) -> Option<ToolDefinitionEntry> {
        lock(&self.inner.tool_definitions)
            .iter()
            .find(|(tool_name, _)| tool_name == name)
            .map(|(_, entry)| entry.clone())
    }

    /// Parent runtime session ID for supervisor-directed messages.
    pub fn multi_agent_parent_session_id(&self) -> Option<JsString> {
        self.inner.multi_agent_parent_session_id.clone()
    }

    /// Whether inbound runtime coordination is disabled.
    pub fn runtime_coordination_inbound_disabled(&self) -> bool {
        self.inner.disable_runtime_coordination_inbound.load(Ordering::SeqCst)
    }

    /// Disables inbound coordination, waits for current mailbox and turn-start gates, then stops transcript writes.
    pub async fn close_transcript(&self) {
        self.inner
            .disable_runtime_coordination_inbound
            .store(true, Ordering::SeqCst);
        let _mailbox_guard = self.inner.runtime_mailbox.drain_lock.lock().await;
        let _turn_start_guard = self.inner.turn_start_lock.lock().await;
        lock(&self.inner.session_manager).stop_persisting();
    }

    /// Callback fired after a shared-channel message is delivered.
    pub fn on_shared_channel_message_delivered(&self) -> Option<Arc<dyn Fn(JsString) + Send + Sync>> {
        self.inner.on_shared_channel_message_delivered.clone()
    }

    pub(super) fn runtime_mailbox_control_db_path(&self) -> Option<JsString> {
        lock(&self.inner.extension_control_db_path).clone().or_else(|| {
            lock(&self.inner.session_manager)
                .get_metadata_control_db_path()
                .cloned()
        })
    }

    /// Builds the detached-job lifecycle controller from the multi-agent store.
    pub fn get_detached_job_lifecycle_controller(
        &self,
    ) -> Option<Arc<crate::core::detached_job_runner::DetachedJobLifecycleController>> {
        use crate::core::detached_job_runner::{DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions};
        use crate::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};

        let store = self.inner.multi_agent_store.as_ref()?;
        let persistence = store.get_persistence_target()?;
        let control_db_path = self.runtime_mailbox_control_db_path()?;
        let id_store = Arc::clone(store);
        let process_identity = read_runtime_process_identity();
        let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
            control_db_path: control_db_path.clone(),
            create_agent_id: Arc::new(move || {
                id_store
                    .allocate_agent_id_for_lifecycle_coordinator("agent")
                    .map_err(|error| crate::core::sqlite::ControlDbError::new(error.message))
            }),
            now: Arc::new(crate::utils::iso_time::now_iso_string),
            process_identity,
            session_path: persistence.session_path.clone(),
        }));
        Some(Arc::new(DetachedJobLifecycleController::new(
            DetachedJobLifecycleControllerOptions {
                artifact_root: self.inner.agent_dir.clone(),
                control_db_path,
                coordinator,
                owner_agent_id: self.inner.multi_agent_agent_id.clone(),
                owner_session_id: self.session_id(),
                session_path: persistence.session_path,
                store: Arc::clone(store),
                write_bash_launch_manifest: None,
            },
        )))
    }

    /// Bound detached-job lifecycle controller, when a multi-agent store is configured.
    pub fn detached_job_lifecycle(
        &self,
    ) -> Option<Arc<crate::core::detached_job_runner::DetachedJobLifecycleController>> {
        self.get_detached_job_lifecycle_controller()
    }

    pub(super) fn emit(&self, event: &AgentSessionEvent) {
        let listeners: Vec<AgentSessionEventListener> = lock(&self.inner.event_listeners)
            .iter()
            .map(|(_, listener)| Arc::clone(listener))
            .collect();
        for listener in listeners {
            listener(event);
        }
    }

    /// Takes a non-consuming snapshot of the queued text and its matching send times.
    pub fn queue_update(&self) -> QueueUpdateEvent {
        let (steering, steering_sent_at_ms) = queue_update_entries(&lock(&self.inner.steering_messages));
        let (follow_up, follow_up_sent_at_ms) = queue_update_entries(&lock(&self.inner.follow_up_messages));
        QueueUpdateEvent {
            event_type: "queue_update",
            steering,
            follow_up,
            steering_sent_at_ms,
            follow_up_sent_at_ms,
        }
    }

    pub(super) fn emit_queue_update(&self) {
        self.emit(&AgentSessionEvent::QueueUpdate(self.queue_update()));
    }

    /// Aborts the current operation, then submits preserved user input.
    pub async fn interrupt(&self, message: &JsString, source: InputSource) -> Result<(), AgentSessionError> {
        let queued_messages = self.inner.agent.clear_all_queues();
        let (text, images) = collect_interrupted_user_input(&queued_messages, message)?;
        if text.is_empty() && images.is_empty() {
            return self.stop_turn().await;
        }
        let release = self.reserve_external_user_input();
        let result = async {
            self.abort().await?;
            let release_for_preflight = release.clone();
            self.prompt(
                &text,
                PromptOptions {
                    expand_prompt_templates: None,
                    images: Some(images.clone()),
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    source: Some(source),
                    preflight_result: Some(Arc::new(move |accepted| {
                        if accepted {
                            release_for_preflight.release();
                        }
                    })),
                    on_user_message_prepared: None,
                },
            )
            .await
        }
        .await;
        release.release();
        result
    }

    /// A dispatch stays active between model attempts, including during a retry delay.
    pub fn has_active_dispatch(&self) -> bool {
        lock(&self.inner.thinking_timeout_dispatch).is_some()
    }

    /// Wait through retries, queued continuations and delivery of the public `agent_settled` event.
    pub async fn wait_for_idle(&self) {
        self.inner.agent.wait_for_idle().await;
        self.inner
            .pending_settlements
            .subscribe()
            .wait_for(|count| *count == 0)
            .await
            .expect("the session owns the settlement sender");
    }

    /// Aborts for a user stop: the ended turn does not continue when the session opens again.
    pub async fn stop_turn(&self) -> Result<(), AgentSessionError> {
        let ends_turn = self.has_active_dispatch() || self.is_streaming();
        self.abort().await?;
        if ends_turn {
            self.record_stopped_turn()?;
        }
        Ok(())
    }

    pub(super) fn record_stopped_turn(&self) -> Result<(), AgentSessionError> {
        self.append_keeping_unsaved(|manager| manager.append_custom_entry(&STOPPED_TURN_ENTRY.into(), None))?;
        Ok(())
    }

    /// Aborts the current operation and waits for the agent to become idle.
    pub async fn abort(&self) -> Result<(), AgentSessionError> {
        self.cancel_supervisor_review();
        self.record_cleared_queue()?;
        lock(&self.inner.steering_messages).clear();
        lock(&self.inner.follow_up_messages).clear();
        self.inner.agent.clear_all_queues();
        self.emit_queue_update();
        self.stop_agent_run().await;
        Ok(())
    }

    /// Interrupts a turn, its pre-turn compaction or the manual compaction that holds it, leaving an
    /// idle session alone.
    pub async fn interrupt_turn(&self) -> Result<(), AgentSessionError> {
        if self.has_active_dispatch() || self.is_streaming() {
            self.abort_compaction();
            self.stop_turn().await?;
        } else if lock(&self.inner.interrupted_turn.abort_controller).is_some() {
            self.abort_compaction();
        } else {
            self.interrupt_foreground_compaction();
        }
        Ok(())
    }

    pub(super) async fn stop_agent_run(&self) {
        self.abort_codex_restriction_advice();
        self.cancel_codex_restriction_validation();
        if let Some(dispatch) = lock(&self.inner.thinking_timeout_dispatch).clone() {
            lock(&dispatch).cancelled = true;
        }
        self.abort_retry();
        self.clear_thinking_phase_deadline();
        *lock(&self.inner.thinking_phase_timeout_error) = None;
        self.inner.agent.abort();
        self.inner.agent.wait_for_idle().await;
    }
}
