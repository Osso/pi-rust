use super::*;

impl InteractiveMode {
    pub(super) async fn handle_compact_command(&self, custom_instructions: Option<JsString>) {
        self.stop_working_loader();
        self.status_container.borrow_mut().clear();
        let session = self.session();
        let saved = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = Arc::clone(&saved);
        let subscription = session.subscribe(Arc::new(move |event| {
            if matches!(event,AgentSessionEvent::CompactionEnd(event) if event.result.is_some()) {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));
        let result = session.compact(custom_instructions.as_ref()).await;
        session.unsubscribe(subscription);
        if let Err(error) = result
            && saved.load(std::sync::atomic::Ordering::SeqCst)
        {
            self.show_error(error.message());
        }
    }

    pub(super) fn rebuild_chat_after_compaction(&self, result: &crate::core::compaction::CompactionResult) {
        let timestamp = pi_js_compat::date::to_iso_string(self.now_millis() as i64).into();
        self.rebuild_chat_after_compaction_at(result, timestamp);
    }

    pub(super) fn rebuild_chat_after_compaction_at(
        &self,
        result: &crate::core::compaction::CompactionResult,
        timestamp: JsString,
    ) {
        let entries = self.session().session_manager().build_context_entries();
        *self.live_compaction_display.borrow_mut() =
            crate::core::session_manager::get_latest_compaction_entry(&entries).map(|entry| LiveCompactionDisplay {
                entry_id: entry.id().expect("compaction entries have IDs").clone(),
                result: result.clone(),
                timestamp: timestamp.clone(),
            });
        self.chat_container.borrow_mut().clear();
        let message = crate::core::messages::create_compaction_summary_message(
            result.summary.clone(),
            result.tokens_before,
            timestamp,
            &crate::core::messages::CompactionSummaryOptions {
                duration_ms: result.duration_ms,
                tokens_after: result.estimated_tokens_after,
                kept_from_previous_context_tokens: result.kept_from_previous_context_tokens,
                compacted_result_tokens: result.compacted_result_tokens,
                ..Default::default()
            },
        );
        self.add_message_to_chat(&message, false);
        let non_compaction_entries: Vec<_> = entries
            .into_iter()
            .filter(|entry| entry.entry_type() != "compaction")
            .collect();
        self.render_session_entries(&non_compaction_entries);
    }

    pub(super) fn render_edited_compaction_summary(&self, entry_id: &JsString, summary: &JsString) {
        let live_display = self.live_compaction_display.borrow().clone();
        if let Some(mut live_display) = live_display.filter(|display| &display.entry_id == entry_id) {
            live_display.result.summary = summary.clone();
            self.rebuild_chat_after_compaction_at(&live_display.result, live_display.timestamp);
            return;
        }
        self.chat_container.borrow_mut().clear();
        self.render_initial_messages();
    }

    pub(super) async fn deliver_compaction_message(
        &self,
        message: &CompactionQueuedMessage,
    ) -> Result<(), crate::core::agent_session::AgentSessionError> {
        let session = self.session();
        if self.is_extension_command(&message.text) {
            session
                .prompt(&message.text, follow_up_queue::typed_prompt_options())
                .await
        } else if message.mode == "followUp" {
            session.follow_up(&message.text, None).await
        } else {
            session.steer(&message.text, None).await
        }
    }

    /// Before the session ends: it saves these messages and delivers them when it opens again.
    pub(super) fn save_compaction_queue(&self) {
        let session = self.session();
        for message in std::mem::take(&mut *self.compaction_queued_messages.borrow_mut()) {
            if self.is_extension_command(&message.text) {
                continue;
            }
            let behavior = match message.mode {
                "steer" => StreamingBehavior::Steer,
                _ => StreamingBehavior::FollowUp,
            };
            if let Err(error) = session.save_text_for_next_start(&message.text, behavior) {
                eprintln!("Could not save a queued message: {}", encode_node_utf8(error.message()));
            }
        }
    }

    pub(super) fn show_compaction_queue_delivery_error(&self, error: &crate::core::agent_session::AgentSessionError) {
        self.show_error(&js_format!("Failed to send queued message: {}", error.message()));
    }

    pub(super) fn restore_compaction_queue(&self, queued: Vec<CompactionQueuedMessage>, error: &JsString) {
        self.session().clear_queue();
        let count = queued.len();
        *self.compaction_queued_messages.borrow_mut() = queued;
        self.update_pending_messages_display();
        self.show_error(&js_format!(
            "Failed to send queued message{}: {}",
            if count > 1 { "s" } else { "" },
            error
        ));
    }

    /// Remove the queued batch and its preview before returning the asynchronous delivery.
    pub(super) fn flush_compaction_queue(
        self: &Rc<Self>,
        will_retry: bool,
    ) -> impl std::future::Future<Output = ()> + 'static {
        let queued = std::mem::take(&mut *self.compaction_queued_messages.borrow_mut());
        if !queued.is_empty() {
            self.update_pending_messages_display();
        }
        let mode = Rc::clone(self);
        async move { mode.deliver_compaction_queue(queued, will_retry).await }
    }

    pub(super) async fn deliver_compaction_queue(&self, queued: Vec<CompactionQueuedMessage>, will_retry: bool) {
        if queued.is_empty() {
            return;
        }
        if will_retry {
            self.deliver_compaction_queue_on_retry(&queued).await;
            self.update_pending_messages_display();
            return;
        }

        let first_prompt = queued
            .iter()
            .position(|message| !self.is_extension_command(&message.text));
        let Some(first_prompt) = first_prompt else {
            self.prompt_compaction_queue_messages(&queued).await;
            return;
        };
        self.prompt_compaction_queue_messages(&queued[..first_prompt]).await;

        let result = self
            .deliver_compaction_prompt_suffix(&queued[first_prompt..], queued.clone())
            .await;
        if result.is_err() {
            self.restore_compaction_queue(
                queued,
                &JsString::from("Queued prompt ended before reporting its preflight result"),
            );
            return;
        }
        self.update_pending_messages_display();
    }

    pub(super) async fn deliver_compaction_queue_on_retry(&self, queued: &[CompactionQueuedMessage]) {
        for message in queued {
            if let Err(error) = self.deliver_compaction_message(message).await {
                self.show_compaction_queue_delivery_error(&error);
            }
        }
    }

    pub(super) async fn prompt_compaction_queue_messages(&self, messages: &[CompactionQueuedMessage]) {
        let session = self.session();
        for message in messages {
            if let Err(error) = session
                .prompt(&message.text, follow_up_queue::typed_prompt_options())
                .await
            {
                self.show_compaction_queue_delivery_error(&error);
            }
        }
    }

    pub(super) async fn deliver_compaction_prompt_suffix(
        &self,
        messages: &[CompactionQueuedMessage],
        restore_queue: Vec<CompactionQueuedMessage>,
    ) -> Result<(), crate::modes::interactive::compaction_queue_delivery::CompactionQueueDeliveryError> {
        let on_delivery_error = create_compaction_queue_delivery_error_handler(self.ui_id.get());
        let on_prompt_error = create_compaction_queue_prompt_error_handler(self.ui_id.get(), restore_queue);
        let prompt_session = self.session();
        let prompt = move |message, preflight_result| {
            prompt_compaction_queue_message(prompt_session.clone(), message, preflight_result)
        };

        deliver_compaction_queue_prompts(
            messages,
            |message| self.is_extension_command(&message.text),
            |message| Box::pin(async move { self.deliver_compaction_message(&message).await }),
            prompt,
            on_prompt_error,
            on_delivery_error,
        )
        .await
    }
}
