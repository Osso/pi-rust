use super::*;

/// Display settings read once when the interactive mode starts.
struct InitialDisplaySettings {
    show_hardware_cursor: bool,
    clear_on_shrink: bool,
    editor_padding_x: usize,
    autocomplete_max_visible: usize,
    hide_thinking_block: bool,
    output_pad: usize,
}

impl InitialDisplaySettings {
    fn read(session: &AgentSession) -> Self {
        let settings = session.settings_manager();
        Self {
            show_hardware_cursor: settings.get_show_hardware_cursor(),
            clear_on_shrink: settings.get_clear_on_shrink(),
            editor_padding_x: settings.get_editor_padding_x() as usize,
            autocomplete_max_visible: settings.get_autocomplete_max_visible() as usize,
            hide_thinking_block: settings.get_hide_thinking_block(),
            output_pad: settings.get_output_pad() as usize,
        }
    }
}

fn create_ui_handle(
    display: &InitialDisplaySettings,
    log_directory: JsString,
    terminal: Option<Rc<RefCell<dyn Terminal>>>,
) -> Rc<InteractiveTuiHandle> {
    let renderer = create_interactive_tui(InteractiveTuiOptions {
        show_hardware_cursor: display.show_hardware_cursor,
        log_directory,
        terminal,
    });
    let ui = InteractiveTuiHandle::new(renderer);
    ui.set_clear_on_shrink(display.clear_on_shrink);
    ui
}

impl InteractiveMode {
    /// Builds the interactive mode. Must run inside a tokio runtime context
    /// because [`FooterDataProvider`] captures the current runtime handle.
    pub fn new(
        runtime: AgentSessionRuntime,
        options: InteractiveModeOptions,
        terminal: Option<Rc<RefCell<dyn Terminal>>>,
    ) -> Result<Rc<Self>, CallbackError> {
        let session = runtime.session();
        let settings_handle = session.settings_manager_handle();
        let display = InitialDisplaySettings::read(&session);
        let agent_dir = session.agent_dir().to_owned();

        let mode_slot: Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>> = Rc::new(RefCell::new(None));
        let ui = create_ui_handle(&display, agent_dir.clone(), terminal);

        let theme_controller = Self::create_theme_controller(&session, &ui, &settings_handle, &mode_slot)?;

        let view = InteractiveViewParts::new(
            &session,
            &ui,
            &agent_dir,
            options.control_db_path.as_ref(),
            display.editor_padding_x,
            display.autocomplete_max_visible,
        )?;

        let mode = Self::assemble_mode(
            runtime,
            options,
            ui,
            theme_controller,
            view,
            display.hide_thinking_block,
            display.output_pad,
        );
        mode.register_and_mount(&mode_slot);
        Ok(mode)
    }

