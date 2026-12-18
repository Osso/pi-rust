use super::*;

impl InteractiveMode {
    pub(super) fn get_user_message_text(message: &AgentMessage) -> JsString {
        let AgentMessage::User(user) = message else {
            return JsString::default();
        };
        match &user.content {
            pi_ai::types::UserContent::Text(text) => text.clone(),
            pi_ai::types::UserContent::Blocks(blocks) => JsString::join(
                blocks.iter().filter_map(|block| match block {
                    pi_ai::types::UserContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                }),
                "",
            ),
        }
    }

    pub(super) fn user_message_has_images(message: &AgentMessage) -> bool {
        matches!(
            message,
            AgentMessage::User(pi_ai::types::UserMessage {
                content: pi_ai::types::UserContent::Blocks(blocks),
                ..
            }) if blocks.iter().any(|block| matches!(block, pi_ai::types::UserContentBlock::Image(_)))
        )
    }

    pub(super) fn mermaid_mode_source(&self) -> Rc<dyn Fn() -> crate::core::settings_manager::MermaidRenderingMode> {
        let session = self.session();
        Rc::new(move || session.settings_manager().get_mermaid_rendering_mode())
    }

    pub(super) fn user_message_component(&self, text: JsString) -> UserMessageComponent {
        let mut message = UserMessageComponent::new(text, Some(self.markdown_theme()), self.output_pad());
        message.set_mermaid_mode_source(self.mermaid_mode_source());
        message
    }

