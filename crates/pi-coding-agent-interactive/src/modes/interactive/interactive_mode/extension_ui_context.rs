//! TUI-thread `ExtensionUiContext`, extension TUI backend and component adapters.

use super::*;

/// TUI-thread implementation of `ExtensionUiContext`.
pub(super) struct InteractiveUiContext {
    pub(super) id: usize,
    pub(super) sender: std::sync::mpsc::Sender<UiRequest>,
    pub(super) shared: Arc<UiShared>,
}

impl InteractiveUiContext {
    fn send(&self, request: UiRequest) {
        if self.sender.send(request).is_err() {
            // The TUI thread is gone; extension requests become no-ops, matching
            // the source's noOpUIContext after shutdown.
        }
    }

    /// Read or update live UI state before returning. The owner must not wait on its own queue.
    fn call_on_owner<T: Send + 'static>(&self, call: impl FnOnce(&InteractiveMode) -> T + Send + 'static) -> Option<T> {
        if std::thread::current().id() == self.shared.owner_thread {
            return with_mode(self.id, |mode| call(&mode));
        }
        let (respond, response) = std::sync::mpsc::channel();
        let request = UiRequest::CallOnOwner(Box::new(move |mode| {
            let _ = respond.send(call(mode));
        }));
        self.sender.send(request).ok()?;
        response.recv().ok()
    }

    fn update_state(
        &self,
        update: impl FnOnce(&InteractiveMode) -> Result<(), CallbackError> + Send + 'static,
    ) -> Result<(), CallbackError> {
        self.call_on_owner(update).unwrap_or(Ok(()))
    }

    fn request_abortable_dialog<T: Default + Send + 'static>(
        &self,
        opts: Option<&ExtensionUiDialogOptions>,
        request: impl FnOnce(Option<AbortSignal>, tokio::sync::oneshot::Sender<T>) -> UiRequest,
    ) -> BoxFuture<'_, Result<T, CallbackError>> {
        let signal = opts.and_then(|opts| opts.signal.clone());
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Box::pin(async { Ok(T::default()) });
        }
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(request(signal, respond));
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string())) })
    }
}