    pub(super) fn assemble_mode(
        runtime: AgentSessionRuntime,
        options: InteractiveModeOptions,
        ui: Rc<InteractiveTuiHandle>,
        theme_controller: crate::modes::interactive::theme::InteractiveThemeController,
        view: InteractiveViewParts,
        hide_thinking_block: bool,
        output_pad: usize,
    ) -> Rc<Self> {
        let (ui_sender, ui_receiver) = std::sync::mpsc::channel();
        let shared = Arc::new(UiShared::new());
        let multi_agent_store = options.multi_agent_store.clone();
        let (child_view_watch_sender, child_view_watch_events) = std::sync::mpsc::channel();

        Rc::new(Self {
            runtime,
            auto_trust_on_reload_cwd: RefCell::new(options.auto_trust_on_reload_cwd.clone()),
            options,
            multi_agent_store,
            child_view: RefCell::new(None),
            session_mutation_target_resolver: RefCell::new(None),
            child_view_watch_events: RefCell::new(Some(child_view_watch_events)),
            child_view_watch_sender,
            multi_agent_updates: RefCell::new(None),
            multi_agent_subscription: RefCell::new(None),
            agent_slot_input_listener: Cell::new(None),
            interrupt_input_listener: Cell::new(None),
            ui,
            header_container: view.header_container,
            loaded_resources_container: view.loaded_resources_container,
            chat_container: view.chat_container,
            transcript_tail_container: view.transcript_tail_container,
            pending_messages_container: view.pending_messages_container,
            status_container: view.status_container,
            widget_container_above: view.widget_container_above,
            widget_container_below: view.widget_container_below,
            editor_container: view.editor_container,
            footer_container: view.footer_container,
            root_compositor: view.root_compositor,
            transcript_tail_region: view.transcript_tail_region,
            status_render_region: view.status_render_region,
            editor: view.editor,
            default_editor: view.default_editor,
            editor_handle: view.editor_handle,
            footer: view.footer,
            footer_data_provider: view.footer_data_provider,
            branch_change_subscription: view.branch_change_subscription,
            keybindings: view.keybindings,
            version: crate::config::package_config().version.clone(),
            is_initialized: Cell::new(false),
            actions: RefCell::new(VecDeque::new()),
            editor_submit_callbacks: RefCell::default(),
            pending_user_inputs: RefCell::default(),
            user_input_available: tokio::sync::Notify::new(),
            events: RefCell::new(None),
            transcript_generation: Arc::new(AtomicU64::new(0)),
            ui_requests: RefCell::new(Some(ui_receiver)),
            ui_sender,
            ui_shared: shared,
            ui_id: Cell::new(0),
            unsubscribe: RefCell::new(None),
            shutdown_requested: Cell::new(false),
            is_shutting_down: Arc::new(AtomicBool::new(false)),
            signal_handlers: RefCell::new(Vec::new()),
            interaction: ModeInteractionState::new(hide_thinking_block, output_pad),
            tool_output_expanded: Cell::new(false),
            is_bash_mode: Cell::new(false),
            pending_tools: RefCell::new(IndexMap::new()),
            extension_editor_dialogs: RefCell::new(Vec::new()),
            loading_animation: RefCell::new(None),
            now_millis: RefCell::new(Rc::new(js_now_millis)),
            compaction_queued_messages: RefCell::new(Vec::new()),
            custom_footer: RefCell::new(None),
            default_extension_footer: RefCell::new(None),
            defer_core_footer: Cell::new(false),
            built_in_header: RefCell::new(None),
            custom_header: RefCell::new(None),
            changelog_markdown: RefCell::new(None),
            startup_notices_shown: Cell::new(false),
            http_fetch: RefCell::new(None),
            anthropic_subscription_warning_shown: Cell::new(false),
            terminal_current_directory: RefCell::new(None),
            theme_controller: RefCell::new(theme_controller),
            debug_handler: RefCell::new(None),
            terminal_input_listeners: RefCell::new(Vec::new()),
            autocomplete_provider: RefCell::new(None),
            autocomplete_provider_wrappers: RefCell::new(Vec::new()),
            editor_component_factory: RefCell::new(None),
            fd_path: RefCell::new(None),
            clipboard_temp_files: RefCell::new(crate::utils::clipboard_temp_files::ClipboardTempFileTracker::new()),
            pending_clipboard_temp_file_cleanups: RefCell::new(IndexMap::new()),
            next_clipboard_temp_file_cleanup_id: Cell::new(1),
            pending_compaction_summary_edit_id: RefCell::new(None),
            live_compaction_display: RefCell::new(None),
            active_session_selector: RefCell::new(None),
            external_editor: ExternalEditorState::default(),
            active_bash_components: RefCell::new(Vec::new()),
            pending_bash_components: RefCell::new(Vec::new()),
            active_daxnuts_animations: RefCell::new(Vec::new()),
            active_armin_animations: RefCell::new(Vec::new()),
            provisional_user_messages: RefCell::new(Vec::new()),
            auth_ui: RefCell::new(None),
        })
    }

