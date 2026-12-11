use super::*;

impl InteractiveMode {
    pub(super) fn show_user_message_selector(&self) {
        let session = self.session();
        let user_messages = session.get_user_messages_for_forking();
        if user_messages.is_empty() {
            self.show_status("No messages to fork from");
            return;
        }
        let initial_selected_id = user_messages.last().map(|message| message.entry_id.clone());
        let messages: Vec<UserMessageItem> = user_messages
            .into_iter()
            .map(|message| UserMessageItem {
                id: message.entry_id,
                text: message.text,
            })
            .collect();
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |entry_id: JsString| {
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.fork_from_entry(&entry_id).await;
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let terminal_rows = self.ui.terminal().borrow().rows();
        let selector = UserMessageSelectorComponent::new(
            messages,
            on_select,
            on_cancel,
            initial_selected_id.as_ref(),
            terminal_rows,
        );
        let focus = selector.get_message_list();
        self.show_selector_with_focus(&component(selector), focus);
    }

    /// Before a user-chosen navigation or session switch: ends the running turn while its
    /// listeners still exist, so its end events arrive (QA r139 F2), and returns queued messages
    /// to the editor. Tool-initiated transitions never come here: waiting for their own turn
    /// would never finish.
    pub(super) async fn end_running_turn_for_user_transition(&self) -> Result<(), CallbackError> {
        if !self.session().is_streaming() {
            return Ok(());
        }
        self.restore_queued_messages_to_editor(true)?;
        if let Err(error) = self.session().abort().await {
            self.show_error(error.message());
        }
        // The turn's `agent_end` may still be queued when the session is replaced, and the new
        // session ignores it, so stop the working loader here.
        self.stop_working_loader();
        Ok(())
    }

    pub(super) async fn fork_from_entry(&self, entry_id: &JsString) {
        if let Err(error) = self.end_running_turn_for_user_transition().await {
            self.show_error(&error.message);
            return;
        }
        let status = self
            .runtime
            .fork(entry_id, crate::core::agent_session_runtime::ForkPosition::Before, None)
            .await
            .and_then(|result| {
                if result.cancelled {
                    return Ok(None);
                }
                self.pending_compaction_summary_edit_id.borrow_mut().take();
                self.live_compaction_display.borrow_mut().take();
                self.editor()
                    .borrow_mut()
                    .set_text(&result.selected_text.unwrap_or_default())?;
                Ok(Some("Forked to new session"))
            });
        self.restore_editor();
        match status {
            Ok(Some(message)) => self.show_status(message),
            Ok(None) => {}
            Err(error) => self.show_error(&error.message),
        }
    }

    pub(super) fn show_tree_selector(
        &self,
        initial_selected_id: Option<JsString>,
        filter_mode: Option<TreeFilterMode>,
    ) {
        let session = self.session();
        let (tree, real_leaf_id) = {
            let manager = session.session_manager();
            (manager.get_tree(), manager.get_leaf_id().cloned())
        };
        let initial_filter_mode = filter_mode.unwrap_or_else(|| {
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_tree_filter_mode)
        });
        if tree.is_empty() {
            self.show_status("No entries in session");
            return;
        }

        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString, FilterMode)> = Rc::new(move |entry_id: JsString, selected_filter_mode| {
            let selected_filter_mode = match selected_filter_mode {
                FilterMode::Default => TreeFilterMode::Default,
                FilterMode::NoTools => TreeFilterMode::NoTools,
                FilterMode::UserOnly => TreeFilterMode::UserOnly,
                FilterMode::LabeledOnly => TreeFilterMode::LabeledOnly,
                FilterMode::All => TreeFilterMode::All,
            };
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.handle_tree_selection(entry_id, selected_filter_mode)
                        .await
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let on_label_change: crate::modes::interactive::components::tree_selector::LabelEditHandler =
            Rc::new(move |entry_id: &JsString, label: Option<&JsString>| {
                with_mode(mode_id, |mode| {
                    let appended = mode.session().session_manager().append_label_change(entry_id, label);
                    if let Err(error) = appended {
                        mode.show_error(error.message());
                    }
                    mode.ui.request_render();
                });
            });
        let selector = TreeSelectorComponent::new(
            tree,
            real_leaf_id,
            self.ui.terminal().borrow().rows() as f64,
            on_select,
            on_cancel,
            Some(on_label_change),
            crate::modes::interactive::components::tree_selector::TreeSelectorOptions {
                initial_selected_id,
                initial_filter_mode: Some(tree_filter_mode(initial_filter_mode)),
            },
        );
        self.show_selector(component(selector));
    }

    pub(super) async fn handle_tree_selection(
        &self,
        entry_id: JsString,
        initial_filter_mode: TreeFilterMode,
    ) -> Result<(), CallbackError> {
        let selected_entry = self.session().session_manager().get_entry(&entry_id).cloned();
        if let Some(entry) = selected_entry
            .as_ref()
            .and_then(SessionEntry::as_compaction)
            .map(std::borrow::Cow::into_owned)
        {
            self.restore_editor();
            if entry.provider_native.is_some() {
                self.materialize_compaction_summary_for_edit(entry, initial_filter_mode)
                    .await;
            } else {
                self.start_compaction_summary_edit(&entry, &entry.summary)?;
            }
            return Ok(());
        }
        if self.session().session_manager().get_leaf_id() == Some(&entry_id) {
            self.restore_editor();
            self.show_status("Already at this point");
            return Ok(());
        }

        self.restore_editor();
        let Some((wants_summary, custom_instructions)) = self.ask_branch_summary().await else {
            self.show_tree_selector(Some(entry_id), Some(initial_filter_mode));
            return Ok(());
        };

        self.end_running_turn_for_user_transition().await?;

        let mode_id = self.ui_id.get();
        let original_on_escape = self.default_editor.borrow().on_escape.clone();
        let summary_loader = wants_summary.then(|| self.start_branch_summary_loader(mode_id));

        let result = self
            .session()
            .navigate_tree(
                &entry_id,
                crate::core::agent_session::NavigateTreeOptions {
                    summarize: Some(wants_summary),
                    custom_instructions,
                    replace_instructions: None,
                    label: None,
                },
            )
            .await;

        match result {
            Ok(result) if result.aborted == Some(true) => {
                self.show_status("Branch summarization cancelled");
                self.show_tree_selector(Some(entry_id), Some(initial_filter_mode));
            }
            Ok(result) if result.cancelled => {
                self.show_status("Navigation cancelled");
            }
            Ok(result) => self.show_tree_navigation_result(result.editor_text)?,
            Err(error) => self.show_error(error.message()),
        }

        if let Some(loader) = summary_loader {
            stop_loader(&loader);
            self.status_container.borrow_mut().remove_child(&loader);
            self.set_prompt_activity(PromptActivitySource::BranchSummary, false);
        }
        self.default_editor.borrow_mut().on_escape = original_on_escape;
        Ok(())
    }

    pub(super) async fn ask_branch_summary(&self) -> Option<(bool, Option<JsString>)> {
        let mut wants_summary = false;
        let mut custom_instructions: Option<JsString> = None;
        if !self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_branch_summary_skip_prompt)
        {
            loop {
                let choice = self
                    .show_extension_selector(
                        &JsString::from("Summarize branch?"),
                        &[
                            JsString::from("No summary"),
                            JsString::from("Summarize"),
                            JsString::from("Summarize with custom prompt"),
                        ],
                    )
                    .await;
                let choice = choice?;
                wants_summary = choice != "No summary";
                if choice == "Summarize with custom prompt" {
                    match self
                        .show_extension_editor(&JsString::from("Custom summarization instructions"), None)
                        .await
                    {
                        Some(text) => custom_instructions = Some(text),
                        None => continue,
                    }
                }
                break;
            }
        }
        Some((wants_summary, custom_instructions))
    }

