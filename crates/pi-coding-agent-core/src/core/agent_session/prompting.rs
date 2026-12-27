use super::runtime_mailbox::MailboxPrompt;
use super::*;

/// The user message of a prompt and the input its start hooks receive.
pub(super) struct PreparedPrompt {
    pub(super) messages: Vec<AgentMessage>,
    pub(super) text: JsString,
    pub(super) images: Option<Vec<ImageContent>>,
    pub(super) source: Option<InputSource>,
}

impl AgentSession {
    /// Sends a prompt to the agent.
    pub async fn prompt(&self, text: impl Into<JsString>, options: PromptOptions) -> Result<(), AgentSessionError> {
        let text = text.into();
        let text = &text;
        let expand = options.expand_prompt_templates.unwrap_or(true);
        let slash_command = expand && crate::core::slash_commands::is_slash_command_input(text);
        if slash_command && self.try_execute_extension_command(text, &options).await? {
            return Ok(());
        }
        let guard = self.inner.turn_start_lock.lock().await;
        if let Some(replacement) = self.recover_working_directory_before_run().await? {
            drop(guard);
            return Box::pin(replacement.prompt(text.clone(), options)).await;
        }
        if slash_command && !self.is_known_slash_command(text) {
            return Err(error(
                JsString::from("Unknown slash command: ") + slash_command_name(text),
            ));
        }
        let result = self.prompt_turn(text, options, guard, None).await;
        if result.is_ok() {
            self.drain_runtime_coordination_messages(DrainCoordinationOptions {
                checkpoint: None,
                include_next_model_call: false,
                trigger_if_idle: true,
            })
            .await?;
        }
        result
    }

    pub(super) async fn prompt_turn(
        &self,
        text: &JsString,
        options: PromptOptions,
        guard: tokio::sync::MutexGuard<'_, ()>,
        mailbox: Option<&MailboxPrompt>,
    ) -> Result<(), AgentSessionError> {
        let preflight = options.preflight_result.clone();
        let result = self
            .prompt_turn_inner(text, &options, mailbox.map(|prompt| prompt.messages.as_slice()))
            .await;
        match result {
            Ok(Some(mut prompt)) => {
                if let Some(mailbox) = mailbox {
                    self.accept_prompt_mail(mailbox, &mut prompt.messages)?;
                }
                if let Some(preflight) = &preflight {
                    preflight(true);
                }
                drop(guard);
                let result = self.run_prepared_prompt(prompt).await;
                self.complete_runtime_mailbox_steering_turn()?;
                result
            }
            Ok(None) => {
                if let Some(preflight) = &preflight {
                    preflight(true);
                }
                Ok(())
            }
            Err(error) => {
                if let Some(preflight) = &preflight {
                    preflight(false);
                }
                Err(error)
            }
        }
    }

    /// Stores the mail that starts this run and adds the mail that follows it, in the same order.
    fn accept_prompt_mail(
        &self,
        mailbox: &MailboxPrompt,
        prompt_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), AgentSessionError> {
        self.accept_runtime_mailbox_messages(&mailbox.messages, prompt_messages.first())?;
        for (index, following) in mailbox.following.iter().enumerate() {
            let message = following.user_message();
            self.accept_runtime_mailbox_messages(&following.messages, Some(&message))?;
            prompt_messages.insert(index + 1, message);
        }
        Ok(())
    }

    pub(super) async fn prompt_turn_inner(
        &self,
        text: &JsString,
        options: &PromptOptions,
        mailbox_messages: Option<&[RuntimeMailboxMessage]>,
    ) -> Result<Option<PreparedPrompt>, AgentSessionError> {
        if lock(&self.inner.compaction_abort_controller).is_some() {
            return Err(error(
                "Cannot submit a prompt while compaction is in progress. Wait for compaction to finish and retry.",
            ));
        }
        let input = self.prepare_prompt_input(text, options).await?;
        let Some((text, images)) = input else {
            if let Some(batch) = mailbox_messages {
                self.accept_runtime_mailbox_messages(batch, None)?;
            }
            return Ok(None);
        };
        if self.queue_prompt_if_streaming(&text, images.as_deref(), options, mailbox_messages)? {
            return Ok(None);
        }
        self.prepare_prompt_turn().await?;
        if self.queue_prompt_if_streaming(&text, images.as_deref(), options, mailbox_messages)? {
            return Ok(None);
        }
        self.record_system_prompt_basis()?;
        let messages = self.build_prompt_messages(&text, images.as_deref(), options);
        Ok(Some(PreparedPrompt {
            messages,
            text,
            images,
            source: options.source,
        }))
    }

