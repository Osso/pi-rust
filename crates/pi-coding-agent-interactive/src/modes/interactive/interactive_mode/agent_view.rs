use super::*;

impl InteractiveMode {
    /// `selectAgentView`.
    pub(super) fn select_agent_view(&self, agent_id: &JsString) -> Result<bool, CallbackError> {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        if agent_id == "main" {
            store.clear_selected_agent_view();
            self.clear_child_agent_view();
            self.loaded_resources_container.borrow_mut().clear();
            self.show_loaded_resources(false, true)?;
            self.chat_container.borrow_mut().clear();
            self.render_initial_messages();
            self.sync_working_loader_visibility();
            self.update_selected_agent_selection_widgets();
            return Ok(true);
        }
        let Some(selected) = store.get_agent(agent_id) else {
            return Ok(false);
        };
        let previous = store.get_selected_agent_id();
        if !matches!(
            store.select_agent_view_with_status(agent_id),
            crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
        ) {
            return Ok(false);
        }
        if !self.open_child_agent_view(&selected)? {
            self.restore_previous_agent_selection(previous.as_ref());
            return Ok(false);
        }
        self.loaded_resources_container.borrow_mut().clear();
        self.sync_working_loader_visibility();
        self.update_selected_agent_selection_widgets();
        Ok(true)
    }

    /// `selectAgentSlot`.
    pub(super) fn select_agent_slot(&self, slot_index: i64) -> Result<bool, CallbackError> {
        if slot_index == 0 {
            return self.select_agent_view(&"main".into());
        }
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let previous_selected_agent_id = store.get_selected_agent_id();
        match store.select_active_agent_slot_target_with_status(slot_index) {
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::NotFound { .. } => Ok(false),
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::Inactive { agent } => {
                self.show_inactive_agent_selection_status(&agent);
                Ok(true)
            }
            crate::core::multi_agent_store::ActiveAgentTargetSelectionResult::Ok(agent) => {
                if !self.open_child_agent_view(&agent)? {
                    self.restore_previous_agent_selection(previous_selected_agent_id.as_ref());
                    return Ok(false);
                }
                self.loaded_resources_container.borrow_mut().clear();
                self.sync_working_loader_visibility();
                self.update_selected_agent_selection_widgets();
                Ok(true)
            }
        }
    }

    /// `showInactiveAgentSelectionStatus`.
    pub(super) fn show_inactive_agent_selection_status(&self, agent: &AgentSnapshot) {
        self.show_status(crate::core::multi_agent_store::format_inactive_agent_selection_message(
            agent,
        ));
    }

    /// `registerAgentSlotKeyHandlers`.
    pub(super) fn register_agent_slot_key_handlers(self: &Rc<Self>) {
        for (keybinding, slot_index) in AGENT_SLOT_KEYBINDINGS {
            self.default_editor.borrow_mut().on_action(
                keybinding,
                Self::editor_action(self, move |mode| {
                    mode.select_agent_slot(slot_index)
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
                }),
            );
        }
    }

