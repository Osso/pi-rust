use super::*;

/// Between two rounds of the main loop while something happens.
const ACTIVE_TICK: Duration = Duration::from_millis(PARTIAL_UPDATE_RENDER_THROTTLE_MS);
/// The same without activity: lets the processor sleep. Input and session events do not wait for it.
const IDLE_TICK: Duration = Duration::from_millis(250);
const IDLE_AFTER: Duration = Duration::from_secs(2);

impl InteractiveMode {
    pub(super) fn subscribe_to_agent(self: &Rc<Self>) {
        if let Some((session, id)) = self.unsubscribe.borrow_mut().take() {
            session.unsubscribe(id);
        }
        let Some(sender) = self.events.borrow().clone() else {
            return;
        };
        let session = self.session();
        let generation = Arc::clone(&self.transcript_generation);
        let id = session.subscribe_with_session(move |session, event| {
            let snapshot = snapshot_session_event_for_display(event, session.retry_attempt());
            let _ = sender.send((generation.load(Ordering::SeqCst), snapshot));
        });
        *self.unsubscribe.borrow_mut() = Some((session, id));
    }

    pub(super) async fn drive_editor_autocomplete(&self) {
        let editor = self.editor();
        let default: Rc<RefCell<dyn EditorComponent>> = self.default_editor.clone();
        if Rc::ptr_eq(&editor, &default) {
            drive_autocomplete(editor).await;
            return;
        }
        tokio::select! {
            _ = drive_autocomplete(editor) => {}
            _ = drive_autocomplete(default) => {}
        }
    }

    /// Runs the interactive loop until shutdown.
    pub async fn run(self: Rc<Self>) -> Result<(), CallbackError> {
        self.bind_callbacks();
        let (event_sender, mut event_receiver) = tokio::sync::mpsc::unbounded_channel();
        *self.events.borrow_mut() = Some(event_sender);
        self.init().await?;
        self.start_resumed_run_at_startup().await;

        self.show_startup_warnings();
        self.process_control_message().await?;

        // The terminal can accept input while the single consumer awaits startup and later turns.
        let mode = Rc::clone(&self);
        let input_consumer = tokio::task::spawn_local(async move { mode.consume_user_inputs().await });

        let mut last_activity = Instant::now();
        loop {
            let tick = if last_activity.elapsed() < IDLE_AFTER {
                ACTIVE_TICK
            } else {
                IDLE_TICK
            };
            let ticked = tokio::select! {
                Some(event) = event_receiver.recv() => {
                    self.handle_session_event(event);
                    false
                }
                _ = self.drive_editor_autocomplete() => false,
                () = poll_fn(|cx| self.poll_editor_submit_callbacks(cx)) => false,
                () = self.ui.wait_for_input() => false,
                _ = tokio::time::sleep(self.next_timer_poll_delay(tick)) => true,
            };
            let changed = self.poll_interactive_ui().await;
            if changed || !ticked {
                last_activity = Instant::now();
            }
            if self.shutdown_requested.get() {
                break;
            }
        }

        self.editor_submit_callbacks.borrow_mut().clear();
        self.shutdown().await;
        input_consumer.abort();
        Ok(())
    }

    fn show_startup_warnings(self: &Rc<Self>) {
        let tmux_mode = Rc::clone(self);
        tokio::task::spawn_local(async move {
            if let Some(warning) = check_tmux_keyboard_setup().await {
                tmux_mode.show_warning(&warning);
            }
        });

        if !self.options.migrated_providers.is_empty() {
            self.show_warning(
                JsString::from("Migrated credentials to auth.json: ")
                    + JsString::join(self.options.migrated_providers.iter().cloned(), ", "),
            );
        }
        self.show_config_file_errors();
        if let Some(message) = self
            .options
            .model_fallback_message
            .as_ref()
            .filter(|message| !message.is_empty())
        {
            self.show_warning(message);
        }
        self.schedule_anthropic_subscription_auth_warning(None);
    }

    /// Returns whether something asked for a render.
    async fn poll_interactive_ui(self: &Rc<Self>) -> bool {
        self.ui
            .process_events_with_async(async || {
                self.drain_actions().await;
                self.handle_ui_requests().await;
                !self.shutdown_requested.get()
            })
            .await;
        self.handle_terminal_errors();
        self.poll_timers();
        self.apply_editor_border_color();
        let changed = self.ui.has_pending_render();
        // Not every change of the shown state asks for a render, so each round renders.
        self.ui.request_render();
        self.ui
            .flush_pending_renders()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        self.poll_child_view_events();
        self.poll_multi_agent_updates();
        self.handle_ui_requests().await;
        self.drain_actions().await;
        changed || self.ui.has_pending_render()
    }

