use super::*;

type CustomDialogResponse = Result<Option<JsValue>, CallbackError>;
type CustomDialogResponder = Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<CustomDialogResponse>>>>;

fn respond_to_custom_dialog(respond: &CustomDialogResponder, result: CustomDialogResponse) {
    if let Some(respond) = respond.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
        let _ = respond.send(result);
    }
}

impl InteractiveMode {
    pub(super) async fn handle_ui_requests(&self) {
        self.poll_auth_ui();
        self.poll_active_session_selector().await;
        loop {
            let request = {
                let mut slot = self.ui_requests.borrow_mut();
                let Some(receiver) = slot.as_mut() else {
                    return;
                };
                receiver.try_recv()
            };
            match request {
                Ok(request) => self.handle_ui_request(request).await,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }

    pub(super) async fn handle_ui_request(&self, request: UiRequest) {
        if matches!(
            &request,
            UiRequest::RuntimeNewSession { .. }
                | UiRequest::RuntimeFork { .. }
                | UiRequest::RuntimeNavigateTree { .. }
                | UiRequest::RuntimeSwitchSession { .. }
                | UiRequest::RuntimeReload { .. }
                | UiRequest::RuntimeRestart { .. }
        ) {
            with_mode(self.ui_id.get(), |mode| {
                tokio::task::spawn_local(async move {
                    mode.handle_ui_request_inner(request)
                        .await
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            })
            .expect("runtime requests require their live UI owner");
        } else {
            self.handle_ui_request_inner(request)
                .await
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
    }

    pub(super) async fn handle_ui_request_inner(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::LifecycleTransition(transition) | UiRequest::RendererCompletion(transition) => {
                tokio::task::spawn_local(transition);
            }
            UiRequest::CallOnOwner(call) => call(self),
            request @ (UiRequest::Select { .. }
            | UiRequest::Confirm { .. }
            | UiRequest::Input { .. }
            | UiRequest::Editor { .. }) => self.show_ui_request_dialog(request),
            UiRequest::AbortExtensionDialog(token) => self.abort_extension_editor_dialog(&token),
            UiRequest::Notify { message, notify_type } => self.display_extension_notification(&message, notify_type),
            UiRequest::ShowExtensionError {
                extension_path,
                error,
                stack,
            } => self.show_extension_error(&extension_path, &error, stack.as_deref()),
            UiRequest::BashOutput(chunk) => self.append_bash_output(&chunk),
            UiRequest::ClipboardTempFilesSettled(cleanup_id) => {
                self.cleanup_clipboard_temp_files_after_settled(cleanup_id);
            }
            UiRequest::RequestRender => self.ui.request_render(),
            UiRequest::RequestComponentRender(identity) => self.request_extension_component_render(identity)?,
            UiRequest::RequestRenderForce => self.ui.request_render_force(),
            request @ (UiRequest::SetWorkingMessage(..)
            | UiRequest::SetWorkingVisible(..)
            | UiRequest::SetWorkingIndicator(..)
            | UiRequest::SetHiddenThinkingLabel(..)
            | UiRequest::SetWidget { .. }
            | UiRequest::SetWidgetComponent { .. }
            | UiRequest::SetTitle(..)
            | UiRequest::SetFooter(..)
            | UiRequest::SetDefaultFooter(..)
            | UiRequest::Custom { .. }
            | UiRequest::AddTerminalInput { .. }
            | UiRequest::RemoveTerminalInput(..)
            | UiRequest::AddAutocompleteProvider(..)) => self.apply_extension_ui_request(request)?,
            request @ (UiRequest::RuntimeNewSession { .. }
            | UiRequest::RuntimeFork { .. }
            | UiRequest::RuntimeNavigateTree { .. }
            | UiRequest::RuntimeSwitchSession { .. }
            | UiRequest::RuntimeReload { .. }
            | UiRequest::RuntimeRestart { .. }) => self.handle_runtime_ui_request(request).await?,
            request @ (UiRequest::AbortAndRestoreQueued
            | UiRequest::ShutdownRequested
            | UiRequest::ShowApprovalSelector
            | UiRequest::ShowSandboxSelector) => self.apply_control_ui_request(request)?,
        }
        Ok(())
    }

    fn apply_control_ui_request(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::AbortAndRestoreQueued => {
                self.restore_queued_messages_to_editor(true)?;
            }
            UiRequest::ShutdownRequested => {
                self.shutdown_requested.set(true);
            }
            UiRequest::ShowApprovalSelector => {
                self.show_approval_selector();
            }
            UiRequest::ShowSandboxSelector => {
                self.show_sandbox_selector();
            }
            _ => unreachable!("not an interactive control request"),
        }
        Ok(())
    }

    fn display_extension_notification(&self, message: &JsString, notify_type: Option<NotifyType>) {
        match notify_type {
            Some(NotifyType::Error) => self.show_error(message),
            Some(NotifyType::Warning) => self.show_warning(message),
            Some(NotifyType::Info) | None => self.show_status(message),
        }
    }

    pub(super) fn show_ui_request_dialog(&self, request: UiRequest) {
        match request {
            UiRequest::Select {
                title,
                options,
                timeout,
                signal,
                respond,
            } => self.show_select_request(&title, options, timeout, signal, respond),
            UiRequest::Confirm {
                title,
                message,
                timeout,
                signal,
                respond,
            } => self.show_confirm_request(&title, &message, timeout, signal, respond),
            UiRequest::Input {
                title,
                placeholder,
                timeout,
                secret,
                signal,
                respond,
            } => self.show_input_request(&title, placeholder.as_ref(), timeout, secret, signal, respond),
            UiRequest::Editor {
                title,
                prefill,
                respond,
            } => self.show_editor_request(&title, prefill.as_ref(), respond),
            _ => unreachable!("not an extension dialog request"),
        }
    }

    pub(super) fn apply_extension_ui_request(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::SetWorkingMessage(message) => self.update_extension_working_message(message),
            UiRequest::SetWorkingVisible(visible) => self.set_working_visible(visible),
            UiRequest::SetWorkingIndicator(options) => self.set_working_indicator(options),
            UiRequest::SetHiddenThinkingLabel(label) => self.apply_hidden_thinking_label(label),
            UiRequest::SetWidget {
                key,
                content,
                placement,
            } => self.add_extension_widget(
                &key,
                content.map(|lines| ExtensionWidget::Lines(Self::string_widget_lines(&lines))),
                placement,
            ),
            UiRequest::SetWidgetComponent {
                key,
                content,
                placement,
            } => {
                self.remove_extension_widget(&key);
                let widget = content.map(|factory| {
                    let component_ref = component(ExtensionComponentAdapter {
                        inner: factory(self.extension_factory_context()).into(),
                    });
                    ExtensionWidget::Component(component_ref)
                });
                self.add_extension_widget(&key, widget, placement);
            }
            UiRequest::SetTitle(title) => self.ui.terminal().borrow_mut().set_title(&title),
            UiRequest::SetFooter(factory) => {
                self.set_extension_footer(factory);
            }
            UiRequest::SetDefaultFooter(factory) => {
                self.set_default_extension_footer(factory);
            }
            UiRequest::Custom {
                factory,
                options,
                respond,
            } => self.show_extension_custom(Rc::new(move |context, done| factory(context, done)), options, respond)?,
            UiRequest::AddTerminalInput { handler, respond } => self.add_extension_terminal_input(handler, respond),
            UiRequest::RemoveTerminalInput(id) => {
                self.ui.remove_input_listener(id);
                self.terminal_input_listeners
                    .borrow_mut()
                    .retain(|(listener_id, _)| *listener_id != id);
            }
            UiRequest::AddAutocompleteProvider(factory) => {
                self.autocomplete_provider_wrappers.borrow_mut().push(factory);
                self.setup_autocomplete_provider();
            }
            _ => unreachable!("not an extension presentation request"),
        }
        Ok(())
    }

    fn update_extension_working_message(&self, message: Option<JsString>) {
        *self.interaction.working_message.borrow_mut() = message;
        if let Some(loader) = self.loading_animation.borrow().as_ref() {
            set_loader_message(loader, self.get_working_loader_message());
        }
        self.ui.request_render();
    }

    pub(super) async fn handle_runtime_ui_request(&self, request: UiRequest) -> Result<(), CallbackError> {
        match request {
            UiRequest::RuntimeNewSession { options, respond } => {
                self.runtime_new_session_request(options, respond).await
            }
            UiRequest::RuntimeFork {
                entry_id,
                options,
                respond,
            } => self.runtime_fork_request(entry_id, options, respond).await?,
            UiRequest::RuntimeNavigateTree {
                entry_id,
                options,
                respond,
            } => self.runtime_navigate_tree_request(entry_id, options, respond).await,
            UiRequest::RuntimeSwitchSession { path, options, respond } => {
                let result = self.handle_resume_session(&path, options).await;
                let _ = respond.send(result);
            }
            UiRequest::RuntimeReload { respond } => {
                self.handle_reload_command().await;
                let _ = respond.send(());
            }
            UiRequest::RuntimeRestart { options, respond } => {
                let runtime = self.runtime.clone();
                let result = runtime
                    .restart(options.as_ref().and_then(|options| options.notice.as_ref()), true)
                    .await
                    .map_err(crate::core::extensions::types::HandlerError::from);
                let _ = respond.send(result);
            }
            _ => unreachable!("not a runtime transition request"),
        }
        Ok(())
    }

    pub(super) fn extension_dialog_callbacks<T: Clone + 'static>(
        &self,
        respond: tokio::sync::oneshot::Sender<T>,
        selected: impl Fn(JsString) -> T + 'static,
        cancelled: T,
        signal: Option<AbortSignal>,
    ) -> ExtensionDialogCallbacks {
        let dialog_token = Arc::new(());
        let dialog_mode = self.ui_id.get();
        let respond = Rc::new(RefCell::new(Some(respond)));
        let select_respond = Rc::clone(&respond);
        let select_token = Arc::clone(&dialog_token);
        let select_cancelled = cancelled.clone();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |option| {
            // Terminal input can reach this callback before a queued abort request is drained.
            let value = if signal.as_ref().is_some_and(AbortSignal::aborted) {
                select_cancelled.clone()
            } else {
                selected(option)
            };
            with_mode(dialog_mode, |mode| mode.close_extension_editor_dialog(&select_token));
            respond_once(&select_respond, value);
        });
        let cancel_respond = Rc::clone(&respond);
        let cancel_token = Arc::clone(&dialog_token);
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(dialog_mode, |mode| mode.close_extension_editor_dialog(&cancel_token));
            respond_once(&cancel_respond, cancelled.clone());
        });
        (dialog_token, on_select, on_cancel)
    }

    pub(super) fn subscribe_extension_dialog_abort(
        &self,
        signal: Option<&AbortSignal>,
        token: &Arc<()>,
        on_cancel: &Rc<dyn Fn()>,
    ) -> Result<Option<ExtensionDialogAbort>, AbortReason> {
        let Some(signal) = signal else {
            return Ok(None);
        };
        let sender = self.ui_sender.clone();
        let token = Arc::clone(token);
        let subscription = signal.subscribe(move |_| {
            let _ = sender.send(UiRequest::AbortExtensionDialog(Arc::clone(&token)));
        })?;
        Ok(Some(ExtensionDialogAbort {
            _subscription: subscription,
            on_cancel: Rc::clone(on_cancel),
        }))
    }

    pub(super) fn open_standard_extension_dialog<T: Clone + 'static>(
        &self,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<T>,
        selected: impl Fn(JsString) -> T + 'static,
        cancelled: T,
        create: impl FnOnce(Rc<dyn Fn(JsString)>, Rc<dyn Fn()>) -> ComponentRef,
    ) {
        let (token, on_select, on_cancel) =
            self.extension_dialog_callbacks(respond, selected, cancelled, signal.clone());
        let Ok(abort) = self.subscribe_extension_dialog_abort(signal.as_ref(), &token, &on_cancel) else {
            // The signal may have aborted while the request was waiting for the TUI.
            on_cancel();
            return;
        };
        let component = create(on_select, on_cancel);
        let dispose = Self::extension_editor_dialog_disposer(Rc::clone(&component));
        self.open_extension_editor_dialog(ExtensionEditorDialog {
            token,
            component,
            dispose,
            abort,
        });
    }

    pub(super) fn extension_selector_options(&self, timeout: Option<f64>) -> ExtensionSelectorOptions {
        let ui = Rc::clone(&self.ui);
        let mode_id = self.ui_id.get();
        ExtensionSelectorOptions {
            request_render: Some(Rc::new(move || ui.request_render())),
            timeout: timeout.map(|timeout| timeout as u64),
            on_toggle_tools_expanded: Some(Rc::new(move || {
                with_mode(mode_id, |mode| {
                    mode.toggle_tool_output_expansion()
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                });
            })),
        }
    }

    pub(super) fn show_select_request(
        &self,
        title: &JsString,
        options: Vec<JsString>,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(signal, respond, Some, None, |on_select, on_cancel| {
            component(ExtensionSelectorComponent::new(
                title,
                options,
                on_select,
                on_cancel,
                self.extension_selector_options(timeout),
            ))
        });
    }

    pub(super) fn show_confirm_request(
        &self,
        title: &JsString,
        message: &JsString,
        timeout: Option<f64>,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<bool>,
    ) {
        self.open_standard_extension_dialog(
            signal,
            respond,
            |option| option == "Yes",
            false,
            |on_select, on_cancel| {
                component(ExtensionSelectorComponent::new(
                    &pi_js_compat::js_format!("{}\n{}", title, message),
                    vec!["Yes".into(), "No".into()],
                    on_select,
                    on_cancel,
                    self.extension_selector_options(timeout),
                ))
            },
        );
    }

    pub(super) fn show_input_request(
        &self,
        title: &JsString,
        placeholder: Option<&JsString>,
        timeout: Option<f64>,
        secret: bool,
        signal: Option<AbortSignal>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(signal, respond, Some, None, |on_submit, on_cancel| {
            component(ExtensionInputComponent::new(
                title,
                placeholder,
                on_submit,
                on_cancel,
                ExtensionInputOptions {
                    request_render: Some(Rc::new({
                        let ui = Rc::clone(&self.ui);
                        move || ui.request_render()
                    })),
                    timeout: timeout.map(|timeout| timeout as u64),
                    secret,
                },
            ))
        });
    }

    pub(super) fn show_editor_request(
        &self,
        title: &JsString,
        prefill: Option<&JsString>,
        respond: tokio::sync::oneshot::Sender<Option<JsString>>,
    ) {
        self.open_standard_extension_dialog(None, respond, Some, None, |on_submit, on_cancel| {
            component(ExtensionEditorComponent::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&self.ui))),
                self.keybindings.clone(),
                title,
                prefill,
                on_submit,
                on_cancel,
                crate::modes::interactive::components::extension_editor::ExtensionEditorOptions {
                    editor: EditorOptions::default(),
                    external_editor_command: Some(self.settings(
                        pi_coding_agent_core::core::settings_manager::SettingsManager::get_external_editor_command,
                    )),
                },
            ))
        });
    }

    pub(super) fn add_extension_terminal_input(
        &self,
        handler: TerminalInputHandler,
        respond: std::sync::mpsc::Sender<usize>,
    ) {
        let handler = Arc::new(handler);
        let registered: TerminalInputHandler = Arc::clone(&handler);
        let mode_id = self.ui_id.get();
        let id = self.ui.add_input_listener(Rc::new(move |data: &JsString| {
            let result = match crate::utils::uncaught::catch_panics(|| handler(data)) {
                Ok(result) => result,
                Err(payload) => {
                    let message = extension_terminal_input_error_message(payload.as_ref());
                    let error = js_format!("Extension terminal input handler failed: {}", message);
                    if let Some(mode) = with_mode(mode_id, |mode| mode) {
                        mode.show_error(error);
                    } else {
                        eprintln!(
                            "could not report extension terminal input failure after UI owner shutdown: {error:?}"
                        );
                    }
                    return TuiInputListenerResult::default();
                }
            };
            match result {
                Some(result) => TuiInputListenerResult {
                    consume: result.consume.unwrap_or(false),
                    data: result.data,
                },
                None => TuiInputListenerResult::default(),
            }
        }));
        self.terminal_input_listeners.borrow_mut().push((id, registered));
        let _ = respond.send(id);
    }

    pub(super) async fn runtime_new_session_request(
        &self,
        options: Option<crate::core::extensions::types::NewSessionOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) {
        self.clear_session_transition_status();
        let options = options.map(|options| {
            let setup = options.setup.map(crate::modes::extension_actions::adapt_session_setup);
            let with_session = options
                .with_session
                .map(crate::modes::extension_actions::adapt_with_session);
            crate::core::agent_session_runtime::NewSessionOptions {
                parent_session: options.parent_session,
                setup,
                with_session,
            }
        });
        let runtime = self.runtime.clone();
        let result = runtime
            .new_session(
                options.unwrap_or(crate::core::agent_session_runtime::NewSessionOptions {
                    parent_session: None,
                    setup: None,
                    with_session: None,
                }),
            )
            .await;
        let transition = match result {
            Ok(result) => Ok(SessionTransitionResult {
                cancelled: result.cancelled,
            }),
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to create session"), error),
        };
        let _ = respond.send(transition);
    }

    pub(super) async fn runtime_fork_request(
        &self,
        entry_id: JsString,
        options: Option<crate::core::extensions::types::ForkOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) -> Result<(), CallbackError> {
        let position = options.as_ref().and_then(|options| options.position).map_or(
            crate::core::agent_session_runtime::ForkPosition::Before,
            |position| match position {
                crate::core::extensions::types::ForkPosition::Before => {
                    crate::core::agent_session_runtime::ForkPosition::Before
                }
                crate::core::extensions::types::ForkPosition::At => {
                    crate::core::agent_session_runtime::ForkPosition::At
                }
            },
        );
        let with_session = options
            .and_then(|options| options.with_session)
            .map(crate::modes::extension_actions::adapt_with_session);
        let runtime = self.runtime.clone();
        let result = runtime.fork(&entry_id, position, with_session).await;
        let transition = match result {
            Ok(result) => {
                if !result.cancelled {
                    self.pending_compaction_summary_edit_id.borrow_mut().take();
                    self.live_compaction_display.borrow_mut().take();
                    self.editor()
                        .borrow_mut()
                        .set_text(&result.selected_text.unwrap_or_default())?;
                    self.show_status("Forked to new session");
                }
                Ok(SessionTransitionResult {
                    cancelled: result.cancelled,
                })
            }
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to fork session"), error),
        };
        let _ = respond.send(transition);
        Ok(())
    }

    /// Re-renders the chat after a tree navigation and offers the navigated-from text in an empty editor.
    pub(super) fn show_tree_navigation_result(&self, editor_text: Option<JsString>) -> Result<(), CallbackError> {
        self.pending_compaction_summary_edit_id.borrow_mut().take();
        self.live_compaction_display.borrow_mut().take();
        self.chat_container.borrow_mut().clear();
        self.render_initial_messages();
        if let Some(editor_text) = editor_text.filter(|text| !text.is_empty())
            && self.editor().borrow().get_text()?.trim().is_empty()
        {
            self.editor().borrow_mut().set_text(&editor_text)?;
        }
        self.show_status("Navigated to selected point");
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            tokio::task::spawn_local(mode.flush_compaction_queue(false));
        }
        Ok(())
    }

    pub(super) async fn runtime_navigate_tree_request(
        &self,
        entry_id: JsString,
        options: Option<crate::core::extensions::types::NavigateTreeOptions>,
        respond: tokio::sync::oneshot::Sender<Result<SessionTransitionResult, CallbackError>>,
    ) {
        let result = self
            .session()
            .navigate_tree(
                &entry_id,
                crate::core::agent_session::NavigateTreeOptions {
                    summarize: options.as_ref().and_then(|options| options.summarize),
                    custom_instructions: options.as_ref().and_then(|options| options.custom_instructions.clone()),
                    replace_instructions: options.as_ref().and_then(|options| options.replace_instructions),
                    label: options.as_ref().and_then(|options| options.label.clone()),
                },
            )
            .await;
        let transition = (|| match result {
            Ok(result) if result.cancelled => Ok(SessionTransitionResult { cancelled: true }),
            Ok(result) => {
                self.show_tree_navigation_result(result.editor_text)?;
                Ok(SessionTransitionResult { cancelled: false })
            }
            Err(error) => Err(CallbackError::from(error)),
        })();
        let _ = respond.send(transition);
    }

    pub(super) fn set_extension_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        let previous = self.custom_footer.borrow_mut().take();
        if let Some(previous) = previous {
            previous.borrow_mut().dispose();
        }
        match factory {
            Some(factory) => {
                let component_ref = self.build_footer_component(&factory);
                *self.custom_footer.borrow_mut() = Some(Rc::clone(&component_ref));
                self.footer_container.borrow_mut().clear();
                self.footer_container.borrow_mut().add_child(component_ref);
            }
            None => self.restore_footer(),
        }
        self.ui.request_render();
    }

    pub(super) fn set_default_extension_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        let previous = self.default_extension_footer.borrow_mut().take();
        if let Some(previous) = previous {
            previous.borrow_mut().dispose();
        }
        if let Some(factory) = factory {
            let component_ref = self.build_footer_component(&factory);
            *self.default_extension_footer.borrow_mut() = Some(component_ref);
        }
        if self.custom_footer.borrow().is_none() {
            self.restore_footer();
        }
        self.ui.request_render();
    }

    pub(super) fn restore_footer(&self) {
        let mut container = self.footer_container.borrow_mut();
        container.clear();
        if let Some(default) = self.default_extension_footer.borrow().clone() {
            container.add_child(default);
        } else if !self.defer_core_footer.get() {
            container.add_child(component(FooterHandle(Rc::clone(&self.footer))));
        }
    }

    pub(super) async fn finish_footer_rebind(&self) {
        if !self.defer_core_footer.get() {
            return;
        }
        // session_start queues footer updates. Apply them before allowing the core footer again.
        self.handle_ui_requests().await;
        self.defer_core_footer.set(false);
        if self.footer_container.borrow().children().is_empty() {
            self.restore_footer();
            self.ui.request_render();
        }
    }

    pub(super) fn new_extension_ui_tui(&self) -> ExtensionUiTui {
        ExtensionUiTui::new(Arc::new(InteractiveUiTuiBackend {
            mode_id: self.ui_id.get(),
            shared: Arc::clone(&self.ui_shared),
            sender: self.ui_sender.clone(),
        }))
    }

    pub(super) fn build_footer_component(&self, factory: &ExtensionUiFooterFactory) -> ComponentRef {
        let context = crate::core::extensions::types::ExtensionUiFooterContext {
            tui: self.new_extension_ui_tui(),
            theme: ExtensionUiTheme::Active,
            footer_data: (*self.footer_data_provider).clone(),
        };
        component(ExtensionComponentAdapter {
            inner: factory(context).into(),
        })
    }

    pub(super) fn extension_factory_context(&self) -> crate::core::extensions::types::ExtensionUiFactoryContext {
        crate::core::extensions::types::ExtensionUiFactoryContext {
            tui: self.new_extension_ui_tui(),
            theme: ExtensionUiTheme::Active,
            keybindings: self.keybindings.clone(),
        }
    }

    pub(super) fn set_extension_header(&self, factory: Option<ExtensionUiHeaderFactory>) -> Result<(), CallbackError> {
        let Some(built_in) = self.built_in_header.borrow().clone() else {
            return Ok(());
        };
        let custom = self.custom_header.borrow().clone();
        if let Some(custom) = &custom {
            dispose_extension_component(&custom.component);
        }
        let current = custom.as_ref().unwrap_or(&built_in);
        let index = self
            .header_container
            .borrow()
            .children()
            .iter()
            .position(|child| Rc::ptr_eq(child, &current.component));
        if let Some(factory) = factory {
            let header = factory(self.extension_factory_context())?;
            let mounted = MountedHeader {
                component: component(ExtensionComponentAdapter {
                    inner: header.component.into(),
                }),
                set_expanded: header.set_expanded,
            };
            *self.custom_header.borrow_mut() = Some(mounted.clone());
            self.apply_header_expansion(&mounted)?;
            if let Some(index) = index {
                self.header_container.borrow_mut().remove_child(&current.component);
                self.header_container
                    .borrow_mut()
                    .insert_child(index, mounted.component);
            } else {
                self.header_container.borrow_mut().insert_child(0, mounted.component);
            }
        } else {
            self.custom_header.borrow_mut().take();
            self.apply_header_expansion(&built_in)?;
            if let Some(index) = index {
                self.header_container.borrow_mut().remove_child(&current.component);
                self.header_container
                    .borrow_mut()
                    .insert_child(index, built_in.component);
            }
        }
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn apply_header_expansion(&self, header: &MountedHeader) -> Result<bool, CallbackError> {
        let Some(set_expanded) = &header.set_expanded else {
            return Ok(false);
        };
        set_expanded(self.tool_output_expanded.get())?;
        Ok(true)
    }

    pub(super) fn expand_active_header(&self) -> Result<bool, CallbackError> {
        let header = self
            .custom_header
            .borrow()
            .clone()
            .or_else(|| self.built_in_header.borrow().clone());
        match header {
            Some(header) => self.apply_header_expansion(&header),
            None => Ok(false),
        }
    }

    pub(super) fn show_extension_custom(
        &self,
        factory: LocalExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsValue>, CallbackError>>,
    ) -> Result<(), CallbackError> {
        let context = self.extension_factory_context();
        let respond = Arc::new(std::sync::Mutex::new(Some(respond)));
        let done_respond = Arc::clone(&respond);
        let overlay_handle_slot = Rc::new(RefCell::new(None));
        let done_overlay_handle_slot = Rc::clone(&overlay_handle_slot);
        let dialog_token = Arc::new(());
        let done_dialog_token = Arc::clone(&dialog_token);
        let mode = self.ui_id.get();
        let overlay = options.as_ref().and_then(|options| options.overlay).unwrap_or(false);
        let saved_text = self.editor().borrow().get_expanded_text()?;
        let done_text = saved_text.clone();
        let closed = Rc::new(Cell::new(false));
        let done_closed = closed.clone();
        let done = ExtensionUiDone::new(Rc::new(move |value| {
            if done_closed.replace(true) {
                return;
            }
            let respond = done_respond
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            with_mode(mode, |mode| {
                if overlay {
                    mode.close_extension_overlay(&done_overlay_handle_slot);
                } else {
                    mode.restore_custom_dialog_text(&done_text);
                    mode.close_extension_editor_dialog(&done_dialog_token);
                }
            });
            if let Some(respond) = respond {
                let _ = respond.send(Ok(value));
            }
        }));
        let pending = match factory(context, done.clone()) {
            Ok(pending) => pending,
            Err(error) => {
                // A synchronous factory error propagates before the async catch:
                // no mounting, restoration, or disposal occurs.
                respond_to_custom_dialog(&respond, Err(error.into()));
                return Ok(());
            }
        };
        tokio::task::spawn_local(async move {
            let result = pending.await;
            if closed.get() {
                return;
            }
            match result {
                Ok(inner) => {
                    with_mode(mode, |mode| {
                        mode.mount_extension_custom(inner.into(), options, dialog_token, overlay_handle_slot, done)
                    });
                }
                Err(error) => {
                    if !overlay {
                        with_mode(mode, |mode| mode.restore_custom_dialog_text(&saved_text));
                    }
                    respond_to_custom_dialog(&respond, Err(error.into()));
                }
            }
        });
        Ok(())
    }

    fn restore_custom_dialog_text(&self, text: &JsString) {
        self.editor()
            .borrow_mut()
            .set_text(text)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    pub(super) fn mount_extension_custom(
        &self,
        inner: Rc<dyn ExtensionUiComponent>,
        options: Option<ExtensionUiCustomOptions>,
        dialog_token: Arc<()>,
        overlay_handle_slot: Rc<RefCell<Option<OverlayHandle>>>,
        done: ExtensionUiDone,
    ) {
        let overlay = options.as_ref().and_then(|options| options.overlay).unwrap_or(false);
        let overlay_options = if overlay {
            options
                .as_ref()
                .and_then(|options| options.overlay_options.as_ref())
                .map(|resolve| resolve().into())
                .or_else(|| {
                    inner
                        .width()
                        .filter(|width| !matches!(width, pi_tui::tui::SizeValue::Absolute(0.0)))
                        .map(|width| OverlayOptions {
                            width: Some(width),
                            ..Default::default()
                        })
                })
        } else {
            None
        };
        let component_ref = component(ExtensionComponentAdapter {
            inner: Rc::clone(&inner),
        });
        if overlay {
            let overlay_handle = self.ui.show_overlay(component_ref, overlay_options);
            *overlay_handle_slot.borrow_mut() = Some(overlay_handle.clone());
            self.interaction
                .extension_overlays
                .borrow_mut()
                .push(ExtensionOverlayRegistration {
                    overlay: overlay_handle_slot,
                    component: Rc::clone(&inner),
                });
            let handle: Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle> =
                Rc::new(InteractiveOverlayHandle(overlay_handle));
            inner.on_overlay_handle(Rc::clone(&handle));
            if let Some(on_handle) = options.and_then(|options| options.on_handle) {
                on_handle(handle);
            }
        } else {
            let signal = options.as_ref().and_then(|options| options.inline_dismissal.as_ref());
            let dismiss: Rc<dyn Fn()> = Rc::new(move || done.call(None));
            let Ok(abort) = self.subscribe_extension_dialog_abort(signal, &dialog_token, &dismiss) else {
                dismiss();
                return;
            };
            self.open_extension_editor_dialog(ExtensionEditorDialog {
                token: dialog_token,
                component: component_ref,
                dispose: Rc::new(move || inner.dispose()),
                abort,
            });
        }
    }
}