    /// `registerGlobalAgentSlotInputHandler`.
    pub(super) fn register_global_agent_slot_input_handler(&self) {
        if let Some(id) = self.agent_slot_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        let id = self.ui_id.get();
        let listener_id = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            if pi_tui::keys::is_key_release(data) {
                return TuiInputListenerResult::default();
            }
            let consumed = with_mode(id, |mode| {
                AGENT_SLOT_KEYBINDINGS.into_iter().any(|(keybinding, slot_index)| {
                    mode.keybindings.matches(data, keybinding)
                        && mode
                            .select_agent_slot(slot_index)
                            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
                })
            })
            .unwrap_or(false);
            TuiInputListenerResult {
                consume: consumed,
                data: None,
            }
        }));
        self.agent_slot_input_listener.set(Some(listener_id));
    }

    pub(super) fn register_global_interrupt_input_handler(&self) {
        if let Some(id) = self.interrupt_input_listener.take() {
            self.ui.remove_input_listener(id);
        }
        let mode_id = self.ui_id.get();
        let listener = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            let consumed = with_mode(mode_id, |mode| mode.dispatch_global_interrupt(data)).unwrap_or(false);
            TuiInputListenerResult {
                consume: consumed,
                data: None,
            }
        }));
        self.interrupt_input_listener.set(Some(listener));
    }

    fn dispatch_global_interrupt(self: &Rc<Self>, data: &JsString) -> bool {
        if pi_tui::keys::is_key_release(data) || !self.keybindings.matches(data, "app.interrupt") {
            return false;
        }
        let editor_focused = self
            .ui
            .get_focused_component()
            .is_some_and(|focused| Rc::ptr_eq(&focused, &self.editor_handle.borrow()));
        if self.keybindings.matches(data, "tui.select.cancel")
            && (!editor_focused || self.editor().borrow().takes_cancel_key())
        {
            // The focused dialog, or the editor's open menu or reverse search, takes the key.
            return false;
        }
        if self.session().cancel_supervisor_review() {
            self.stop_working_loader();
            self.status_container.borrow_mut().clear();
            self.ui.request_render();
            return true;
        }
        let session = self.session();
        InteractiveMode::dispatch_streaming_interrupt(
            session.is_streaming(),
            session.is_compacting(),
            || session.abort_compaction(),
            || {
                let mode = Rc::clone(self);
                tokio::task::spawn_local(async move {
                    if let Err(error) = mode.cancel_streaming_and_submit_queued_messages().await {
                        mode.show_error(&error.message);
                    }
                });
            },
        )
    }

    pub(super) fn dispatch_streaming_interrupt(
        is_streaming: bool,
        is_compacting: bool,
        abort_compaction: impl FnOnce(),
        cancel_turn: impl FnOnce(),
    ) -> bool {
        if !is_streaming {
            return false;
        }
        if is_compacting {
            abort_compaction();
        } else {
            cancel_turn();
        }
        true
    }

    pub(super) fn restore_previous_agent_selection(&self, agent_id: Option<&JsString>) {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return;
        };
        match agent_id {
            Some(agent_id) => {
                if !matches!(
                    store.select_agent_view_with_status(agent_id),
                    crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
                ) {
                    store.clear_selected_agent_view();
                }
            }
            None => store.clear_selected_agent_view(),
        }
    }

    /// `updateSelectedAgentSelectionWidgets`.
    pub(super) fn update_selected_agent_selection_widgets(&self) {
        self.render_widgets();
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
    }

    pub(super) fn find_live_child_agent_session(
        &self,
        agent_id: &JsString,
    ) -> Result<Option<Arc<dyn ChildAgentSession>>, CallbackError> {
        let Some(handles) = self.options.multi_agent_runtime_handles.as_ref() else {
            return Ok(None);
        };
        let sessions = handles
            .sessions
            .lock()
            .map_err(|error| CallbackError::new(error.to_string()))?;
        Ok(sessions.get(agent_id).cloned())
    }

    /// `openChildAgentView`.
    pub(super) fn open_child_agent_view(&self, agent: &AgentSnapshot) -> Result<bool, CallbackError> {
        let transcript_path = agent
            .transcript
            .as_ref()
            .and_then(|transcript| transcript.path.as_ref())
            .filter(|path| !path.is_empty())
            .map(read_session_transcript_path);
        self.clear_child_agent_view();
        let live_session = self.find_live_child_agent_session(&agent.id)?;
        let live_event_subscription = live_session.as_ref().and_then(|session| {
            let sender = self.child_view_watch_sender.clone();
            let agent_id = agent.id.clone();
            let is_shutting_down = Arc::clone(&self.is_shutting_down);
            session.subscribe_events(Arc::new(move |event| {
                if !matches!(agent_event(event), Some(AgentEvent::ToolExecutionEnd { .. })) {
                    return;
                }
                if let Err(error) = sender.send(ChildViewWatchEvent::ToolExecutionEnd {
                    agent_id: agent_id.clone(),
                    event: Box::new(event.clone()),
                }) && !is_shutting_down.load(Ordering::SeqCst)
                {
                    eprintln!("could not queue live child tool completion: {error}");
                }
            }))
        });
        *self.child_view.borrow_mut() = Some(ChildAgentView {
            transcript_path: transcript_path.clone(),
            agent_id: agent.id.clone(),
            live_session,
            live_event_subscription,
            session_manager: None,
            watcher: None,
            watch_path: None,
            reload_deadline: None,
            watch_retry_deadline: None,
            reload_retries: 0,
        });
        let Some(path) = transcript_path.as_ref() else {
            self.render_live_agent_placeholder(agent, None);
            return Ok(true);
        };
        if !exists_sync(path) {
            self.render_live_agent_placeholder(agent, Some(path));
            return Ok(true);
        }
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        if let Ok(manager) = SessionManager::open_read_only(path, Some(&session_dir)) {
            if let Some(view) = self.child_view.borrow_mut().as_mut() {
                view.session_manager = Some(Arc::new(std::sync::Mutex::new(manager)));
            }
        } else {
            self.render_live_agent_placeholder(agent, Some(path));
            self.schedule_selected_agent_transcript_reload(false);
            return Ok(true);
        }
        self.watch_selected_agent_transcript(path);
        self.render_selected_agent_view()
    }

    /// `watchSelectedAgentTranscript`.
    pub(super) fn watch_selected_agent_transcript(&self, transcript_path: &JsString) {
        let watch_path = if exists_sync(transcript_path) {
            transcript_path.to_owned()
        } else {
            node_dirname(transcript_path)
        };
        let target_name = std::ffi::OsString::from(encode_node_utf8(&node_basename(transcript_path)));
        let is_file_watch = &watch_path == transcript_path;
        let sender = self.child_view_watch_sender.clone();
        let listener_sender = sender.clone();
        let watcher = watch_with_error_handler(
            Path::new(&encode_node_utf8(&watch_path)),
            move |_kind: WatchEventKind, path: Option<PathBuf>| {
                let matches_target = path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .is_none_or(|name| name == target_name);
                if is_file_watch || matches_target {
                    let _ = listener_sender.send(ChildViewWatchEvent::Changed);
                }
            },
            move || {
                let _ = sender.send(ChildViewWatchEvent::Error);
            },
        );
        if let Some(view) = self.child_view.borrow_mut().as_mut() {
            view.watcher = watcher;
            view.watch_path = Some(watch_path);
        }
    }

    /// `scheduleSelectedAgentTranscriptReload`.
    pub(super) fn schedule_selected_agent_transcript_reload(&self, reset_retries: bool) {
        if let Some(view) = self.child_view.borrow_mut().as_mut() {
            if reset_retries {
                view.reload_retries = 0;
            }
            view.reload_deadline = Some(Instant::now() + Duration::from_millis(50));
        }
    }

    /// Drives `fs.watch` events, the reload debounce, and the watch retry.
    pub(super) fn poll_child_view_events(&self) {
        let events: Vec<ChildViewWatchEvent> = self
            .child_view_watch_events
            .borrow()
            .as_ref()
            .map(|receiver| receiver.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            self.dispatch_child_view_watch_event(event);
        }
        self.retry_child_view_watch();
        self.reload_child_view_if_due();
    }

    fn dispatch_child_view_watch_event(&self, event: ChildViewWatchEvent) {
        match event {
            ChildViewWatchEvent::Changed => self.schedule_selected_agent_transcript_reload(true),
            ChildViewWatchEvent::Error => {
                if let Some(view) = self.child_view.borrow_mut().as_mut() {
                    view.watcher = None;
                    view.watch_path = None;
                    view.watch_retry_deadline = Some(Instant::now() + Duration::from_millis(FS_WATCH_RETRY_DELAY_MS));
                }
            }
            ChildViewWatchEvent::ToolExecutionEnd { agent_id, event } => {
                let is_current_child = self
                    .child_view
                    .borrow()
                    .as_ref()
                    .is_some_and(|view| view.agent_id == agent_id);
                if is_current_child {
                    self.show_child_tool_completion(&event);
                }
            }
        }
    }

    fn retry_child_view_watch(&self) {
        let retry_due = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.watch_retry_deadline)
            .is_some_and(|deadline| Instant::now() >= deadline);
        if retry_due {
            let retry = self.child_view.borrow_mut().as_mut().and_then(|view| {
                view.watch_retry_deadline = None;
                view.transcript_path.clone()
            });
            if let Some(path) = retry
                && self.selected_child_view_matches()
            {
                self.watch_selected_agent_transcript(&path);
                self.schedule_selected_agent_transcript_reload(true);
            }
        }
    }

    fn reload_child_view_if_due(&self) {
        let reload_due = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.reload_deadline)
            .is_some_and(|deadline| Instant::now() >= deadline);
        if reload_due {
            if let Some(view) = self.child_view.borrow_mut().as_mut() {
                view.reload_deadline = None;
            }
            self.reload_selected_agent_transcript()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
    }

    pub(super) fn selected_child_view_matches(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        self.child_view
            .borrow()
            .as_ref()
            .is_some_and(|view| store.get_selected_agent_id().as_ref() == Some(&view.agent_id))
    }

    /// `reloadSelectedAgentTranscript`.
    pub(super) fn reload_selected_agent_transcript(&self) -> Result<(), CallbackError> {
        if self.child_view.borrow().is_none() || !self.selected_child_view_matches() {
            return Ok(());
        }
        let Some(path) = self.child_view.borrow_mut().as_mut().and_then(|view| {
            let path = read_session_transcript_path(view.transcript_path.as_ref()?);
            view.transcript_path = Some(path.clone());
            Some(path)
        }) else {
            return Ok(());
        };
        if !exists_sync(&path) {
            let rewatch = self
                .child_view
                .borrow()
                .as_ref()
                .is_some_and(|view| view.watch_path.as_ref() == Some(&path));
            if rewatch {
                self.watch_selected_agent_transcript(&path);
            }
            return Ok(());
        }
        if !is_archived_session_file(&path) && !is_complete_jsonl_file(&path).unwrap_or(false) {
            self.retry_selected_agent_transcript_reload();
            return Ok(());
        }
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        let Ok(manager) = SessionManager::open_read_only(&path, Some(&session_dir)) else {
            self.retry_selected_agent_transcript_reload();
            return Ok(());
        };
        let watch_path = {
            let mut view = self.child_view.borrow_mut();
            let Some(view) = view.as_mut() else {
                return Ok(());
            };
            view.session_manager = Some(Arc::new(std::sync::Mutex::new(manager)));
            view.reload_retries = 0;
            view.watch_path.clone()
        };
        if watch_path.as_ref() != Some(&path) {
            self.watch_selected_agent_transcript(&path);
        }
        if self.render_selected_agent_view()? {
            self.ui.request_render();
        }
        Ok(())
    }

    /// `retrySelectedAgentTranscriptReload`.
    pub(super) fn retry_selected_agent_transcript_reload(&self) {
        let should_retry = {
            let mut view = self.child_view.borrow_mut();
            let Some(view) = view.as_mut() else {
                return;
            };
            if view.reload_retries >= MAX_CHILD_TRANSCRIPT_RELOAD_RETRIES {
                false
            } else {
                view.reload_retries += 1;
                true
            }
        };
        if should_retry {
            self.schedule_selected_agent_transcript_reload(false);
        }
    }

    /// `clearChildAgentView`.
    pub(super) fn clear_child_agent_view(&self) {
        if let Some(view) = self.child_view.borrow_mut().take()
            && let (Some(session), Some(subscription_id)) = (view.live_session, view.live_event_subscription)
        {
            session.unsubscribe_events(subscription_id);
        }
        self.footer.borrow_mut().clear_session_override();
        self.footer_data_provider.clear_session_override();
    }

    /// `subscribeToMultiAgentStore`.
    pub(super) fn subscribe_to_multi_agent_store(&self) {
        let subscription = self.multi_agent_subscription.borrow_mut().take();
        if let Some(subscription) = subscription {
            subscription.unsubscribe();
        }
        *self.multi_agent_updates.borrow_mut() = None;
        let Some(store) = self.multi_agent_store.as_ref() else {
            return;
        };
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let subscription = store.subscribe_agent_updates(move |previous, current| {
            let model_changed = previous.and_then(|agent| agent.model.as_ref()) != current.model.as_ref();
            let _ = sender.send((current.clone(), model_changed));
            Ok(())
        });
        *self.multi_agent_updates.borrow_mut() = Some(receiver);
        *self.multi_agent_subscription.borrow_mut() = Some(subscription);
    }

    /// Handles `subscribeAgentUpdates` callbacks on the UI thread.
    pub(super) fn poll_multi_agent_updates(&self) {
        let mut updates = Vec::new();
        if let Some(receiver) = self.multi_agent_updates.borrow_mut().as_mut() {
            while let Ok(update) = receiver.try_recv() {
                updates.push(update);
            }
        }
        for (current, model_changed) in updates {
            self.apply_multi_agent_update(&current, model_changed);
        }
    }

    fn apply_multi_agent_update(&self, current: &AgentSnapshot, model_changed: bool) {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return;
        };
        let selected_agent_id = store.get_selected_agent_id();
        let terminal = matches!(
            current.lifecycle,
            AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
        );
        // The store clears terminal selection after notification, before the UI drains the queue.
        let cleared_terminal_view = terminal
            && selected_agent_id.is_none()
            && self
                .child_view
                .borrow()
                .as_ref()
                .is_some_and(|view| view.agent_id == current.id);
        if selected_agent_id.as_ref() != Some(&current.id) && !cleared_terminal_view {
            return;
        }
        if terminal {
            self.select_agent_view(&"main".into())
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            return;
        }
        self.refresh_child_view_transcript(current);
        if model_changed {
            self.refresh_selected_agent_footer_override()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
        self.sync_working_loader_visibility();
        self.update_selected_agent_selection_widgets();
        self.ui.request_render();
    }

    fn refresh_child_view_transcript(&self, current: &AgentSnapshot) {
        let transcript_path = current
            .transcript
            .as_ref()
            .and_then(|transcript| transcript.path.clone());
        let child_path = self
            .child_view
            .borrow()
            .as_ref()
            .and_then(|view| view.transcript_path.clone());
        if transcript_path.is_some() && transcript_path != child_path {
            self.open_child_agent_view(current)
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
    }

    pub(super) async fn submit_selected_agent_steering(
        &self,
        message: &JsString,
        submitted_text: &JsString,
    ) -> Result<bool, CallbackError> {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return Ok(false);
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return Ok(false);
        };
        let Some(agent) = store.get_agent(&agent_id) else {
            return Ok(false);
        };
        if !is_steerable_agent(&agent) {
            self.show_error(JsString::from("Could not steer ") + &agent.display_name + ": agent is not steerable");
            self.editor().borrow_mut().set_text(submitted_text)?;
            return Ok(true);
        }
        let Some(steer) = self.options.steer_multi_agent.clone() else {
            self.show_error(
                JsString::from("Could not steer ") + &agent.display_name + ": lifecycle coordinator unavailable",
            );
            self.editor().borrow_mut().set_text(submitted_text)?;
            return Ok(true);
        };
        let session_id = self.session().session_manager().get_session_id().to_owned();
        match steer(agent_id, message.into(), session_id).await {
            Ok(()) => {
                let result = self.editor().borrow_mut().add_to_history(message);
                match result {
                    Ok(()) => {
                        self.clear_editor()?;
                        self.ui.request_render();
                    }
                    Err(error) => {
                        self.show_error(error.message);
                        self.editor().borrow_mut().set_text(submitted_text)?;
                    }
                }
            }
            Err(error) => {
                self.show_error(error);
                self.editor().borrow_mut().set_text(submitted_text)?;
            }
        }
        Ok(true)
    }

    pub(super) fn cancel_selected_agent_turn(&self) -> bool {
        let Some(store) = self.multi_agent_store.as_ref() else {
            return false;
        };
        let Some(agent_id) = store.get_selected_agent_id() else {
            return false;
        };
        let Some(agent) = store.get_agent(&agent_id) else {
            return false;
        };
        if !is_interruptible_lifecycle(agent.lifecycle) {
            return false;
        }
        let Some(cancel) = self.options.cancel_multi_agent.clone() else {
            self.show_status(
                JsString::from("Could not cancel ") + &agent.display_name + ": lifecycle coordinator unavailable",
            );
            self.ui.request_render();
            return true;
        };
        self.show_status(JsString::from("Requesting cancellation for ") + &agent.display_name + "...");
        let display_name = agent.display_name;
        let id = self.ui_id.get();
        tokio::task::spawn_local(async move {
            let cancelled = cancel(agent_id).await;
            with_mode(id, |mode| {
                mode.update_selected_agent_selection_widgets();
                match cancelled {
                    Ok(Ok(AgentLifecycle::Aborted)) => {
                        mode.show_status(JsString::from("Cancelled ") + &display_name + ".")
                    }
                    Ok(Ok(_)) => mode.show_status(JsString::from("Cancellation requested for ") + &display_name + "."),
                    Ok(Err(error)) | Err(error) => {
                        mode.show_status(JsString::from("Could not cancel ") + &display_name + ": " + error)
                    }
                }
                mode.ui.request_render();
            });
        });
        true
    }
}
