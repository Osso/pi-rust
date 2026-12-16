use super::*;

impl InteractiveMode {
    /// `setPromptActivity`.
    pub(super) fn set_prompt_activity(&self, source: PromptActivitySource, active: bool) {
        if active {
            self.interaction.prompt_activity_sources.borrow_mut().insert(source);
        } else {
            self.interaction.prompt_activity_sources.borrow_mut().remove(&source);
        }
        self.sync_working_editor_state();
    }

    pub(super) fn loader_indicator_options(&self) -> Option<pi_tui::LoaderIndicatorOptions> {
        self.interaction
            .working_indicator_options
            .borrow()
            .clone()
            .map(|options| pi_tui::LoaderIndicatorOptions {
                frames: options.frames,
                interval_ms: options.interval_ms.map(|interval| interval.max(0.0) as u64),
            })
    }

    /// `syncWorkingEditorState`.
    pub(super) fn sync_working_editor_state(&self) {
        let editor = self.editor();
        let is_mounted = self
            .editor_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &self.editor_handle.borrow()));
        let mut editor_ref = editor.borrow_mut();
        // Pass no indicator options when the editor is not working.
        crate::modes::interactive::working_editor::sync_working_editor(&mut *editor_ref, false, None);
        if !is_mounted {
            crate::modes::interactive::working_editor::clear_working_editor_position(&mut *editor_ref);
        }
    }

    /// `isViewingAgentSession`.
    pub(super) fn is_viewing_agent_session(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        store
            .get_selected_agent_id()
            .is_some_and(|agent_id| store.get_agent(&agent_id).is_some())
    }

    /// `isSelectedChildWorking`.
    pub(super) fn is_selected_child_working(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return false;
        };
        store.get_agent(&agent_id).is_some_and(|agent| {
            matches!(
                agent.lifecycle,
                AgentLifecycle::Running | AgentLifecycle::SteeringPending | AgentLifecycle::Cancelling
            )
        })
    }

    pub(super) fn now_millis(&self) -> f64 {
        (self.now_millis.borrow())()
    }

    /// `getWorkingLoaderMessage`.
    pub(super) fn get_working_loader_message(&self) -> JsString {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return self
                .interaction
                .working_message
                .borrow()
                .clone()
                .unwrap_or_else(|| self.interaction.current_working_default_message.borrow().clone());
        };
        let Some(selected_agent_id) = store.get_selected_agent_id() else {
            return self
                .interaction
                .working_message
                .borrow()
                .clone()
                .unwrap_or_else(|| self.interaction.current_working_default_message.borrow().clone());
        };
        let Some(activity) = store
            .get_agent(&selected_agent_id)
            .and_then(|agent| agent.current_activity)
        else {
            return "Working...".into();
        };
        let started_at = match &activity {
            AgentCurrentActivity::Thinking { started_at } | AgentCurrentActivity::Tool { started_at, .. } => started_at,
        };
        let started_at = pi_js_compat::date::date_parse_utf16(started_at.units());
        if started_at.is_nan() {
            return "Working...".into();
        }
        match activity {
            AgentCurrentActivity::Thinking { .. } => js_format!(
                "Thinking... {}",
                format_elapsed_duration(self.now_millis() - started_at)
            ),
            AgentCurrentActivity::Tool { tool_name, .. } => {
                self.get_tool_waiting_message(&tool_name, Some(started_at), true)
            }
        }
    }

    /// `getThinkingWorkingMessage`.
    pub(super) fn get_thinking_working_message(&self) -> JsString {
        let Some(started_at) = self.interaction.thinking_started_at.get() else {
            return JsString::from("Thinking...");
        };
        let elapsed_ms = self.now_millis() - started_at;
        let duration = if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
            JsString::from("0s")
        } else {
            (format_elapsed_duration(elapsed_ms)).into()
        };
        js_format!("Thinking... {}", duration)
    }

    /// `getToolWaitingMessage`.
    pub(super) fn get_tool_waiting_message(
        &self,
        tool_name: impl Into<JsString>,
        started_at: Option<f64>,
        show_elapsed: bool,
    ) -> JsString {
        let tool_name = tool_name.into();
        let base_message = if tool_name == "bash" {
            "Waiting for command...".into()
        } else {
            // Tool names come from model tool calls; control characters show as spaces.
            pi_js_compat::js_format!(
                "Waiting for tool: {}...",
                pi_tui::utils::blank_control_characters(&tool_name)
            )
        };
        if !show_elapsed {
            return base_message;
        }
        let Some(started_at) = started_at else {
            return base_message;
        };
        let elapsed_ms = self.now_millis() - started_at;
        if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
            return base_message;
        }
        pi_js_compat::js_format!("{} {}", base_message, format_elapsed_duration(elapsed_ms))
    }

    /// `setDefaultWorkingMessage`.
    pub(super) fn set_default_working_message(&self, message: impl Into<JsString>) {
        let message = message.into();
        *self.interaction.current_working_default_message.borrow_mut() = message.clone();
        let has_loader = self.loading_animation.borrow().is_some();
        let has_override = self.interaction.working_message.borrow().is_some();
        let is_child_view = *self.interaction.working_loader_view.borrow() == Some(WorkingLoaderView::Child);
        if has_loader
            && !has_override
            && !is_child_view
            && let Some(loader) = self.loading_animation.borrow().as_ref()
        {
            set_loader_message(loader, message);
        }
    }

    /// `setWorkingMessageForActiveTools`.
    pub(super) fn set_working_message_for_active_tools(&self) {
        let first_tool = self
            .interaction
            .executing_tool_names
            .borrow()
            .iter()
            .next()
            .map(|(tool_call_id, tool_name)| (tool_call_id.clone(), tool_name.clone()));
        let Some((tool_call_id, tool_name)) = first_tool else {
            self.set_default_working_message(self.get_thinking_working_message());
            return;
        };
        let started_at = self
            .interaction
            .executing_tool_started_at
            .borrow()
            .get(&tool_call_id)
            .copied();
        self.set_default_working_message(self.get_tool_waiting_message(&tool_name, started_at, true));
    }

    /// `updateThinkingWorkingMessage`.
    pub(super) fn update_thinking_working_message(&self) {
        if !self.interaction.executing_tool_names.borrow().is_empty() {
            return;
        }
        self.set_default_working_message(self.get_thinking_working_message());
    }

    /// `startThinkingTimer`.
    pub(super) fn start_thinking_timer(&self) {
        self.stop_thinking_timer();
        self.interaction.completed_thinking_ms.set(None);
        self.interaction.thinking_started_at.set(Some(self.now_millis()));
        self.update_thinking_working_message();
        self.interaction
            .thinking_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopThinkingTimer`.
    pub(super) fn stop_thinking_timer(&self) {
        self.interaction.thinking_timer_next.set(None);
        if let Some(started_at) = self.interaction.thinking_started_at.get() {
            self.interaction
                .completed_thinking_ms
                .set(Some(self.now_millis() - started_at));
        }
        self.interaction.thinking_started_at.set(None);
    }

    /// `startToolWaitingTimer`.
    pub(super) fn start_tool_waiting_timer(&self) {
        if self.interaction.tool_waiting_timer_next.get().is_some() {
            return;
        }
        self.interaction
            .tool_waiting_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopToolWaitingTimerIfIdle`.
    pub(super) fn stop_tool_waiting_timer_if_idle(&self) {
        if !self.interaction.executing_tool_names.borrow().is_empty()
            || self.interaction.tool_waiting_timer_next.get().is_none()
        {
            return;
        }
        self.interaction.tool_waiting_timer_next.set(None);
    }

    /// `startChildActivityTimer`.
    pub(super) fn start_child_activity_timer(&self) {
        if self.interaction.child_activity_timer_next.get().is_some() {
            return;
        }
        self.interaction
            .child_activity_timer_next
            .set(Some(self.now_millis() + MIN_VISIBLE_ELAPSED_MS));
    }

    /// `stopChildActivityTimer`.
    pub(super) fn stop_child_activity_timer(&self) {
        self.interaction.child_activity_timer_next.set(None);
    }

    /// Drives the ported `setInterval` callbacks and the retry countdown.
    pub(super) fn poll_timers(&self) {
        let now = self.now_millis();
        if let Some(next) = self.interaction.thinking_timer_next.get()
            && now >= next
        {
            self.interaction
                .thinking_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            self.update_thinking_working_message();
        }
        if let Some(next) = self.interaction.tool_waiting_timer_next.get()
            && now >= next
        {
            self.interaction
                .tool_waiting_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            self.set_working_message_for_active_tools();
        }
        if let Some(next) = self.interaction.child_activity_timer_next.get()
            && now >= next
        {
            self.interaction
                .child_activity_timer_next
                .set(Some(now + MIN_VISIBLE_ELAPSED_MS));
            if *self.interaction.working_loader_view.borrow() == Some(WorkingLoaderView::Child)
                && let Some(loader) = self.loading_animation.borrow().as_ref()
            {
                set_loader_message(loader, self.get_working_loader_message());
            }
        }
        let mut countdown = self.interaction.retry_countdown.borrow_mut().take();
        if let Some(timer) = countdown.as_mut()
            && !timer.poll(Instant::now())
        {
            *self.interaction.retry_countdown.borrow_mut() = countdown;
        }
        for loader in [
            self.loading_animation.borrow().clone(),
            self.interaction.retry_loader.borrow().clone(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(loader) = loader
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Loader>())
            {
                loader.poll(Instant::now());
            }
        }
        // The elapsed-time display for Bash execution updates every second.
        let active_bash = self.active_bash_components.borrow().clone();
        for bash in active_bash {
            if let Some(bash) = bash
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
            {
                bash.poll_timer(Instant::now());
            }
        }
        self.poll_extension_dialog_countdowns(Instant::now());
        self.poll_chat_animations(Instant::now());
    }

    pub(super) fn poll_chat_animations(&self, now: Instant) {
        // The intervals retain animations until they stop, even if chat is cleared.
        self.active_daxnuts_animations.borrow_mut().retain(|animation| {
            let mut animation = animation.borrow_mut();
            animation.poll(now);
            animation.is_running()
        });
        self.active_armin_animations.borrow_mut().retain(|animation| {
            let mut animation = animation.borrow_mut();
            animation.poll(now);
            animation.is_running()
        });
    }

    pub(super) fn next_timer_poll_delay(&self) -> Duration {
        let now = Instant::now();
        let daxnuts = self.active_daxnuts_animations.borrow();
        let armin = self.active_armin_animations.borrow();
        let daxnuts_deadlines = daxnuts
            .iter()
            .filter_map(|animation| animation.borrow().next_deadline());
        let armin_deadlines = armin.iter().filter_map(|animation| animation.borrow().next_deadline());
        daxnuts_deadlines
            .chain(armin_deadlines)
            .map(|deadline| deadline.saturating_duration_since(now))
            .fold(Duration::from_millis(PARTIAL_UPDATE_RENDER_THROTTLE_MS), Duration::min)
    }

    pub(super) fn poll_extension_dialog_countdowns(&self, now: Instant) {
        // Expiry can close a dialog (including one covered by another dialog).
        let dialogs: Vec<_> = self
            .extension_editor_dialogs
            .borrow()
            .iter()
            .map(|dialog| Rc::clone(&dialog.component))
            .collect();
        for dialog in dialogs {
            let mut dialog = dialog.borrow_mut();
            let Some(component) = dialog.as_any_mut() else {
                continue;
            };
            if let Some(selector) = component.downcast_mut::<ExtensionSelectorComponent>() {
                selector.poll_countdown(now);
            } else if let Some(input) = component.downcast_mut::<ExtensionInputComponent>() {
                input.poll_countdown(now);
            }
        }
    }

    /// `getWorkingLoaderIndicator`.
    pub(super) fn get_working_loader_indicator(
        &self,
        _view: WorkingLoaderView,
    ) -> Option<pi_tui::LoaderIndicatorOptions> {
        self.loader_indicator_options()
    }

    /// `updateWorkingLoaderIndicator`.
    pub(super) fn update_working_loader_indicator(&self) {
        if self.loading_animation.borrow().is_none() || self.interaction.working_loader_view.borrow().is_none() {
            return;
        }
        let indicator = self.get_working_loader_indicator(
            self.interaction
                .working_loader_view
                .borrow()
                .unwrap_or(WorkingLoaderView::Main),
        );
        if let Some(loader) = self.loading_animation.borrow().as_ref()
            && let Some(loader) = loader
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Loader>())
        {
            loader.set_indicator(indicator);
        }
    }

    /// `createWorkingLoader`.
    pub(super) fn create_working_loader(&self, indicator: Option<pi_tui::LoaderIndicatorOptions>) -> ComponentRef {
        let ui = Rc::clone(&self.ui);
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            ui.request_render();
        });
        component(Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            self.get_working_loader_message(),
            indicator,
        ))
    }

    /// `stopWorkingLoader`.
    pub(super) fn stop_working_loader(&self) {
        self.stop_child_activity_timer();
        let Some(loader) = self.loading_animation.borrow_mut().take() else {
            return;
        };
        stop_loader(&loader);
        *self.interaction.working_loader_view.borrow_mut() = None;
        self.status_container.borrow_mut().remove_child(&loader);
    }

    /// `stopRetryLoader`.
    pub(super) fn stop_retry_loader(&self) {
        self.stop_status_loader(&self.interaction.retry_loader);
    }

    /// Stops the compaction loader and clears its status row.
    pub(super) fn stop_auto_compaction_loader(&self) {
        self.stop_status_loader(&self.interaction.auto_compaction_loader);
    }

    pub(super) fn stop_status_loader(&self, slot: &RefCell<Option<ComponentRef>>) {
        let Some(loader) = slot.borrow_mut().take() else {
            return;
        };
        stop_loader(&loader);
        self.status_container.borrow_mut().remove_child(&loader);
    }

    /// `syncWorkingLoaderVisibility`.
    pub(super) fn sync_working_loader_visibility(&self) {
        let viewing_child = self.is_viewing_agent_session();
        let should_show = self.interaction.working_visible.get()
            && if viewing_child {
                self.is_selected_child_working()
            } else {
                self.session().is_streaming()
            };
        self.sync_working_editor_state();
        if !should_show {
            self.stop_working_loader();
            return;
        }

        let desired_view = if viewing_child {
            WorkingLoaderView::Child
        } else {
            WorkingLoaderView::Main
        };
        if self.loading_animation.borrow().is_some()
            && *self.interaction.working_loader_view.borrow() == Some(desired_view)
        {
            if let Some(loader) = self.loading_animation.borrow().as_ref() {
                set_loader_message(loader, self.get_working_loader_message());
            }
            return;
        }
        self.stop_working_loader();
        let loader = self.create_working_loader(self.get_working_loader_indicator(desired_view));
        *self.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
        *self.interaction.working_loader_view.borrow_mut() = Some(desired_view);
        self.status_container.borrow_mut().add_child(loader);
        if viewing_child {
            self.start_child_activity_timer();
        }
    }

    /// `setWorkingVisible`.
    pub(super) fn set_working_visible(&self, visible: bool) {
        self.interaction.working_visible.set(visible);
        self.sync_working_loader_visibility();
        self.ui.request_render();
    }

    /// `setWorkingIndicator`.
    pub(super) fn set_working_indicator(&self, options: Option<WorkingIndicatorOptions>) {
        *self.interaction.working_indicator_options.borrow_mut() = options;
        self.sync_working_editor_state();
        self.update_working_loader_indicator();
        self.ui.request_render();
    }

    /// Adds the muted completed-thinking line after an assistant message that had thinking.
    pub(super) fn add_completed_thinking_duration(&self, message: &AssistantMessage) {
        let elapsed_ms = self
            .interaction
            .thinking_started_at
            .get()
            .map(|started_at| self.now_millis() - started_at)
            .or_else(|| self.interaction.completed_thinking_ms.get());
        self.interaction.completed_thinking_ms.set(None);
        let Some(elapsed_ms) = elapsed_ms else {
            return;
        };
        let Some(line) = format_completed_thinking_line(message, elapsed_ms) else {
            return;
        };
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Muted, &line)),
            1,
            0,
        )));
    }
}