impl ExtensionUiContext for InteractiveUiContext {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Select {
            title: title.to_owned(),
            options: options.to_vec(),
            timeout: opts.and_then(|opts| opts.timeout),
            signal,
            respond,
        })
    }

    fn confirm<'a>(
        &'a self,
        title: &JsString,
        message: &JsString,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Confirm {
            title: title.to_owned(),
            message: message.to_owned(),
            timeout: opts.and_then(|opts| opts.timeout),
            signal,
            respond,
        })
    }

    fn input<'a>(
        &'a self,
        title: &JsString,
        placeholder: Option<&JsString>,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        self.request_abortable_dialog(opts, |signal, respond| UiRequest::Input {
            title: title.to_owned(),
            placeholder: placeholder.cloned(),
            timeout: opts.and_then(|opts| opts.timeout),
            secret: opts.and_then(|opts| opts.secret).unwrap_or(false),
            signal,
            respond,
        })
    }

    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.send(UiRequest::Notify {
            message: message.to_owned(),
            notify_type,
        });
        Ok(())
    }

    fn request_render(&self) {
        self.send(UiRequest::RequestRender);
    }

    fn on_terminal_input(&self, handler: TerminalInputHandler) -> Box<dyn Fn() + Send + Sync> {
        let (respond, receiver) = std::sync::mpsc::channel();
        self.send(UiRequest::AddTerminalInput { handler, respond });
        let id = receiver.recv().unwrap_or_default();
        let sender = self.sender.clone();
        Box::new(move || {
            let _ = sender.send(UiRequest::RemoveTerminalInput(id));
        })
    }

    fn set_status(&self, key: &JsString, text: Option<ExtensionStatus>) -> Result<(), CallbackError> {
        let key = key.to_owned();
        self.update_state(move |mode| {
            mode.set_extension_status(&key, text);
            Ok(())
        })
    }

    fn set_working_message(&self, message: Option<&JsString>) {
        self.send(UiRequest::SetWorkingMessage(message.cloned()));
    }

    fn set_working_visible(&self, visible: bool) {
        self.send(UiRequest::SetWorkingVisible(visible));
    }

    fn set_working_indicator(&self, options: Option<&WorkingIndicatorOptions>) {
        self.send(UiRequest::SetWorkingIndicator(options.cloned()));
    }

    fn set_hidden_thinking_label(&self, label: Option<&JsString>) {
        self.send(UiRequest::SetHiddenThinkingLabel(label.cloned()));
    }

    fn set_widget(
        &self,
        key: &JsString,
        content: Option<&[JsString]>,
        options: Option<&ExtensionWidgetOptions>,
    ) -> Result<(), CallbackError> {
        self.send(UiRequest::SetWidget {
            key: key.to_owned(),
            content: content.map(<[JsString]>::to_vec),
            placement: options
                .and_then(|options| options.placement)
                .unwrap_or(WidgetPlacement::AboveEditor),
        });
        Ok(())
    }

    fn set_widget_component(
        &self,
        key: &JsString,
        content: Option<ExtensionUiComponentFactory>,
        options: Option<&ExtensionWidgetOptions>,
    ) {
        self.send(UiRequest::SetWidgetComponent {
            key: key.to_owned(),
            content,
            placement: options
                .and_then(|options| options.placement)
                .unwrap_or(WidgetPlacement::AboveEditor),
        });
    }

    fn set_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        self.send(UiRequest::SetFooter(factory));
    }

    fn set_default_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        self.send(UiRequest::SetDefaultFooter(factory));
    }

    fn set_header(&self, factory: Option<ExtensionUiHeaderFactory>) -> Result<(), CallbackError> {
        self.call_on_owner(move |mode| mode.set_extension_header(factory))
            .ok_or_else(|| CallbackError::new("Interactive UI is not available"))?
    }

    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(UiRequest::Custom {
            factory,
            options,
            respond,
        });
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string()))? })
    }

    fn set_title(&self, title: &JsString) -> Result<(), CallbackError> {
        self.send(UiRequest::SetTitle(title.to_owned()));
        Ok(())
    }

    fn paste_to_editor(&self, text: &JsString) -> Result<(), CallbackError> {
        let paste = js_format!("\x1b[200~{}\x1b[201~", text);
        self.update_state(move |mode| {
            mode.editor().borrow_mut().handle_input(&paste);
            mode.ui.request_render();
            Ok(())
        })
    }

    fn set_editor_text(&self, text: &JsString) -> Result<(), CallbackError> {
        let text = text.to_owned();
        self.update_state(move |mode| {
            mode.editor().borrow_mut().set_text(&text)?;
            mode.ui.request_render();
            Ok(())
        })
    }

    fn get_editor_text(&self) -> Result<JsString, CallbackError> {
        self.call_on_owner(|mode| mode.editor().borrow().get_expanded_text())
            .unwrap_or_else(|| Ok(JsString::default()))
    }

    fn add_autocomplete_provider(&self, factory: ExtensionAutocompleteProviderFactory) {
        self.send(UiRequest::AddAutocompleteProvider(factory));
    }

    fn set_editor_component(&self, factory: Option<ExtensionEditorFactory>) {
        self.update_state(move |mode| mode.set_custom_editor_component(factory))
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn get_editor_component(&self) -> Option<ExtensionEditorFactory> {
        self.call_on_owner(|mode| mode.editor_component_factory.borrow().clone())
            .flatten()
    }

    fn editor<'a>(
        &'a self,
        title: &JsString,
        prefill: Option<&JsString>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        self.send(UiRequest::Editor {
            title: title.to_owned(),
            prefill: prefill.cloned(),
            respond,
        });
        Box::pin(async move { receiver.await.map_err(|error| CallbackError::new(error.to_string())) })
    }

    fn get_all_themes(&self) -> Vec<ThemeInfo> {
        crate::modes::interactive::theme::get_available_themes_with_paths()
            .unwrap_or_else(|error| {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message())
            })
            .into_iter()
            .map(|info| crate::core::extensions::types::ThemeInfo {
                name: info.name,
                path: info.path,
            })
            .collect()
    }

    fn get_theme(&self, name: &JsString) -> Option<Arc<Theme>> {
        crate::modes::interactive::theme::get_theme_by_name(name)
    }

    fn set_theme(&self, name: &JsString) -> ThemeSetResult {
        with_mode(self.id, |mode| mode.set_theme_name(name)).unwrap_or(ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        })
    }

    fn set_theme_object(&self, theme: Arc<Theme>) -> ThemeSetResult {
        with_mode(self.id, |mode| mode.set_theme_instance(theme)).unwrap_or(ThemeSetResult {
            success: false,
            error: Some("UI not available".into()),
        })
    }

    fn get_tools_expanded(&self) -> bool {
        self.call_on_owner(|mode| mode.tool_output_expanded.get())
            .unwrap_or(false)
    }

    fn set_tools_expanded(&self, expanded: bool) {
        self.update_state(move |mode| mode.set_tools_expanded(expanded))
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn theme(&self) -> Result<Arc<Theme>, CallbackError> {
        crate::modes::interactive::theme::try_current_theme()
            .map_err(|error| CallbackError::from_error(error.message(), error))
    }
}