    pub(super) fn create_theme_controller(
        session: &AgentSession,
        ui: &Rc<InteractiveTuiHandle>,
        settings_handle: &crate::core::settings_manager::SharedSettingsManager,
        mode_slot: &Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>>,
    ) -> Result<crate::modes::interactive::theme::InteractiveThemeController, CallbackError> {
        let loader_themes = session.resource_loader().get_themes();
        let registered: Vec<Arc<Theme>> = loader_themes.themes.into_iter().map(Arc::new).collect();
        if !registered.is_empty() {
            let _ = crate::modes::interactive::theme::set_registered_themes(registered);
        }
        let error_slot = Rc::clone(mode_slot);
        crate::modes::interactive::theme::InteractiveThemeController::new(
            Rc::new(InteractiveThemeUi(Rc::clone(ui))),
            Arc::clone(settings_handle),
            Rc::new(move |message: &JsString| {
                if let Some(mode) = error_slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    mode.show_error(message);
                }
            }),
            Rc::new({
                let ui = Rc::clone(ui);
                move || ui.request_render()
            }),
        )
        .map_err(CallbackError::from)
    }

    pub(super) fn register_and_mount(self: &Rc<Self>, mode_slot: &Rc<RefCell<Option<std::rc::Weak<InteractiveMode>>>>) {
        *mode_slot.borrow_mut() = Some(Rc::downgrade(self));

        let id = register_mode(self);
        self.ui_id.set(id);
        self.install_runtime_hooks();

        self.editor_container
            .borrow_mut()
            .add_child(Rc::clone(&self.editor_handle.borrow()));
        self.footer_container
            .borrow_mut()
            .add_child(component(FooterHandle(Rc::clone(&self.footer))));
    }

    pub(super) fn ui_context(&self) -> Arc<dyn ExtensionUiContext> {
        Arc::new(InteractiveUiContext {
            id: self.ui_id.get(),
            sender: self.ui_sender.clone(),
            shared: Arc::clone(&self.ui_shared),
        })
    }

    pub(super) fn create_project_trust_context(
        &self,
        cwd: &JsString,
    ) -> crate::core::extensions::types::ProjectTrustContext {
        crate::core::extensions::types::ProjectTrustContext {
            cwd: cwd.clone(),
            mode: crate::core::extensions::types::ExtensionMode::Tui,
            has_ui: true,
            ui: self.ui_context(),
        }
    }

    pub(super) fn project_trust_context_factory(
        &self,
    ) -> crate::core::agent_session_runtime::ProjectTrustContextFactory {
        let ui = self.ui_context();
        Arc::new(move |cwd| {
            Ok(crate::core::extensions::types::ProjectTrustContext {
                cwd: cwd.clone(),
                mode: crate::core::extensions::types::ExtensionMode::Tui,
                has_ui: true,
                ui: ui.clone(),
            })
        })
    }

    pub(super) fn session(&self) -> AgentSession {
        self.runtime.session()
    }

    pub(super) fn install_runtime_hooks(self: &Rc<Self>) {
        let id = self.ui_id.get();
        let owner_thread = std::thread::current().id();
        let sender = self.ui_sender.clone();
        self.runtime
            .set_host_transition_executor(Some(Arc::new(move |transition| {
                sender
                    .send(UiRequest::LifecycleTransition(transition))
                    .map_err(|_| CallbackError::new("Agent session runtime is not available"))?;
                // Drain older worker submissions before scheduling this owner's submission.
                if std::thread::current().id() == owner_thread {
                    with_mode(id, |mode| mode.spawn_pending_ui_requests())
                        .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))??;
                }
                Ok(())
            })));
        self.runtime.set_before_session_invalidate(Some(Arc::new(move || {
            with_mode(id, |mode| {
                mode.defer_core_footer
                    .set(mode.custom_footer.borrow().is_some() || mode.default_extension_footer.borrow().is_some());
                mode.save_compaction_queue();
                mode.reset_extension_ui()
            })
            .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))?
        })));
        self.runtime.set_before_process_restart(Some(Arc::new(move || {
            let result = with_mode(id, |mode| {
                mode.theme_controller.borrow_mut().disable_auto_sync();
                mode.ui.terminal().borrow_mut().drain_input(1000, 50);
                mode.stop()
            })
            .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))
            .and_then(|result| result);
            Box::pin(async move { result })
        })));
        self.install_session_rebind_hook(id);
    }

    fn install_session_rebind_hook(&self, id: usize) {
        self.runtime.set_rebind_session(Some(Arc::new(move |_| {
            let (respond, receiver) = tokio::sync::oneshot::channel();
            with_mode(id, |mode| {
                tokio::task::spawn_local(async move {
                    let result = mode.rebind_current_session(true).await;
                    mode.finish_footer_rebind().await;
                    if result.is_ok() {
                        mode.report_rebind_diagnostics();
                        // A resumed or switched session has no wake signal for mail queued while it was closed.
                        mode.session().wake_runtime_mailbox();
                    }
                    let _ = respond.send(result);
                });
            })
            .expect("runtime rebind requires its live UI owner");
            Box::pin(async move {
                receiver
                    .await
                    .map_err(|_| CallbackError::new("Agent session runtime is not available"))?
            })
        })));
    }

    fn report_rebind_diagnostics(&self) {
        for diagnostic in self.runtime.take_unreported_diagnostics() {
            match diagnostic.diagnostic_type.as_str() {
                "error" => self.show_error(diagnostic.message),
                "warning" => self.show_warning(diagnostic.message),
                _ => self.show_status(diagnostic.message),
            }
        }
    }

    pub(super) fn spawn_pending_ui_requests(self: &Rc<Self>) -> Result<(), CallbackError> {
        loop {
            let request = self
                .ui_requests
                .borrow_mut()
                .as_mut()
                .ok_or_else(|| CallbackError::new("Agent session runtime is not available"))?
                .try_recv();
            let request = match request {
                Ok(request) => request,
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(CallbackError::new("Agent session runtime is not available"));
                }
            };
            match request {
                UiRequest::LifecycleTransition(transition) | UiRequest::RendererCompletion(transition) => {
                    tokio::task::spawn_local(transition);
                }
                request => {
                    let mode = Rc::clone(self);
                    tokio::task::spawn_local(async move {
                        mode.handle_ui_request(request).await;
                    });
                }
            }
        }
    }
}
