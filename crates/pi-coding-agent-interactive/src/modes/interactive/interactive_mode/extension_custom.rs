use super::*;

type CustomDialogResponse = Result<Option<JsValue>, CallbackError>;
type CustomDialogResponder = Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<CustomDialogResponse>>>>;

fn respond_to_custom_dialog(respond: &CustomDialogResponder, result: CustomDialogResponse) {
    if let Some(respond) = respond.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
        let _ = respond.send(result);
    }
}

impl InteractiveMode {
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