    pub(super) async fn consume_user_inputs(&self) {
        self.submit_startup_prompts().await;
        loop {
            let text = self.get_user_input().await;
            if self.shutdown_requested.get() || self.is_shutting_down.load(Ordering::SeqCst) {
                return;
            }
            self.submit_main_loop_input(&text).await;
        }
    }

    /// Take the oldest input or wait for the editor to submit one.
    pub(super) async fn get_user_input(&self) -> JsString {
        loop {
            if let Some(text) = self.pending_user_inputs.borrow_mut().pop_front() {
                return text;
            }
            self.user_input_available.notified().await;
        }
    }

    pub(super) async fn submit_startup_prompts(&self) {
        let initial = self
            .options
            .initial_message
            .as_ref()
            .filter(|message| !message.is_empty())
            .map(|message| (message, self.options.initial_images.clone()));
        let remaining = self.options.initial_messages.iter().map(|message| (message, None));
        for (message, images) in initial.into_iter().chain(remaining) {
            if let Err(error) = self
                .prompt_startup_message(message, images, Some(pi_ai::types::InputSource::Interactive))
                .await
            {
                let message = match CallbackError::from(error).thrown_value() {
                    AbortReason::Error(error) | AbortReason::DomException(error) => error.message,
                    AbortReason::Value(_) => "Unknown error occurred".into(),
                };
                self.show_error(message);
            }
        }
    }

    pub(super) async fn prompt_startup_message(
        &self,
        message: &JsString,
        images: Option<Vec<ImageContent>>,
        source: Option<pi_ai::types::InputSource>,
    ) -> Result<(), crate::core::agent_session::AgentSessionError> {
        self.session()
            .prompt(
                message,
                PromptOptions {
                    images,
                    source,
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    ..PromptOptions::default()
                },
            )
            .await
    }

    /// `processControlMessage`: submits a claimed control-DB message and records
    /// its completion or failure.
    pub(super) async fn process_control_message(&self) -> Result<(), JsString> {
        let Some(message) = self.options.control_message.clone() else {
            return Ok(());
        };
        let Some(control_db_path) = self.options.control_db_path.as_ref() else {
            self.show_error("Cannot submit control message without a control DB path");
            return Ok(());
        };
        let result = match self.prompt_startup_message(&message.content, None, None).await {
            Ok(()) => crate::core::session_control_db::complete_incoming_message(control_db_path, message.id)
                .map_err(|error| JsString::from(error.to_string())),
            Err(error) => Err(error.message().to_owned()),
        };
        if let Err(error_message) = result {
            crate::core::session_control_db::fail_incoming_message(control_db_path, message.id, &error_message)
                .map_err(|error| JsString::from(error.to_string()))?;
            self.show_error(&error_message);
        }
        Ok(())
    }

    pub(super) fn report_async_action_failure(&self, result: Result<(), CallbackError>) {
        if let Err(error) = result {
            self.show_error(error.message);
        }
    }

    pub(super) async fn drain_actions(self: &Rc<Self>) {
        loop {
            let action = self.actions.borrow_mut().pop_front();
            let Some(action) = action else {
                return;
            };
            self.dispatch_action(action).await;
        }
    }

    pub(super) async fn start_editor_submit_callback(self: &Rc<Self>, text: JsString) {
        let mode = Rc::clone(self);
        let mut callback: EditorSubmitCallback = Box::pin(async move {
            let result = Box::pin(mode.submit(text)).await;
            mode.report_async_action_failure(result);
        });
        // Run the synchronous part before the next key. Only immediate routes can suspend here;
        // ordinary idle input has already been queued when its callback returns.
        let first_poll = poll_fn(|cx| Poll::Ready(callback.as_mut().poll(cx))).await;
        if first_poll.is_pending() {
            self.editor_submit_callbacks.borrow_mut().push(callback);
        }
    }