fn format_completed_thinking_line(message: &AssistantMessage, elapsed_ms: f64) -> Option<JsString> {
    if elapsed_ms < MIN_VISIBLE_ELAPSED_MS {
        return None;
    }
    let had_thinking = message
        .content
        .iter()
        .any(|content| matches!(content, pi_ai::types::AssistantContent::Thinking(_)));
    if !had_thinking || is_wait_agent_only(message) {
        return None;
    }
    let duration = format_elapsed_duration(elapsed_ms);
    let Some(reasoning) = message.usage.reasoning.filter(|reasoning| *reasoning > 0.0) else {
        return Some(js_format!("Thought for {}", duration));
    };
    let thinking_seconds = elapsed_ms / 1000.0;
    let rate = pi_js_compat::number::to_fixed(reasoning / thinking_seconds, 1);
    Some(js_format!("Thought for {} · {} tok/s", duration, rate))
}

fn is_wait_agent_only(message: &AssistantMessage) -> bool {
    let has_wait_agent = message
        .content
        .iter()
        .any(|content| matches!(content, pi_ai::types::AssistantContent::ToolCall(call) if call.name == "wait_agent"));
    if !has_wait_agent {
        return false;
    }
    message.content.iter().all(|content| match content {
        pi_ai::types::AssistantContent::Thinking(_) => true,
        pi_ai::types::AssistantContent::ToolCall(call) => call.name == "wait_agent",
        _ => false,
    })
}