    pub(super) fn start_branch_summary_loader(&self, mode_id: usize) -> ComponentRef {
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            with_mode(mode_id, |mode| mode.session().abort_branch_summary());
        }));
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.start_summary_loader(mode_id, "Summarizing branch...", PromptActivitySource::BranchSummary)
    }

    pub(super) fn start_summary_loader(
        &self,
        mode_id: usize,
        message: &str,
        source: PromptActivitySource,
    ) -> ComponentRef {
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let interrupt_key = crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt");
        let mut loader = Loader::new(
            request_render,
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
            Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
            js_format!("{} ({} to cancel)", message, interrupt_key),
            Some(hidden_loader_indicator()),
        );
        loader.start();
        let loader = component(loader);
        self.status_container.borrow_mut().add_child(Rc::clone(&loader));
        self.set_prompt_activity(source, true);
        self.ui.request_render();
        loader
    }

    pub(super) fn start_compaction_summary_edit(
        &self,
        entry: &CompactionEntry,
        summary: &JsString,
    ) -> Result<(), CallbackError> {
        if !self.editor().borrow().get_text()?.trim().is_empty() {
            self.show_warning("Clear the editor before editing a compaction summary");
            return Ok(());
        }
        *self.pending_compaction_summary_edit_id.borrow_mut() = Some(entry.id.clone());
        self.editor().borrow_mut().set_text(summary)?;
        self.show_status("Editing compaction summary");
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn submit_pending_compaction_summary_edit(&self, summary: &JsString) -> Result<bool, CallbackError> {
        let Some(entry_id) = self.pending_compaction_summary_edit_id.borrow().clone() else {
            return Ok(false);
        };
        if let Err(error) = self.session().update_compaction_summary(&entry_id, &summary.into()) {
            self.show_error(error.message());
            return Ok(true);
        }
        *self.pending_compaction_summary_edit_id.borrow_mut() = None;
        self.add_submitted_text_to_history(summary)?;
        self.editor().borrow_mut().set_text(&JsString::from(""))?;
        self.render_edited_compaction_summary(&entry_id, summary);
        self.show_status("Compaction summary updated");
        self.ui.request_render();
        Ok(true)
    }

    pub(super) async fn materialize_compaction_summary_for_edit(
        &self,
        entry: CompactionEntry,
        initial_filter_mode: TreeFilterMode,
    ) {
        let mode_id = self.ui_id.get();
        let original_on_escape = self.default_editor.borrow().on_escape.clone();
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.session().abort_compaction_summary_materialization()
            });
        }));
        self.status_container.borrow_mut().clear();
        let loader = self.start_summary_loader(
            mode_id,
            "Loading compaction summary...",
            PromptActivitySource::SummaryMaterialization,
        );

        let outcome = match self.session().materialize_compaction_summary(&entry.id).await {
            Ok(crate::core::compaction::MaterializeCompactionSummaryResult::Summary(summary)) => Ok(summary),
            Ok(crate::core::compaction::MaterializeCompactionSummaryResult::Aborted) => {
                Err(Some(JsString::from("Compaction summary loading cancelled")))
            }
            Err(error) => Err(Some(error.message().to_owned())),
        };
        stop_loader(&loader);
        self.status_container.borrow_mut().clear();
        self.set_prompt_activity(PromptActivitySource::SummaryMaterialization, false);
        self.default_editor.borrow_mut().on_escape = original_on_escape;

        match outcome {
            Ok(summary) => self
                .start_compaction_summary_edit(&entry, &summary)
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error)),
            Err(message) => {
                if let Some(message) = message {
                    if message == "Compaction summary loading cancelled" {
                        self.show_status(&message);
                    } else {
                        self.show_error(&message);
                    }
                }
                self.show_tree_selector(Some(entry.id), Some(initial_filter_mode));
            }
        }
    }

    pub(super) async fn show_extension_selector(&self, title: &JsString, options: &[JsString]) -> Option<JsString> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Select {
            title: title.to_owned(),
            options: options.to_vec(),
            timeout: None,
            signal: None,
            respond,
        });
        receiver.await.ok().flatten()
    }

    pub(super) async fn show_extension_editor(&self, title: &JsString, prefill: Option<&JsString>) -> Option<JsString> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Editor {
            title: title.to_owned(),
            prefill: prefill.cloned(),
            respond,
        });
        receiver.await.ok().flatten()
    }

    /// The active session renames through the live session,
    /// other sessions through the control DB.
    pub(super) fn rename_session_from_selector(
        &self,
        path: &JsString,
        next_name: Option<&JsString>,
    ) -> Result<(), JsString> {
        let Some(control_db_path) = self.options.control_db_path.as_ref() else {
            return Ok(());
        };
        let session = self.session();
        let is_active = session.session_manager().get_session_file() == Some(path);
        if !is_active {
            return crate::core::session_control_db::write_session_name(control_db_path, path, next_name, None)
                .map(|_| ())
                .map_err(|error| error.message().clone());
        }
        session
            .set_session_name(next_name.filter(|name| !name.is_empty()), None)
            .map(|_| ())
            .map_err(|error| error.message().clone())
    }

    pub(super) fn show_session_selector(&self) {
        let session = self.session();
        let (cwd, session_dir, current_file) = {
            let manager = session.session_manager();
            (
                manager.get_cwd().to_owned(),
                manager.get_session_dir().to_owned(),
                manager.get_session_file().cloned(),
            )
        };
        let control_db_path = self.options.control_db_path.clone();
        let mode_id = self.ui_id.get();
        let (current_loader, all_loader, archived_loader) =
            Self::session_list_loaders(&session, &cwd, &session_dir, control_db_path.as_ref());

        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |path: JsString| {
            with_mode(mode_id, |mode| {
                mode.close_session_selector();
                tokio::task::spawn_local(async move {
                    if let Err(error) = mode.end_running_turn_for_user_transition().await {
                        mode.show_error(&error.message);
                        return;
                    }
                    if let Err(error) = mode.handle_resume_session(&path, None).await {
                        mode.show_error(&error.message);
                    }
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.close_session_selector();
                mode.ui.request_render();
            });
        });
        let on_exit: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    mode.shutdown().await;
                });
            });
        });
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let rename_session: RenameSessionFn = Rc::new(move |path: JsString, next_name: Option<JsString>| {
            let result = with_mode(mode_id, |mode| {
                mode.rename_session_from_selector(&path, next_name.as_ref())
            });
            Box::pin(async move { result.unwrap_or(Ok(())) })
        });

        let selector = Rc::new(tokio::sync::Mutex::new(SessionSelectorComponent::new(
            current_loader,
            all_loader,
            on_select,
            on_cancel,
            on_exit,
            request_render,
            crate::modes::interactive::components::session_selector::SessionSelectorOptions {
                rename_session: Some(rename_session),
                show_rename_hint: Some(true),
                keybindings: Some(self.keybindings.clone()),
                control_db_path,
                archived_sessions_loader: Some(archived_loader),
                current_session_file_path: current_file.as_ref(),
            },
        )));
        *self.active_session_selector.borrow_mut() = Some(Rc::clone(&selector));
        self.show_selector(component(SharedSessionSelector(selector)));
    }

    pub(super) fn close_session_selector(&self) {
        let selector = self.active_session_selector.borrow_mut().take();
        self.restore_editor();
        // Pending operations, including a confirmed deletion, continue after the selector closes.
        if let Some(selector) = selector {
            tokio::task::spawn_local(async move {
                selector.lock().await.run_pending_action().await;
            });
        }
    }

    pub(super) fn session_list_loaders(
        session: &AgentSession,
        cwd: &JsString,
        session_dir: &JsString,
        control_db_path: Option<&JsString>,
    ) -> (SessionListLoader, SessionListLoader, SessionListLoader) {
        let apply = Rc::new(sort_named_sessions_first);

        let current_loader: SessionListLoader = {
            let apply = Rc::clone(&apply);
            let cwd = cwd.clone();
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.cloned();
            Rc::new(move |progress: Option<ProgressCallback>| {
                let mut progress_fn =
                    progress.map(|callback| move |loaded: usize, total: usize| callback(loaded as f64, total as f64));
                let result = crate::core::session_manager::SessionManager::list(
                    &cwd,
                    Some(&session_dir),
                    progress_fn
                        .as_mut()
                        .map(|callback| callback as &mut dyn FnMut(usize, usize)),
                    control_db_path.as_ref(),
                )
                .map_err(|error| error.message().clone());
                let applied = result.map(|sessions| apply(sessions));
                Box::pin(async move { applied })
            })
        };
        let all_loader: SessionListLoader = {
            let session = session.clone();
            let apply = Rc::clone(&apply);
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.cloned();
            Rc::new(move |progress: Option<ProgressCallback>| {
                let mut progress_fn =
                    progress.map(|callback| move |loaded: usize, total: usize| callback(loaded as f64, total as f64));
                let result = session
                    .session_manager()
                    .uses_default_session_dir()
                    .and_then(|uses_default_dir| {
                        let dir = (!uses_default_dir).then(|| session_dir.clone());
                        crate::core::session_manager::SessionManager::list_all(
                            dir.as_ref(),
                            progress_fn
                                .as_mut()
                                .map(|callback| callback as &mut dyn FnMut(usize, usize)),
                            control_db_path.as_ref(),
                        )
                    })
                    .map_err(|error| error.message().clone());
                let applied = result.map(|sessions| apply(sessions));
                Box::pin(async move { applied })
            })
        };
        // Archived sessions keep recent ordering; named sessions are not promoted there.
        let archived_loader: SessionListLoader = {
            let session = session.clone();
            let session_dir = session_dir.clone();
            let control_db_path = control_db_path.cloned();
            Rc::new(move |_progress: Option<ProgressCallback>| {
                let result = session
                    .session_manager()
                    .uses_default_session_dir()
                    .and_then(|uses_default_dir| {
                        let dir = (!uses_default_dir).then(|| session_dir.clone());
                        crate::core::session_manager::SessionManager::list_archived(
                            dir.as_ref(),
                            control_db_path.as_ref(),
                        )
                    })
                    .map_err(|error| error.message().clone());
                Box::pin(async move { result })
            })
        };
        (current_loader, all_loader, archived_loader)
    }

    pub(super) async fn poll_active_session_selector(&self) {
        let Some(selector) = self.active_session_selector.borrow().clone() else {
            return;
        };
        if selector.lock().await.poll(Instant::now()) {
            self.ui.request_render();
        }
    }

    pub(super) async fn start_resumed_run_at_startup(self: &Rc<Self>) {
        let session = self.session();
        let agent_start_signal = Arc::new(tokio::sync::Notify::new());
        let signal_agent_start = Arc::clone(&agent_start_signal);
        let subscription = session.subscribe(Arc::new(move |event| {
            if matches!(event, AgentSessionEvent::Agent(AgentEvent::AgentStart)) {
                signal_agent_start.notify_one();
            }
        }));
        let mode = Rc::clone(self);
        let continuation = tokio::task::spawn_local(async move {
            if let Err(error) = mode.continue_interrupted_resumed_session().await {
                let message = match error.thrown_value() {
                    AbortReason::Error(error) | AbortReason::DomException(error) => error.message,
                    AbortReason::Value(_) => "Unknown error occurred".into(),
                };
                mode.show_error(message);
            }
        });
        // The source returns on AgentStart while the continuation promise keeps running.
        tokio::select! {
            _ = agent_start_signal.notified() => {}
            _ = continuation => {}
        }
        session.unsubscribe(subscription);
    }

    pub(super) async fn continue_interrupted_resumed_session(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let extension_requested_continuation = session.consume_resume_continuation_request();
        if !extension_requested_continuation
            && !crate::core::agent_session::should_continue_interrupted_session(&session.messages())
        {
            return Ok(());
        }
        session.continue_run().await.map_err(CallbackError::from)
    }

    pub(super) async fn handle_resume_session(
        &self,
        session_path: &JsString,
        options: Option<crate::core::extensions::types::SwitchSessionOptions>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        self.clear_session_transition_status();
        let options = options.unwrap_or_default();
        let with_session = options
            .with_session
            .map(crate::modes::extension_actions::adapt_with_session);
        let source_tool_result = options.source_tool_result;
        match self
            .switch_and_continue_resumed_session(session_path, with_session.clone(), source_tool_result.clone(), None)
            .await
        {
            Ok(result) => Ok(result),
            Err(error) => {
                self.handle_resume_rejection(session_path, with_session, source_tool_result, error)
                    .await
            }
        }
    }

    pub(super) async fn switch_and_continue_resumed_session(
        &self,
        session_path: &JsString,
        with_session: Option<crate::core::agent_session_runtime::ReplacedSessionCallback>,
        source_tool_result: Option<pi_ai::types::ToolResultMessage>,
        cwd_override: Option<JsString>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        let status = if cwd_override.is_some() {
            "Resumed session in current cwd"
        } else {
            "Resumed session"
        };
        let result = self
            .runtime
            .switch_session(
                session_path,
                crate::core::agent_session_runtime::SwitchSessionOptions {
                    cwd_override,
                    with_session,
                    project_trust_context_factory: Some(self.project_trust_context_factory()),
                    source_tool_result,
                },
            )
            .await?;
        if !result.cancelled {
            self.continue_interrupted_resumed_session().await?;
            self.show_status(status);
        }
        Ok(SessionTransitionResult {
            cancelled: result.cancelled,
        })
    }

    // A continuation can wrap a runtime rejection in AgentSessionError. Retain the original error class.
    pub(super) fn resume_error_source<E: std::error::Error + 'static>(error: &CallbackError) -> Option<&E> {
        let mut source = std::error::Error::source(error);
        while let Some(current) = source {
            if let Some(original) = current.downcast_ref::<E>() {
                return Some(original);
            }
            source = current.source();
        }
        None
    }

    pub(super) async fn handle_resume_rejection(
        &self,
        session_path: &JsString,
        with_session: Option<crate::core::agent_session_runtime::ReplacedSessionCallback>,
        source_tool_result: Option<pi_ai::types::ToolResultMessage>,
        error: CallbackError,
    ) -> Result<SessionTransitionResult, CallbackError> {
        if Self::resume_error_source::<ControlDbError>(&error)
            .is_some_and(|source| source.kind() == ControlDbErrorKind::SessionOpenElsewhere)
        {
            return Err(error);
        }
        let issue = Self::resume_error_source::<crate::core::session_cwd::MissingSessionCwdError>(&error)
            .map(|error| &error.issue);
        let Some(issue) = issue else {
            self.handle_fatal_runtime_error(&JsString::from("Failed to resume session"), error);
        };
        let confirmed = self
            .show_extension_confirm(
                &JsString::from("Session cwd not found"),
                &crate::core::session_cwd::format_missing_session_cwd_prompt(issue),
            )
            .await;
        if !confirmed || issue.fallback_cwd.is_empty() {
            self.show_status("Resume cancelled");
            return Ok(SessionTransitionResult { cancelled: true });
        }
        // The retry is inside the catch, so neither switch nor continuation errors are caught again.
        self.switch_and_continue_resumed_session(
            session_path,
            with_session,
            source_tool_result,
            Some(issue.fallback_cwd.clone()),
        )
        .await
    }
}