    pub(super) async fn prepare_prompt_input(
        &self,
        text: &JsString,
        options: &PromptOptions,
    ) -> Result<Option<(JsString, Option<Vec<ImageContent>>)>, AgentSessionError> {
        let mut current_text = text.to_owned();
        let mut current_images = options.images.clone();
        match self
            .emit_extension_input(
                &current_text,
                current_images.as_deref(),
                options.source,
                if self.is_streaming() {
                    options.streaming_behavior
                } else {
                    None
                },
            )
            .await
        {
            InputEventResult::Handled => return Ok(None),
            InputEventResult::Transform { text, images } => {
                current_text = text;
                if let Some(images) = images {
                    current_images = Some(images.into_vec());
                }
            }
            InputEventResult::Continue => {}
        }
        self.record_codex_restriction_user_request(text, options.source)?;
        if options.expand_prompt_templates.unwrap_or(true) {
            current_text = self.expand_skill_command(&current_text);
            current_text = expand_prompt_template(&current_text, &self.prompt_templates());
        }
        Ok(Some((current_text, current_images)))
    }

    pub(super) fn is_supervised_main_session(&self) -> bool {
        !self.inner.no_supervisor
            && self.inner.multi_agent_agent_id.as_ref().is_none_or(JsString::is_empty)
            && !self.inner.multi_agent_requires_agent_id
    }

    pub(super) fn record_codex_restriction_user_request(
        &self,
        text: &JsString,
        source: Option<InputSource>,
    ) -> Result<(), AgentSessionError> {
        if source == Some(InputSource::Extension) || !self.is_supervised_main_session() {
            return Ok(());
        }
        self.save_codex_restriction_user_request(text)
    }

    pub(super) fn queue_prompt_if_streaming(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        options: &PromptOptions,
        mailbox_messages: Option<&[RuntimeMailboxMessage]>,
    ) -> Result<bool, AgentSessionError> {
        if !self.is_streaming() {
            return Ok(false);
        }
        let images = images.unwrap_or_default();
        if let Some(batch) = mailbox_messages {
            let message = create_user_message(text, images, options.source.or(Some(InputSource::Extension)));
            self.steer_agent_with_mail(message.clone());
            self.accept_runtime_mailbox_messages(batch, Some(&message))?;
            return Ok(true);
        }
        match options.streaming_behavior {
            Some(StreamingBehavior::FollowUp) => {
                self.queue_follow_up(text, images, options.source);
            }
            Some(StreamingBehavior::Steer) => {
                self.queue_steer(text, images, options.source);
            }
            None => {
                return Err(error(
                    "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message.",
                ));
            }
        }
        Ok(true)
    }

    pub(super) async fn prepare_prompt_turn(&self) -> Result<(), AgentSessionError> {
        self.flush_pending_run_messages();
        self.validate_model_authentication()?;
        if let Some((last_assistant, identity)) = self.find_last_assistant_message_with_identity() {
            self.check_compaction(&last_assistant, Some(&identity), false).await?;
        }
        Ok(())
    }

    pub(super) fn build_prompt_messages(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        options: &PromptOptions,
    ) -> Vec<AgentMessage> {
        let user_message = create_user_message(text, images.unwrap_or_default(), options.source);
        if let Some(callback) = &options.on_user_message_prepared {
            callback(&user_message);
        }
        let mut messages = vec![user_message];
        messages.extend(lock(&self.inner.pending_next_turn_messages).drain(..));
        messages
    }