    pub(super) fn add_message_to_chat(&self, message: &AgentMessage, populate_history: bool) {
        let coordination = crate::core::coordination_visibility::is_coordination_message(message);
        let previous_child_count = self.chat_container.borrow().children().len();
        match message {
            AgentMessage::User(user) => {
                let message_text = Self::get_user_message_text(message);
                if message_text.is_empty() {
                    return;
                }
                let text = crate::core::coordination_visibility::compact_coordination_text(&message_text, coordination);
                let is_skill_block = self.render_user_chat_components(&text);
                if populate_history
                    && user.input_source != Some(pi_ai::types::InputSource::Extension)
                    && !is_skill_block
                {
                    self.add_rendered_message_to_editor_history(&text)
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.message));
                }
            }
            AgentMessage::Assistant(assistant) => {
                let mut component_value = AssistantMessageComponent::new(
                    Some((**assistant).clone()),
                    self.interaction.hide_thinking_block.get(),
                    Some(self.markdown_theme()),
                    Some(self.interaction.hidden_thinking_label.borrow().clone()),
                    self.output_pad(),
                );
                component_value.set_mermaid_mode_source(self.mermaid_mode_source());
                self.chat_container.borrow_mut().add_child(component(component_value));
            }
            AgentMessage::ToolResult(_) => {}
            AgentMessage::Custom(object) => self.add_custom_message_to_chat(object),
        }
        if coordination {
            self.wrap_coordination_components(previous_child_count);
        }
    }

    fn render_user_chat_components(&self, text: &JsString) -> bool {
        if !self.chat_container.borrow().children().is_empty() {
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        let skill_block = crate::parse_skill_block(text);
        let is_skill_block = skill_block.is_some();
        if let Some(skill_block) = skill_block {
            let user_message = skill_block.user_message.clone();
            let mut skill = SkillInvocationMessageComponent::new(skill_block, self.markdown_theme());
            skill.set_expanded(self.tool_output_expanded.get());
            self.chat_container.borrow_mut().add_child(component(skill));
            if let Some(user_message) = user_message {
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                self.chat_container
                    .borrow_mut()
                    .add_child(component(self.user_message_component(user_message)));
            }
        } else {
            self.chat_container
                .borrow_mut()
                .add_child(component(self.user_message_component(text.clone())));
        }
        is_skill_block
    }

    fn wrap_coordination_components(&self, previous_child_count: usize) {
        if self.chat_container.borrow().children().len() > previous_child_count {
            use crate::modes::interactive::components::coordination_message::CoordinationMessageComponent;
            let mut chat = self.chat_container.borrow_mut();
            let mut retained = chat.children().to_vec();
            let components = retained.split_off(previous_child_count);
            let session = self.session();
            let hidden = Rc::new(move || session.settings_manager().get_hide_coordination_messages());
            chat.set_children(retained);
            chat.add_child(component(CoordinationMessageComponent::new(components, hidden)));
        }
    }

    /// `renderPreparedUserMessage`: render the user bubble at submit time and
    /// remember its components so `message_start` can reuse them.
    pub(super) fn render_prepared_user_message(&self, message: &AgentMessage) {
        if message.role() != "user" || self.is_viewing_agent_session() {
            return;
        }
        let previous_child_count = self.chat_container.borrow().children().len();
        self.add_message_to_chat(message, false);
        let components: Vec<ComponentRef> = self
            .chat_container
            .borrow()
            .children()
            .iter()
            .skip(previous_child_count)
            .cloned()
            .collect();
        if components.is_empty() {
            return;
        }
        Self::set_user_messages_in_transit(&components, true);
        self.provisional_user_messages
            .borrow_mut()
            .push((message.clone(), components));
        self.ui.request_render();
    }

    /// `consumePreparedUserMessage`: reuse the provisional components when they
    /// are still mounted in the chat.
    pub(super) fn consume_prepared_user_message(&self, message: &AgentMessage) -> bool {
        let index = self
            .provisional_user_messages
            .borrow()
            .iter()
            .position(|(prepared, _)| prepared == message);
        let Some(index) = index else {
            return false;
        };
        let (_, components) = self.provisional_user_messages.borrow_mut().remove(index);
        let children = self.chat_container.borrow().children().to_vec();
        let remain = !components.is_empty()
            && components
                .iter()
                .all(|component| children.iter().any(|child| Rc::ptr_eq(child, component)));
        if remain {
            Self::set_user_messages_in_transit(&components, false);
            return true;
        }
        self.remove_components_from_chat(&components);
        false
    }

    pub(super) fn set_user_messages_in_transit(components: &[ComponentRef], in_transit: bool) {
        use crate::modes::interactive::components::coordination_message::CoordinationMessageComponent;
        for component in components {
            let mut component = component.borrow_mut();
            let Some(component) = component.as_any_mut() else {
                continue;
            };
            if let Some(user) = component.downcast_mut::<UserMessageComponent>() {
                user.set_in_transit(in_transit);
            } else if let Some(coordination) = component.downcast_mut::<CoordinationMessageComponent>() {
                coordination.set_in_transit(in_transit);
            }
        }
    }

    pub(super) fn discard_prepared_user_message(&self, message: &AgentMessage) {
        let index = self
            .provisional_user_messages
            .borrow()
            .iter()
            .position(|(prepared, _)| prepared == message);
        if let Some(index) = index {
            let (_, components) = self.provisional_user_messages.borrow_mut().remove(index);
            self.remove_components_from_chat(&components);
        }
    }

    /// `removeProvisionalUserMessages`.
    pub(super) fn remove_provisional_user_messages(&self) -> bool {
        let entries = std::mem::take(&mut *self.provisional_user_messages.borrow_mut());
        let mut removed = false;
        for (_, components) in entries {
            removed = self.remove_components_from_chat(&components) || removed;
        }
        removed
    }

    /// `removeComponentsFromChat`.
    pub(super) fn remove_components_from_chat(&self, components: &[ComponentRef]) -> bool {
        let mut chat = self.chat_container.borrow_mut();
        let mut removed = false;
        for component in components {
            while chat.children().iter().any(|child| Rc::ptr_eq(child, component)) {
                chat.remove_child(component);
                removed = true;
            }
        }
        removed
    }

    pub(super) fn add_custom_message_to_chat(&self, object: &JsObject) {
        let role = object
            .get("role")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        match role {
            role if role == "bashExecution" => {
                let command = json_string(object, &JsString::from("command"));
                let output = json_string(object, &JsString::from("output"));
                let exit_code = object.get("exitCode").and_then(JsValue::as_f64);
                let cancelled = object.get("cancelled").and_then(JsValue::as_bool).unwrap_or(false);
                let truncated = object.get("truncated").and_then(JsValue::as_bool).unwrap_or(false);
                let full_output_path = object.get("fullOutputPath").and_then(JsValue::as_string).cloned();
                let exclude_from_context = object
                    .get("excludeFromContext")
                    .and_then(JsValue::as_bool)
                    .unwrap_or(false);
                let mut component_value = BashExecutionComponent::new(
                    command,
                    Rc::new({
                        let ui = Rc::clone(&self.ui);
                        move || ui.request_render()
                    }),
                    exclude_from_context,
                    BashExecutionOptions {
                        show_elapsed: Some(false),
                    },
                );
                if !output.is_empty() {
                    component_value.append_output(&output);
                }
                component_value.set_complete(
                    exit_code,
                    cancelled,
                    truncated.then(|| crate::core::tools::truncate::TruncationResult {
                        content: JsString::default(),
                        truncated: true,
                        truncated_by: None,
                        total_lines: 0,
                        total_bytes: 0,
                        output_lines: 0,
                        output_bytes: 0,
                        last_line_partial: false,
                        first_line_exceeds_limit: false,
                        max_lines: 0 as f64,
                        max_bytes: 0 as f64,
                    }),
                    full_output_path,
                );
                component_value.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(component_value));
            }
            role if role == "compactionSummary" => {
                let message = js_json::from_value::<crate::core::messages::CompactionSummaryMessage>(&JsValue::Object(
                    object.clone(),
                ))
                .unwrap_or_else(|error| throw_uncaught(ERROR, error.to_string()));
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                let mut summary = CompactionSummaryMessageComponent::new(message, Some(self.markdown_theme()));
                summary.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(summary));
            }
            role if role == "branchSummary" => {
                let message = crate::core::messages::BranchSummaryMessage {
                    role: pi_agent_core::harness::messages::BranchSummaryRole::BranchSummary,
                    summary: json_string(object, &JsString::from("summary")),
                    from_id: json_string(object, &JsString::from("fromId")),
                    timestamp: object.get("timestamp").and_then(JsValue::as_f64).unwrap_or_default(),
                };
                self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
                let mut summary = BranchSummaryMessageComponent::new(message, Some(self.markdown_theme()));
                summary.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(summary));
            }
            role if role == "custom" => {
                if object.get("display").and_then(JsValue::as_bool) != Some(true) {
                    return;
                }
                let message: crate::core::extensions::types::CustomMessageValue =
                    js_json::from_value(&JsValue::Object(object.clone()))
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.to_string()));
                let renderer = self
                    .session()
                    .extension_runner()
                    .get_message_renderer(&message.custom_type);
                let mut custom = CustomMessageComponent::new(message, renderer, Some(self.markdown_theme()));
                custom.set_expanded(self.tool_output_expanded.get());
                self.chat_container.borrow_mut().add_child(component(custom));
            }
            _ => {}
        }
    }

    pub(super) fn render_initial_messages(&self) {
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        let entries = self.session().session_manager().build_context_entries();
        self.render_session_entries_with_cwd(&entries, None, true);
        self.render_project_trust_warning_if_needed();
        let all_entries = self.session().session_manager().get_entries();
        let compaction_count = all_entries
            .iter()
            .filter(|entry| matches!(entry.known().as_deref(), Some(KnownSessionEntry::Compaction(_))))
            .count();
        if compaction_count > 0 {
            let times = if compaction_count == 1 {
                JsString::from("1 time")
            } else {
                js_format!("{} times", compaction_count)
            };
            self.show_status(&js_format!("Session compacted {}", times));
        }
    }

    /// `renderProjectTrustWarningIfNeeded`.
    pub(super) fn render_project_trust_warning_if_needed(&self) {
        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::is_project_trusted)
            || !crate::core::trust_manager::has_trust_requiring_project_resources(&self.cwd())
                .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()))
        {
            return;
        }
        if !self.chat_container.borrow().children().is_empty() {
            self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        }
        let message = js_format!(
            "This project is not trusted. Project {} resources and packages are ignored. Use /trust to save a trust decision, then restart pi.",
            crate::config::config_dir_name()
        );
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Warning, &message)),
            1,
            0,
        )));
    }

    /// `renderSessionEntries`: custom entries render through their registered
    /// renderer; every other entry yields its context messages.
    pub fn render_session_entries(&self, entries: &[SessionEntry]) {
        self.render_session_entries_with_cwd(entries, None, false);
    }

    /// `renderSessionEntries` with `sourceCwd` and `populateHistory` (user
    /// messages are added to the editor history; only the initial render sets it).
    pub(super) fn render_session_entries_with_cwd(
        &self,
        entries: &[SessionEntry],
        source_cwd: Option<&JsString>,
        populate_history: bool,
    ) {
        let live_pending_tools = std::mem::take(&mut *self.pending_tools.borrow_mut());
        let session_id = self.session().session_manager().get_session_id().to_owned();
        let mut duplicate_turn_assistant_messages = self.interaction.duplicate_turn_assistant_messages.borrow().clone();
        let tool_cwd = source_cwd.cloned().unwrap_or_else(|| self.cwd());
        let mut rendered_pending_tools = PendingToolComponents::new();
        let mut cache_drop = CacheDropTracker::default();
        for entry in entries {
            if matches!(entry.known().as_deref(), Some(KnownSessionEntry::Compaction(_))) {
                cache_drop.begin_compaction(super::cache_drop::session_entry_timestamp_ms(entry));
            }
            if let Some(KnownSessionEntry::Custom(custom)) = entry.known().as_deref() {
                self.add_custom_entry_to_chat(custom);
                continue;
            }
            for message in crate::core::session_manager::session_entry_to_context_messages(entry) {
                if Self::take_marked_duplicate_turn_assistant(
                    &message,
                    &session_id,
                    &mut duplicate_turn_assistant_messages,
                ) {
                    continue;
                }
                self.render_session_message(
                    &message,
                    &mut rendered_pending_tools,
                    &live_pending_tools,
                    &tool_cwd,
                    populate_history,
                    &mut cache_drop,
                );
            }
        }
        for (tool_call_id, tool) in rendered_pending_tools {
            if let Some(started_at) = self.get_pending_tool_started_at(&tool_call_id) {
                tool.borrow_mut().mark_execution_started(
                    started_at,
                    ToolExecutionStartOptions {
                        show_live_elapsed: true,
                    },
                );
            }
            self.pending_tools.borrow_mut().insert(tool_call_id, tool);
        }
        self.ui.request_render();
    }

    pub(super) fn take_marked_duplicate_turn_assistant(
        message: &AgentMessage,
        session_id: &JsString,
        marked_messages: &mut Vec<(JsString, pi_ai::types::AssistantMessage)>,
    ) -> bool {
        let AgentMessage::Assistant(assistant) = message else {
            return false;
        };
        let Some(index) = marked_messages.iter().position(|(marked_session_id, duplicate)| {
            marked_session_id == session_id && duplicate == assistant.as_ref()
        }) else {
            return false;
        };
        marked_messages.remove(index);
        true
    }

    /// `renderSessionItems` message branch.
    pub(super) fn render_session_message(
        &self,
        message: &AgentMessage,
        rendered_pending_tools: &mut PendingToolComponents,
        live_pending_tools: &PendingToolComponents,
        tool_cwd: &JsString,
        populate_history: bool,
        cache_drop: &mut CacheDropTracker,
    ) {
        match message {
            AgentMessage::Assistant(assistant) => {
                let warning = cache_drop.observe(assistant);
                self.add_message_to_chat(message, false);
                if let Some(warning) = warning {
                    self.add_cache_drop_warning(&warning);
                }
                self.render_assistant_tool_calls(assistant, rendered_pending_tools, live_pending_tools, tool_cwd);
            }
            AgentMessage::ToolResult(result) => {
                let Some(tool) = rendered_pending_tools.shift_remove(&result.tool_call_id) else {
                    return;
                };
                let timing = self
                    .interaction
                    .completed_tool_timings
                    .borrow()
                    .get(&result.tool_call_id)
                    .copied();
                let mut tool = tool.borrow_mut();
                if let Some((started_at, _)) = timing {
                    tool.mark_execution_started(started_at, ToolExecutionStartOptions::default());
                }
                tool.update_result(
                    ToolExecutionResult {
                        content: result.content.clone(),
                        details: result.details.clone(),
                        is_error: result.is_error,
                    },
                    false,
                    Some(timing.map_or(result.timestamp, |(_, finished_at)| finished_at)),
                );
            }
            _ => self.add_message_to_chat(message, populate_history),
        }
    }

    pub(super) fn add_cache_drop_warning(&self, warning: &JsString) {
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Warning, warning)),
            1,
            0,
        )));
    }

    fn render_assistant_tool_calls(
        &self,
        assistant: &pi_ai::types::AssistantMessage,
        rendered_pending_tools: &mut PendingToolComponents,
        live_pending_tools: &PendingToolComponents,
        tool_cwd: &JsString,
    ) {
        for content in &assistant.content {
            let pi_ai::types::AssistantContent::ToolCall(call) = content else {
                continue;
            };
            let tool_call_id: JsString = call.id.clone().into();
            let tool = live_pending_tools.get(&tool_call_id).cloned().unwrap_or_else(|| {
                self.create_tool_component(&call.name, &call.id, JsValue::Object(call.arguments.clone()), tool_cwd)
            });
            tool.borrow_mut().set_expanded(self.tool_output_expanded.get());
            self.chat_container.borrow_mut().add_child(tool.clone());
            if matches!(
                assistant.stop_reason,
                pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error
            ) {
                self.mark_rendered_tool_error(&tool, assistant);
            } else {
                rendered_pending_tools.insert(tool_call_id, tool);
            }
        }
    }

    fn mark_rendered_tool_error(
        &self,
        tool: &Rc<RefCell<ToolExecutionComponent>>,
        assistant: &pi_ai::types::AssistantMessage,
    ) {
        let error_message = if assistant.stop_reason == pi_ai::types::StopReason::Aborted {
            format_aborted_message(self.session().retry_attempt())
        } else {
            assistant
                .error_message
                .clone()
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| JsString::from("Error"))
        };
        tool.borrow_mut().update_result(
            ToolExecutionResult {
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    error_message,
                ))],
                details: None,
                is_error: true,
            },
            false,
            Some(assistant.timestamp),
        );
    }

    /// `getPendingToolStartedAt`.
    pub(super) fn get_pending_tool_started_at(&self, tool_call_id: impl Into<JsString>) -> Option<f64> {
        let tool_call_id = tool_call_id.into();
        let Some(store) = self.multi_agent_store.as_ref() else {
            return self
                .interaction
                .executing_tool_started_at
                .borrow()
                .get(&tool_call_id)
                .copied();
        };
        let Some(selected_agent_id) = store.get_selected_agent_id() else {
            return self
                .interaction
                .executing_tool_started_at
                .borrow()
                .get(&tool_call_id)
                .copied();
        };
        let activity = store.get_agent(&selected_agent_id)?.current_activity?;
        match activity {
            crate::core::multi_agent_store::AgentCurrentActivity::Tool {
                started_at,
                tool_call_id: activity_tool_call_id,
                ..
            } if activity_tool_call_id == tool_call_id => {
                let started_at = pi_js_compat::date::date_parse_utf16(started_at.units());
                (!started_at.is_nan()).then_some(started_at)
            }
            _ => None,
        }
    }

    /// `addCustomEntryToChat`.
    pub(super) fn add_custom_entry_to_chat(&self, entry: &crate::core::session_manager::CustomEntry) -> bool {
        let Some(renderer) = self.session().extension_runner().get_entry_renderer(&entry.custom_type) else {
            return false;
        };
        let component_slot = Rc::new(RefCell::new(None::<std::rc::Weak<RefCell<dyn Component>>>));
        let request_slot = Rc::clone(&component_slot);
        let chat = Rc::downgrade(&self.chat_container);
        let mut component_value = CustomEntryComponent::new(
            entry.clone(),
            renderer,
            crate::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
                session_id: self.session().session_manager().get_session_id().to_owned(),
                request_render: Rc::new(move || {
                    let Some(child) = request_slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) else {
                        return Ok(false);
                    };
                    let Some(chat) = chat.upgrade() else {
                        return Ok(false);
                    };
                    chat.borrow_mut().request_child_render(&child)
                }),
            },
        );
        component_value.set_expanded(self.tool_output_expanded.get());
        if !component_value.has_content() {
            component_value.dispose();
            return false;
        }
        let component_ref = component(component_value);
        *component_slot.borrow_mut() = Some(Rc::downgrade(&component_ref));
        self.chat_container
            .borrow_mut()
            .track_scoped_child(Rc::clone(&component_ref));
        if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref() {
            let mut chat = self.chat_container.borrow_mut();
            if let Some(index) = chat.children().iter().position(|child| Rc::ptr_eq(child, streaming)) {
                chat.insert_child(index, component_ref);
                return true;
            }
        }
        self.chat_container.borrow_mut().add_child(component_ref);
        true
    }
}