    pub(super) fn poll_editor_submit_callbacks(&self, cx: &mut std::task::Context<'_>) -> Poll<()> {
        let mut callbacks = self.editor_submit_callbacks.borrow_mut();
        let before = callbacks.len();
        callbacks.retain_mut(|callback| callback.as_mut().poll(cx).is_pending());
        if callbacks.len() < before {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    pub(super) async fn dispatch_action(self: &Rc<Self>, action: ModeAction) {
        let mode = Rc::clone(self);
        let started = match action {
            ModeAction::Submit(text) => {
                self.start_editor_submit_callback(text).await;
                None
            }
            ModeAction::ExternalEditor => Some(spawn_mode_action(async move {
                mode.report_async_action_failure(mode.handle_open_external_editor().await);
            })),
            ModeAction::FollowUp => Some(spawn_mode_action(async move {
                mode.report_async_action_failure(mode.handle_follow_up().await);
            })),
            ModeAction::NewSession => Some(spawn_mode_action(async move { mode.handle_clear_command().await })),
            ModeAction::CycleModel(direction) => {
                Some(spawn_mode_action(async move { mode.cycle_model(direction).await }))
            }
            ModeAction::StartProviderLogin(provider) => {
                Some(spawn_mode_action(
                    async move { mode.start_provider_login(provider).await },
                ))
            }
            ModeAction::Shutdown => {
                self.shutdown_requested.set(true);
                None
            }
            ModeAction::RefreshEditorBorder => {
                self.update_editor_border_color();
                None
            }
            ModeAction::Dequeue => {
                self.handle_dequeue()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                None
            }
        };
        if let Some(started) = started {
            started.await.unwrap_or_else(|_| {
                crate::utils::uncaught::throw_callback_uncaught(CallbackError::new(
                    "Queued mode action stopped before startup",
                ))
            });
        }
    }

    pub(super) async fn submit(&self, text: JsString) -> Result<(), CallbackError> {
        let submitted_text = text.clone();
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(());
        }
        self.close_response_complete_notification();
        let slash_command = crate::core::slash_commands::is_slash_command_input(&text);
        if slash_command {
            self.add_submitted_text_to_history(&text)?;
        }

        let text = crate::core::slash_commands::normalize_builtin_slash_command_separator(&text);
        if slash_command && self.submit_builtin_slash_command(&text).await? {
            return Ok(());
        }

        if self.submit_user_bash(&text).await? {
            return Ok(());
        }

        // Only plain text edits a summary or steers a child.
        let is_plain_text = !slash_command && !text.starts_with('!');
        if is_plain_text && self.submit_pending_compaction_summary_edit(&text)? {
            return Ok(());
        }
        if is_plain_text && self.submit_selected_agent_steering(&text, &submitted_text).await? {
            return Ok(());
        }

        let session = self.session();
        if session.is_compacting() {
            return self.submit_during_compaction(&session, &text).await;
        }

        self.add_submitted_text_to_history(&text)?;
        self.clear_editor()?;
        if session.is_streaming() {
            self.steer_streaming_turn(&session, &text).await;
            return Ok(());
        }

        self.flush_pending_bash_components();
        self.pending_user_inputs.borrow_mut().push_back(text);
        self.user_input_available.notify_one();
        Ok(())
    }

    async fn submit_builtin_slash_command(&self, text: &JsString) -> Result<bool, CallbackError> {
        let Some(command) = text.strip_prefix('/') else {
            return Ok(false);
        };
        let (name, args) = match command.find(' ') {
            Some(index) => (command.slice(0, index), command.slice(index + 1, command.len()).trim()),
            None => (command, JsString::default()),
        };
        self.handle_slash_command(&name, &args).await
    }

    /// `!cmd` runs a shell command and `!!cmd` runs it without adding it to the context.
    /// Returns false when `text` is not a non-empty shell command.
    async fn submit_user_bash(&self, text: &JsString) -> Result<bool, CallbackError> {
        let Some(command) = text.strip_prefix('!') else {
            return Ok(false);
        };
        let exclude_from_context = command.starts_with('!');
        let command = if exclude_from_context {
            command.slice(1, command.len()).trim()
        } else {
            command.trim()
        };
        if command.is_empty() {
            return Ok(false);
        }
        if self.session().is_bash_running() {
            self.show_warning(&js_format!(
                "A bash command is running. Press {} to cancel it first.",
                key_text("app.interrupt")
            ));
            self.editor().borrow_mut().set_text(text)?;
            return Ok(true);
        }
        self.add_submitted_text_to_history(text)?;
        self.handle_bash_command(command.to_owned(), exclude_from_context).await;
        self.is_bash_mode.set(false);
        self.update_editor_border_color();
        Ok(true)
    }

    /// During compaction, extension commands run at once and other text is queued as steering.
    async fn submit_during_compaction(&self, session: &AgentSession, text: &JsString) -> Result<(), CallbackError> {
        if !self.is_extension_command(text) {
            return self.queue_compaction_message(text, "steer");
        }
        self.add_submitted_text_to_history(text)?;
        self.editor().borrow_mut().set_text(&JsString::default())?;
        session
            .prompt(text, follow_up_queue::typed_prompt_options())
            .await
            .map_err(CallbackError::from)
    }

    async fn steer_streaming_turn(&self, session: &AgentSession, text: &JsString) {
        let result = session
            .prompt(
                text,
                PromptOptions {
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    on_user_message_prepared: Some(prepared_user_message_callback()),
                    ..follow_up_queue::typed_prompt_options()
                },
            )
            .await;
        self.cleanup_or_show_error(session, text, result);
        if self.remove_provisional_user_messages() {
            self.ui.request_render();
        }
        self.update_pending_messages_display();
        self.ui.request_render();
    }

    pub(super) fn cleanup_or_show_error(
        &self,
        session: &AgentSession,
        text: &JsString,
        result: Result<(), AgentSessionError>,
    ) {
        // Clean up referenced files after a successful submission.
        match result {
            Ok(()) if session.is_streaming() => self.defer_clipboard_temp_file_cleanup(session, text),
            Ok(()) => self.clipboard_temp_files.borrow_mut().cleanup_referenced_in(text),
            Err(error) => self.show_error(error.message()),
        }
    }

    pub(super) fn defer_clipboard_temp_file_cleanup(&self, session: &AgentSession, text: &JsString) {
        let cleanup_id = self.next_clipboard_temp_file_cleanup_id.get();
        self.next_clipboard_temp_file_cleanup_id.set(cleanup_id.wrapping_add(1));
        let sender = self.ui_sender.clone();
        let is_shutting_down = Arc::clone(&self.is_shutting_down);
        let notification_sent = Arc::new(AtomicBool::new(false));
        let notification_sent_in_callback = Arc::clone(&notification_sent);
        let subscription_id = session.subscribe(Arc::new(move |event| {
            if !matches!(event, AgentSessionEvent::AgentSettled(_))
                || notification_sent_in_callback.swap(true, Ordering::SeqCst)
            {
                return;
            }
            if let Err(error) = sender.send(UiRequest::ClipboardTempFilesSettled(cleanup_id))
                && !is_shutting_down.load(Ordering::SeqCst)
            {
                eprintln!("could not queue clipboard temp-file cleanup after agent settlement: {error}");
            }
        }));
        self.pending_clipboard_temp_file_cleanups.borrow_mut().insert(
            cleanup_id,
            PendingClipboardTempFileCleanup {
                session: session.clone(),
                subscription_id,
                text: text.clone(),
            },
        );
    }

    pub(super) fn cleanup_clipboard_temp_files_after_settled(&self, cleanup_id: u64) {
        let pending = self
            .pending_clipboard_temp_file_cleanups
            .borrow_mut()
            .shift_remove(&cleanup_id);
        let Some(pending) = pending else {
            return;
        };
        pending.session.unsubscribe(pending.subscription_id);
        self.clipboard_temp_files
            .borrow_mut()
            .cleanup_referenced_in(&pending.text);
    }

    pub(super) fn unsubscribe_pending_clipboard_temp_file_cleanups(&self) {
        let pending = std::mem::take(&mut *self.pending_clipboard_temp_file_cleanups.borrow_mut());
        for (_, cleanup) in pending {
            cleanup.session.unsubscribe(cleanup.subscription_id);
        }
    }

    pub(super) async fn submit_main_loop_input(&self, text: &JsString) {
        let session = self.session();
        let direct_command = text
            .strip_prefix('/')
            .and_then(|command| command.split(' ').next())
            .is_some_and(|command| session.extension_runner().get_prompt_command(&command).is_some());
        let submitted = (!direct_command).then(|| {
            AgentMessage::User(pi_ai::types::UserMessage {
                role: Default::default(),
                content: pi_ai::types::UserContent::Blocks(vec![pi_ai::types::TextOrImageContent::Text(
                    pi_ai::types::TextContent::new(text.clone()),
                )]),
                input_source: None,
                provider_native: None,
                timestamp: js_now_millis(),
            })
        });
        if let Some(message) = &submitted {
            self.render_prepared_user_message(message);
        }
        let pending = Arc::new(std::sync::Mutex::new(submitted));
        let mode_id = self.ui_id.get();
        let prepared: crate::core::agent_session::UserMessagePreparedCallback = Arc::new(move |message| {
            if let Some(mode) = with_mode(mode_id, |mode| mode) {
                let previous = pending
                    .lock()
                    .unwrap_or_else(|_| throw_uncaught(ERROR, "Provisional prompt lock poisoned"))
                    .take();
                if let Some(previous) = previous {
                    mode.discard_prepared_user_message(&previous);
                }
                mode.render_prepared_user_message(message);
            }
        });
        let result = session
            .prompt(
                text,
                PromptOptions {
                    streaming_behavior: Some(StreamingBehavior::Steer),
                    on_user_message_prepared: Some(prepared),
                    ..follow_up_queue::typed_prompt_options()
                },
            )
            .await;
        self.cleanup_or_show_error(&session, text, result);
        if self.remove_provisional_user_messages() {
            self.ui.request_render();
        }
    }
}