    pub(super) async fn apply_before_agent_start(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        source: Option<InputSource>,
    ) -> Result<Vec<AgentMessage>, AgentSessionError> {
        self.record_system_prompt_basis()?;
        let base_prompt = lock(&self.inner.base_system_prompt).clone();
        let base_options = lock(&self.inner.base_system_prompt_options)
            .options
            .clone()
            .unwrap_or_else(|| BuildSystemPromptOptions {
                cwd: self.inner.cwd.clone(),
                ..Default::default()
            });
        let result = self.emit_before_agent_start(text, images, source, &base_options).await;
        let payloads = result
            .as_ref()
            .and_then(|result| result.messages.clone())
            .unwrap_or_default();
        let messages = Self::create_before_agent_start_messages(payloads);
        let system_prompt_override = result.and_then(|result| result.system_prompt);
        *lock(&self.inner.system_prompt_override) = system_prompt_override.clone();
        let run_prompt = system_prompt_override.unwrap_or_else(|| base_prompt.clone());
        self.record_system_prompt_addition(&base_prompt, &run_prompt)?;
        self.inner.agent.set_system_prompt(run_prompt);
        Ok(messages)
    }

    pub(super) async fn apply_continuation_before_agent_start(&self) -> Result<Vec<AgentMessage>, AgentSessionError> {
        self.apply_before_agent_start(&JsString::default(), None, None).await
    }

    pub(super) fn create_before_agent_start_messages(
        payloads: Vec<crate::core::extensions::types::CustomMessagePayload>,
    ) -> Vec<AgentMessage> {
        payloads
            .into_iter()
            .map(|payload| {
                let content = match payload.content {
                    crate::core::extensions::types::CustomMessageContent::Text(text) => {
                        CustomMessageContent::Text(text)
                    }
                    crate::core::extensions::types::CustomMessageContent::Blocks(blocks) => {
                        CustomMessageContent::Blocks(blocks)
                    }
                };
                create_custom_message(
                    &payload.custom_type,
                    content,
                    payload.display,
                    payload.details,
                    crate::utils::iso_time::now_iso_string(),
                )
            })
            .collect()
    }

    pub(super) fn is_known_slash_command(&self, text: &JsString) -> bool {
        let name = slash_command_name(text).strip_prefix("/").expect("slash prefix");
        if builtin_slash_commands().iter().any(|command| name == command.name) {
            return true;
        }
        if let Some(skill_name) = name.strip_prefix("skill:") {
            return self
                .inner
                .resource_loader
                .get_skills()
                .skills
                .iter()
                .any(|skill| skill_name == skill.name);
        }
        self.prompt_templates().iter().any(|template| name == template.name)
    }

