use super::*;

impl InteractiveMode {
    /// `renderSelectedAgentView`.
    pub(super) fn build_selected_agent_footer_override(&self) -> Result<Option<FooterSessionOverride>, CallbackError> {
        let Some(session_manager) = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.session_manager.clone())
        else {
            return Ok(None);
        };
        let agent_id = self
            .child_view
            .borrow()
            .as_ref()
            .map(|view| view.agent_id.clone())
            .unwrap_or_default();
        let manager = session_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session_context = manager.build_session_context();
        let persisted_settings = manager.read_persisted_session_settings()?;
        let selected_agent = self
            .multi_agent_store
            .as_ref()
            .and_then(|store| store.get_agent(&agent_id));
        let thinking_level = persisted_settings
            .as_ref()
            .and_then(|settings| settings.thinking_level.clone())
            .or_else(|| {
                selected_agent
                    .as_ref()
                    .and_then(|agent| agent.model.as_ref())
                    .and_then(|model| model.thinking_level.clone().map(JsString::from))
            })
            .unwrap_or_else(|| session_context.thinking_level.clone());
        let selected_model = persisted_settings
            .and_then(|settings| settings.model)
            .or_else(|| {
                selected_agent
                    .as_ref()
                    .and_then(|agent| agent.model.as_ref())
                    .map(|model| crate::core::session_manager::PersistedSessionModel {
                        provider: model.provider_id.as_str().into(),
                        model_id: model.model_id.as_str().into(),
                    })
            })
            .or_else(|| {
                session_context
                    .model
                    .as_ref()
                    .map(|model| crate::core::session_manager::PersistedSessionModel {
                        provider: model.provider.clone(),
                        model_id: model.model_id.clone(),
                    })
            });
        let model =
            selected_model.and_then(|model| self.session().model_registry().find(&model.provider, &model.model_id));
        let context_window = model.as_ref().map_or(0.0, |model| model.context_window);
        let branch_entries = manager.get_branch(None);
        let tokens =
            crate::core::agent_session::estimate_branch_context_tokens(&branch_entries, &session_context.messages);
        let context_usage = (context_window > 0.0).then(|| ContextUsage {
            tokens: Some(tokens),
            context_window,
            percent: Some(tokens / context_window * 100.0),
        });
        Ok(Some(FooterSessionOverride {
            cwd: manager.get_cwd().to_owned(),
            session_manager: Some(crate::core::readonly_session_manager::create_readonly_session_manager(
                Arc::clone(&session_manager),
            )),
            model,
            thinking_level,
            context_usage,
        }))
    }

    pub(super) fn refresh_selected_agent_footer_override(&self) -> Result<(), CallbackError> {
        if self.child_view.borrow().is_none() {
            return Ok(());
        }
        if let Some(footer_override) = self.build_selected_agent_footer_override()? {
            self.footer.borrow_mut().set_session_override(footer_override.clone());
            self.footer_data_provider.set_session_override(footer_override);
        }
        Ok(())
    }

    pub(super) fn render_selected_agent_view(&self) -> Result<bool, CallbackError> {
        let Some(footer_override) = self.build_selected_agent_footer_override()? else {
            return Ok(false);
        };
        let manager_handle = footer_override
            .session_manager
            .as_ref()
            .expect("child footer has manager");
        let entries = manager_handle.build_context_entries();
        let source_cwd = manager_handle.get_cwd();
        self.footer.borrow_mut().set_session_override(footer_override.clone());
        self.footer_data_provider.set_session_override(footer_override);
        self.chat_container.borrow_mut().clear();
        self.render_session_entries_with_cwd(&entries, Some(&source_cwd), false);
        self.apply_finished_child_tool_calls();
        Ok(true)
    }

    pub(super) fn apply_finished_child_tool_calls(&self) {
        let finished_tool_calls = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.live_session.as_ref())
            .map(|session| session.finished_tool_calls())
            .unwrap_or_default();
        for event in finished_tool_calls {
            self.show_child_tool_completion(&event);
        }
    }

    pub(super) fn show_child_tool_completion(&self, event: &AgentSessionEvent) {
        let Some(AgentEvent::ToolExecutionEnd {
            tool_call_id,
            result,
            is_error,
            started_at,
            finished_at,
            ..
        }) = agent_event(event)
        else {
            return;
        };
        let tool_call_id = JsString::from(tool_call_id.clone());
        let tool = self.pending_tools.borrow_mut().shift_remove(&tool_call_id);
        let Some(tool) = tool else {
            return;
        };
        {
            let mut tool = tool.borrow_mut();
            tool.mark_execution_started(*started_at, ToolExecutionStartOptions::default());
            tool.update_result(
                ToolExecutionResult {
                    content: result.content.clone(),
                    details: result.details.clone(),
                    is_error: *is_error,
                },
                false,
                Some(*finished_at),
            );
        }
        self.ui.request_render();
    }

    /// `findReadableAgentLogPath`.
    pub(super) fn find_readable_agent_log_path(agent: &AgentSnapshot) -> Option<JsString> {
        let known_output = find_readable_agent_file_path(agent, &JsString::from("Pyrun output"))
            .or_else(|| find_readable_agent_file_path(agent, &JsString::from("Bash output")));
        if known_output.is_some() {
            return known_output;
        }
        agent
            .result
            .as_ref()
            .and_then(|result| result.file_refs.as_ref())
            .and_then(|file_refs| {
                file_refs
                    .iter()
                    .find(|file_ref| {
                        file_ref.label.as_ref() != Some(&JsString::from("Pyrun script")) && exists_sync(&file_ref.path)
                    })
                    .map(|file_ref| file_ref.path.clone())
            })
    }

    /// `readAgentLogPreview`.
    pub(super) fn read_agent_log_preview(log_path: &JsString) -> JsString {
        Self::read_agent_log_preview_unchecked(log_path).unwrap_or_else(|error| {
            js_format!(
                "Unable to read log: {}",
                crate::core::tools::node_fs::node_read_error(&error, log_path)
            )
        })
    }

    /// `readAgentLogPreviewUnchecked`.
    pub(super) fn read_agent_log_preview_unchecked(log_path: &JsString) -> std::io::Result<JsString> {
        let log_size = std::fs::metadata(encode_node_utf8(log_path))?.len() as usize;
        if log_size <= MAX_AGENT_LOG_VIEW_BYTES {
            // readFileSync(logPath, "utf8")
            let bytes = std::fs::read(encode_node_utf8(log_path))?;
            return Ok(JsString::from(String::from_utf8_lossy(&bytes).as_ref()));
        }
        let start_offset = log_size - MAX_AGENT_LOG_VIEW_BYTES;
        let bytes = std::fs::read(encode_node_utf8(log_path))?;
        let tail = String::from_utf8_lossy(&bytes[start_offset..]);
        Ok(js_format!(
            "[Showing last {} bytes]\n{}",
            MAX_AGENT_LOG_VIEW_BYTES,
            JsString::from(tail.as_ref())
        ))
    }

    /// `renderLiveAgentPlaceholder`.
    pub(super) fn render_live_agent_placeholder(&self, agent: &AgentSnapshot, transcript_path: Option<&JsString>) {
        let footer_override = FooterSessionOverride {
            cwd: agent.cwd.clone(),
            session_manager: None,
            model: None,
            thinking_level: "off".into(),
            context_usage: None,
        };
        self.footer.borrow_mut().set_session_override(footer_override.clone());
        self.footer_data_provider.set_session_override(footer_override);
        if let Some(path) = transcript_path {
            self.watch_selected_agent_transcript(path);
        }
        let transcript_status = transcript_path.map_or_else(
            || JsString::from("Transcript file has not been assigned yet."),
            |path| js_format!("Transcript file has not been written yet: {}", path),
        );
        let script_path = find_readable_agent_file_path(agent, &JsString::from("Pyrun script"));
        let log_path = Self::find_readable_agent_log_path(agent);
        let chat = Rc::clone(&self.chat_container);
        chat.borrow_mut().clear();
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| {
                theme.bold(theme.fg(
                    ThemeColor::Accent,
                    &js_format!("Viewing live agent: {}", agent.display_name),
                ))
            }),
            1,
            0,
        )));
        chat.borrow_mut().add_child(component(Spacer::new(1)));
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| {
                theme.fg(
                    ThemeColor::Dim,
                    &js_format!("{} {}", agent.id, lifecycle_name(agent.lifecycle)),
                )
            }),
            1,
            0,
        )));
        chat.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Dim, &transcript_status)),
            1,
            0,
        )));
        if let Some(script_path) = script_path {
            chat.borrow_mut().add_child(component(Spacer::new(1)));
            chat.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Script: {}", script_path))),
                1,
                0,
            )));
            chat.borrow_mut()
                .add_child(component(Text::new(Self::read_agent_log_preview(&script_path), 1, 0)));
        }
        if let Some(log_path) = log_path {
            chat.borrow_mut().add_child(component(Spacer::new(1)));
            chat.borrow_mut().add_child(component(Text::new(
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("Log: {}", log_path))),
                1,
                0,
            )));
            chat.borrow_mut()
                .add_child(component(Text::new(Self::read_agent_log_preview(&log_path), 1, 0)));
        }
    }
}