// Factories delivered through UiRequest stay Send + Sync; direct UI-thread factories need not.
pub(super) type LocalExtensionUiCustomFactory = Rc<
    dyn Fn(
        crate::core::extensions::ExtensionUiFactoryContext,
        ExtensionUiDone,
    ) -> crate::core::extensions::ExtensionUiCustomResult,
>;

/// Thread-safe TUI handle passed to extension component factories.
pub(super) struct InteractiveUiTuiBackend {
    pub(super) mode_id: usize,
    pub(super) shared: Arc<UiShared>,
    pub(super) sender: std::sync::mpsc::Sender<UiRequest>,
}

impl ExtensionUiTuiBackend for InteractiveUiTuiBackend {
    fn read_clipboard_image(&self) -> Result<pi_ai::types::ImageContent, JsString> {
        #[cfg(test)]
        return self
            .shared
            .question_clipboard_image
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "No image in clipboard".into());
        #[cfg(not(test))]
        crate::utils::clipboard_image::read_processed_clipboard_image()
    }

    fn full_redraws(&self) -> Option<usize> {
        with_mode(self.mode_id, |mode| match mode.ui.renderer() {
            Renderer::Main(tui) => tui.full_redraws(),
        })
    }

    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        with_mode(self.mode_id, |mode| {
            pi_tui::components::editor::EditorHost::create_fixed_cell(&InteractiveTuiHost(Rc::clone(&mode.ui)))
        })
        .expect("extension fixed cells must be created on the owning live UI thread")
    }

    fn show_overlay(
        &self,
        inner: Box<dyn ExtensionUiComponent>,
        options: Option<crate::core::extensions::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle> {
        with_mode(self.mode_id, |mode| {
            let component = component(ExtensionComponentAdapter { inner: inner.into() });
            Rc::new(InteractiveOverlayHandle(
                mode.ui.show_overlay(component, options.map(Into::into)),
            )) as Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>
        })
        .expect("extension overlays must be created on the owning live UI thread")
    }

    fn request_render(&self) {
        let _ = self.sender.send(UiRequest::RequestRender);
    }

    fn request_component_render(&self, component_identity: usize) {
        let _ = self.sender.send(UiRequest::RequestComponentRender(component_identity));
    }

    fn request_render_force(&self) {
        let _ = self.sender.send(UiRequest::RequestRenderForce);
    }

    fn stop(&self) -> Result<(), CallbackError> {
        with_mode(self.mode_id, |mode| mode.ui.stop()).expect("extension TUI stop requires the owning live UI thread")
    }

    fn start(&self) -> Result<(), CallbackError> {
        with_mode(self.mode_id, |mode| mode.ui.start()).expect("extension TUI start requires the owning live UI thread")
    }

    fn terminal_rows(&self) -> usize {
        self.shared.rows.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn terminal_columns(&self) -> usize {
        self.shared.columns.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Extension widget content: string lines or a factory-built component.
pub(super) enum ExtensionWidget {
    Lines(Vec<JsString>),
    Component(ComponentRef),
}

/// Maximum widget lines before the truncation marker (source `MAX_WIDGET_LINES`).
pub(super) const MAX_WIDGET_LINES: usize = 10;

/// Adapts a UI-local extension component to the `pi-tui` component contract.
pub(super) struct ExtensionComponentAdapter {
    pub(super) inner: Rc<dyn ExtensionUiComponent>,
}

/// Source `tui.ts` overlay handle, without moving its `Rc` state off-thread.
pub(super) struct InteractiveOverlayHandle(pub(super) OverlayHandle);

impl crate::core::extensions::ExtensionUiOverlayHandle for InteractiveOverlayHandle {
    fn hide(&self) {
        self.0.hide();
    }
    fn set_hidden(&self, hidden: bool) {
        self.0.set_hidden(hidden);
    }
    fn is_hidden(&self) -> bool {
        self.0.is_hidden()
    }
    fn focus(&self) {
        self.0.focus();
    }
    fn unfocus(&self) {
        self.0.unfocus();
    }
    fn unfocus_to(&self, target: Option<ComponentRef>) {
        self.0.unfocus_to(target);
    }
    fn is_focused(&self) -> bool {
        self.0.is_focused()
    }
}

impl Focusable for ExtensionComponentAdapter {
    fn focused(&self) -> bool {
        self.inner.focused() == Some(true)
    }

    fn set_focused(&mut self, focused: bool) {
        self.inner.set_focused(focused);
    }
}

impl Component for ExtensionComponentAdapter {
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        self.inner.focused()?;
        Some(self)
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.inner.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        self.inner.handle_input(data);
    }

    fn invalidate(&mut self) {
        self.inner.invalidate();
    }

    fn dispose(&mut self) {
        self.inner.dispose();
    }

    fn wants_input(&self) -> bool {
        self.inner.wants_input()
    }

    fn wants_key_release(&self) -> bool {
        self.inner.wants_key_release()
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