    pub(super) fn expand_skill_command(&self, text: &JsString) -> JsString {
        let Some(rest) = text.strip_prefix("/skill:") else {
            return text.to_owned();
        };
        let name_end = rest
            .units()
            .iter()
            .position(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
            .unwrap_or(rest.len());
        let skill_name = rest.slice(0, name_end);
        let args = rest.slice(name_end, rest.len()).trim();
        let skills = self.inner.resource_loader.get_skills().skills;
        let Some(skill) = skills.iter().find(|skill| skill_name == skill.name) else {
            return text.to_owned();
        };
        let result = std::fs::read(encode_node_utf8(&skill.file_path))
            .map_err(|error| pi_js_compat::node_fs::node_read_error(&error, &skill.file_path))
            .and_then(|bytes| {
                strip_frontmatter(JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
                    .map_err(|error| error.message().clone())
            });
        match result {
            Ok(body) => {
                let block = pi_js_compat::js_format!(
                    "<skill name=\"{}\" location=\"{}\">\nReferences are relative to {}.\n\n{}\n</skill>",
                    &skill.name,
                    &skill.file_path,
                    &skill.base_dir,
                    body.trim()
                );
                if args.is_empty() { block } else { block + "\n\n" + args }
            }
            Err(error) => {
                self.extension_runner()
                    .emit_error(crate::core::extensions::types::ExtensionError {
                        extension_path: skill.file_path.clone(),
                        event: "skill_expansion".into(),
                        error,
                        stack: None,
                    });
                text.clone()
            }
        }
    }

    /// `_prepareQueuedInput`: rejects extension commands, runs input handlers, and expands skills and
    /// templates; `None` when an input handler consumed the message.
    pub(super) async fn prepare_queued_input(
        &self,
        text: &JsString,
        images: Option<&[ImageContent]>,
        behavior: StreamingBehavior,
        source: InputSource,
    ) -> Result<Option<(JsString, Vec<ImageContent>)>, AgentSessionError> {
        if crate::core::slash_commands::is_slash_command_input(text) {
            self.throw_if_unqueueable_slash_command(text)?;
        }
        let streaming_behavior = self.is_streaming().then_some(behavior);
        let input = self
            .emit_extension_input(text, images, Some(source), streaming_behavior)
            .await;
        let images = images.unwrap_or_default();
        let (text, images) = match input {
            InputEventResult::Handled => return Ok(None),
            InputEventResult::Transform {
                text,
                images: transformed,
            } => (
                text,
                transformed.map_or_else(
                    || images.to_vec(),
                    pi_coding_agent_tools::core::extensions::InputImages::into_vec,
                ),
            ),
            InputEventResult::Continue => (text.clone(), images.to_vec()),
        };
        let expanded = expand_prompt_template(self.expand_skill_command(&text), &self.prompt_templates());
        Ok(Some((expanded, images)))
    }

    /// Queues a steering message while the agent is running (source `interactive`).
    pub async fn steer(
        &self,
        text: impl Into<JsString>,
        images: Option<&[ImageContent]>,
    ) -> Result<(), AgentSessionError> {
        self.steer_from(text, images, InputSource::Interactive).await
    }

    /// `steer(text, images, { source })`.
    pub async fn steer_from(
        &self,
        text: impl Into<JsString>,
        images: Option<&[ImageContent]>,
        source: InputSource,
    ) -> Result<(), AgentSessionError> {
        let Some((expanded, images)) = self
            .prepare_queued_input(&text.into(), images, StreamingBehavior::Steer, source)
            .await?
        else {
            return Ok(());
        };
        let images = images.as_slice();
        let guard = self.inner.turn_start_lock.lock().await;
        if self.is_streaming() {
            self.queue_steer(&expanded, images, Some(source));
            return Ok(());
        }
        self.validate_model_authentication()?;
        self.queue_steer(&expanded, images, Some(source));
        let start_messages = self.apply_continuation_before_agent_start().await?;
        let session = self.clone();
        let mut continuation = Box::pin(async move {
            if let Err(error) = session.run_agent_continuation(start_messages, true).await {
                eprintln!("Failed to continue idle steering: {error}");
            }
        });
        // Start the continuation before releasing and before `steer()`
        // resolves, so agent_start precedes the caller's response. Poll once here, then detach.
        let started = futures_util::poll!(continuation.as_mut());
        drop(guard);
        if started.is_pending() {
            tokio::spawn(continuation);
        }
        Ok(())
    }

    /// Queues a follow-up message delivered after the agent finishes (source `interactive`).
    pub async fn follow_up(
        &self,
        text: impl Into<JsString>,
        images: Option<&[ImageContent]>,
    ) -> Result<(), AgentSessionError> {
        self.follow_up_from(text, images, InputSource::Interactive).await
    }

    /// `followUp(text, images, { source })`.
    pub async fn follow_up_from(
        &self,
        text: impl Into<JsString>,
        images: Option<&[ImageContent]>,
        source: InputSource,
    ) -> Result<(), AgentSessionError> {
        if let Some((expanded, images)) = self
            .prepare_queued_input(&text.into(), images, StreamingBehavior::FollowUp, source)
            .await?
        {
            self.queue_follow_up(&expanded, &images, Some(source));
        }
        Ok(())
    }

    pub(super) fn throw_if_unqueueable_slash_command(&self, text: &JsString) -> Result<(), AgentSessionError> {
        let name_with_slash = slash_command_name(text);
        let command_name = name_with_slash.slice(1, name_with_slash.len());
        if self.extension_runner().get_prompt_command(&command_name).is_some() {
            return Err(AgentSessionError::new(
                JsString::from("Extension command \"/")
                    + &command_name
                    + "\" cannot be queued. Use prompt() or execute the command when not streaming.",
            ));
        }
        if !self.is_known_slash_command(text) {
            return Err(AgentSessionError::new(
                JsString::from("Unknown slash command: ") + name_with_slash,
            ));
        }
        Ok(())
    }

    pub(super) fn queue_steer(&self, text: &JsString, images: &[ImageContent], source: Option<InputSource>) {
        lock(&self.inner.steering_messages).push(QueuedMessagePreview {
            text: text.clone(),
            input_source: source,
            custom_type: None,
        });
        self.emit_queue_update();
        self.steer_agent(create_user_message(text, images, source));
        self.emit(&AgentSessionEvent::SteeringMessageQueued(SteeringMessageQueuedEvent {
            event_type: "steering_message_queued",
        }));
    }

    pub(super) fn queue_follow_up(&self, text: &JsString, images: &[ImageContent], source: Option<InputSource>) {
        lock(&self.inner.follow_up_messages).push(QueuedMessagePreview {
            text: text.clone(),
            input_source: source,
            custom_type: None,
        });
        self.emit_queue_update();
        self.inner.agent.follow_up(create_user_message(text, images, source));
    }

    /// Sends a custom message to the session.
    pub async fn send_custom_message(
        &self,
        custom_type: &JsString,
        content: CustomMessageContent,
        display: bool,
        details: Option<JsValue>,
        trigger_turn: Option<bool>,
        deliver_as: Option<StreamingBehavior>,
    ) -> Result<(), AgentSessionError> {
        let app_message = create_custom_message(
            custom_type,
            content,
            display,
            details,
            crate::utils::iso_time::now_iso_string(),
        );
        self.deliver_custom_message(app_message, trigger_turn, deliver_as, None)
            .await
    }

    /// `sendCustomMessage` delivery for a non-`nextTurn` message; `on_accepted` runs once an idle
    /// triggered turn has started.
    pub(super) async fn deliver_custom_message(
        &self,
        app_message: AgentMessage,
        trigger_turn: Option<bool>,
        deliver_as: Option<StreamingBehavior>,
        on_accepted: Option<&(dyn Fn() + Send + Sync)>,
    ) -> Result<(), AgentSessionError> {
        if self.is_streaming() && trigger_turn != Some(false) {
            self.queue_streaming_custom_message(app_message, deliver_as);
            return Ok(());
        }
        if trigger_turn == Some(true) {
            return self
                .trigger_custom_message_turn(app_message, deliver_as, on_accepted)
                .await;
        }
        if self.is_streaming() {
            // Appending now could land between an assistant tool call and its result; providers reject that order.
            lock(&self.inner.pending_custom_messages).push(app_message);
            return Ok(());
        }
        self.append_custom_message(&app_message);
        Ok(())
    }

    pub(super) fn queue_streaming_custom_message(
        &self,
        app_message: AgentMessage,
        deliver_as: Option<StreamingBehavior>,
    ) {
        if deliver_as == Some(StreamingBehavior::FollowUp) {
            self.inner.agent.follow_up(app_message);
        } else {
            self.steer_agent(app_message);
        }
    }

    pub(super) fn flush_pending_custom_messages(&self) {
        let pending = std::mem::take(&mut *lock(&self.inner.pending_custom_messages));
        for app_message in &pending {
            self.append_custom_message(app_message);
        }
    }

    /// `_flushPendingRunMessages`: custom and bash messages held back while the agent ran.
    pub(super) fn flush_pending_run_messages(&self) {
        self.flush_pending_custom_messages();
        self.flush_pending_bash_messages();
    }

    /// Queues a custom message for the next user prompt turn.
    pub fn send_custom_message_next_turn(
        &self,
        custom_type: &JsString,
        content: CustomMessageContent,
        display: bool,
        details: Option<JsValue>,
    ) {
        lock(&self.inner.pending_next_turn_messages).push(create_custom_message(
            custom_type,
            content,
            display,
            details,
            crate::utils::iso_time::now_iso_string(),
        ));
    }

    pub(super) async fn trigger_custom_message_turn(
        &self,
        message: AgentMessage,
        deliver_as: Option<StreamingBehavior>,
        on_accepted: Option<&(dyn Fn() + Send + Sync)>,
    ) -> Result<(), AgentSessionError> {
        let guard = self.inner.turn_start_lock.lock().await;
        if self.is_streaming() {
            self.queue_streaming_custom_message(message, deliver_as);
            return Ok(());
        }
        let mut messages = vec![message];
        messages.extend(self.apply_continuation_before_agent_start().await?);
        if self.is_streaming() {
            return Err(error(
                "Agent is already processing. Wait for completion before continuing.",
            ));
        }
        if let Some(on_accepted) = on_accepted {
            on_accepted();
        }
        drop(guard);
        self.run_agent_prompt(messages).await
    }

    pub(super) fn append_custom_message(&self, app_message: &AgentMessage) {
        self.inner.agent.append_message(app_message.clone());
        if let AgentMessage::Custom(object) = app_message {
            let mut manager = lock(&self.inner.session_manager);
            if let Err(error) = append_custom_agent_message(&mut manager, object) {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message().clone());
            }
        }
        self.emit(&AgentSessionEvent::Message(AgentMessageEvent {
            event: AgentEvent::MessageStart {
                message: app_message.clone(),
            },
            runtime_message_marker: None,
        }));
        self.emit(&AgentSessionEvent::Message(AgentMessageEvent {
            event: AgentEvent::MessageEnd {
                message: app_message.clone(),
            },
            runtime_message_marker: None,
        }));
    }

    /// Sends a user message to the agent. Always triggers a turn.
    pub async fn send_user_message(
        &self,
        content: UserContent,
        deliver_as: Option<StreamingBehavior>,
        expand_prompt_templates: bool,
    ) -> Result<(), AgentSessionError> {
        let (text, images) = match content {
            UserContent::Text(text) => (text, Vec::new()),
            UserContent::Blocks(blocks) => {
                let mut text_parts = Vec::new();
                let mut images = Vec::new();
                for block in blocks {
                    match block {
                        pi_ai::types::UserContentBlock::Text(text) => text_parts.push(text.text),
                        pi_ai::types::UserContentBlock::Image(image) => images.push(image),
                    }
                }
                (JsString::join(text_parts, "\n"), images)
            }
        };
        self.prompt(
            &text,
            PromptOptions {
                expand_prompt_templates: Some(expand_prompt_templates),
                images: (!images.is_empty()).then_some(images),
                streaming_behavior: deliver_as,
                source: Some(InputSource::Extension),
                preflight_result: None,
                on_user_message_prepared: None,
            },
        )
        .await
    }

    /// Clears all queued messages and returns them.
    pub fn clear_queue(&self) -> (Vec<JsString>, Vec<JsString>) {
        let steering = std::mem::take(&mut *lock(&self.inner.steering_messages));
        let follow_up = std::mem::take(&mut *lock(&self.inner.follow_up_messages));
        self.inner.agent.clear_all_queues();
        self.emit_queue_update();
        (
            steering.into_iter().map(|message| message.text).collect(),
            follow_up.into_iter().map(|message| message.text).collect(),
        )
    }

    pub fn pending_message_count(&self) -> usize {
        lock(&self.inner.steering_messages).len() + lock(&self.inner.follow_up_messages).len()
    }

    pub fn has_pending_messages(&self) -> bool {
        self.pending_message_count() > 0 || self.inner.external_user_input_reservations.load(Ordering::SeqCst) > 0
    }

    pub fn reserve_external_user_input(&self) -> ExternalUserInputReservation {
        self.abort_codex_restriction_advice();
        self.cancel_codex_restriction_validation();
        self.inner
            .external_user_input_reservations
            .fetch_add(1, Ordering::SeqCst);
        ExternalUserInputReservation {
            inner: Arc::downgrade(&self.inner),
            released: AtomicBool::new(false),
        }
    }

    pub fn get_steering_messages(&self) -> Vec<JsString> {
        lock(&self.inner.steering_messages)
            .iter()
            .map(|message| message.text.clone())
            .collect()
    }

    pub fn get_follow_up_messages(&self) -> Vec<JsString> {
        lock(&self.inner.follow_up_messages)
            .iter()
            .map(|message| message.text.clone())
            .collect()
    }

    pub fn get_queued_message_previews(&self) -> QueuedMessagePreviews {
        QueuedMessagePreviews {
            steering: lock(&self.inner.steering_messages).clone(),
            follow_up: lock(&self.inner.follow_up_messages).clone(),
        }
    }
}
