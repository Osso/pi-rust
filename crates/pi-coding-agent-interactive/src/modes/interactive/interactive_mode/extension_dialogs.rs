use super::*;

impl InteractiveMode {
    pub(super) fn reset_extension_ui(&self) -> Result<(), CallbackError> {
        self.clear_extension_editor_dialogs();
        self.restore_editor();
        self.clear_extension_overlays();
        self.clear_extension_terminal_input_listeners();
        self.set_extension_footer(None);
        self.set_default_extension_footer(None);
        self.set_extension_header(None)?;
        self.clear_extension_widgets();
        self.footer_data_provider.clear_extension_statuses();
        self.footer.borrow_mut().invalidate();
        self.autocomplete_provider_wrappers.borrow_mut().clear();
        self.set_custom_editor_component(None)?;
        self.setup_autocomplete_provider();
        self.default_editor.borrow_mut().on_extension_shortcut = None;
        self.update_terminal_title();
        *self.interaction.working_message.borrow_mut() = None;
        self.interaction.working_visible.set(true);
        self.set_working_indicator(None);
        *self.interaction.hidden_thinking_label.borrow_mut() = "Thinking...".into();
        Ok(())
    }

    pub(super) fn open_extension_editor_dialog(&self, dialog: ExtensionEditorDialog) {
        if self.extension_editor_dialogs.borrow().is_empty() {
            let restore = crate::modes::interactive::editor_dialog_restore::capture_editor_dialog_restore(
                Rc::clone(&self.editor_container),
                Rc::clone(&self.ui),
            );
            *self.interaction.restore_extension_editor_slot.borrow_mut() = Some(restore);
        }
        self.extension_editor_dialogs.borrow_mut().push(dialog);
        self.show_top_extension_editor_dialog();
    }

    pub(super) fn close_extension_editor_dialog(&self, token: &Arc<()>) {
        let dialog = {
            let mut dialogs = self.extension_editor_dialogs.borrow_mut();
            let Some(index) = dialogs.iter().position(|dialog| Arc::ptr_eq(&dialog.token, token)) else {
                return;
            };
            dialogs.remove(index)
        };
        drop(dialog.abort);
        (dialog.dispose)();
        if self.extension_editor_dialogs.borrow().is_empty() {
            let restore = self.interaction.restore_extension_editor_slot.borrow_mut().take();
            if let Some(restore) = restore {
                restore();
            }
        } else {
            self.show_top_extension_editor_dialog();
        }
    }

    pub(super) fn abort_extension_editor_dialog(&self, token: &Arc<()>) {
        let on_cancel = self
            .extension_editor_dialogs
            .borrow()
            .iter()
            .find(|dialog| Arc::ptr_eq(&dialog.token, token))
            .and_then(|dialog| dialog.abort.as_ref())
            .map(|abort| Rc::clone(&abort.on_cancel));
        if let Some(on_cancel) = on_cancel {
            on_cancel();
        }
    }

    pub(super) fn clear_extension_editor_dialogs(&self) {
        let dialogs = std::mem::take(&mut *self.extension_editor_dialogs.borrow_mut());
        for dialog in dialogs.into_iter().rev() {
            drop(dialog.abort);
            (dialog.dispose)();
        }
        let restore = self.interaction.restore_extension_editor_slot.borrow_mut().take();
        if let Some(restore) = restore {
            restore();
        }
    }

    pub(super) fn show_top_extension_editor_dialog(&self) {
        let top = self
            .extension_editor_dialogs
            .borrow()
            .last()
            .map(|dialog| Rc::clone(&dialog.component));
        if let Some(top) = top {
            self.editor_container.borrow_mut().clear();
            self.editor_container.borrow_mut().add_child(Rc::clone(&top));
            self.ui.set_focus(Some(top));
            self.ui.request_render();
        }
    }

    pub(super) fn extension_editor_dialog_disposer(component: ComponentRef) -> Rc<dyn Fn()> {
        Rc::new(move || Self::dispose_extension_editor_component(Rc::clone(&component)))
    }

    pub(super) fn dispose_extension_editor_component(component: ComponentRef) {
        // A dialog can close from its own input callback while that component is borrowed.
        let Ok(mut component) = component.try_borrow_mut() else {
            tokio::task::spawn_local(async move {
                component.borrow_mut().dispose();
            });
            return;
        };
        component.dispose();
    }

    pub(super) fn close_extension_overlay(&self, overlay: &Rc<RefCell<Option<OverlayHandle>>>) {
        let registration = {
            let mut registrations = self.interaction.extension_overlays.borrow_mut();
            let Some(index) = registrations
                .iter()
                .position(|registration| Rc::ptr_eq(&registration.overlay, overlay))
            else {
                return;
            };
            registrations.remove(index)
        };
        Self::dispose_extension_overlay(&registration);
    }

    pub(super) fn clear_extension_overlays(&self) {
        let registrations = std::mem::take(&mut *self.interaction.extension_overlays.borrow_mut());
        for registration in registrations.into_iter().rev() {
            Self::dispose_extension_overlay(&registration);
        }
    }

    pub(super) fn dispose_extension_overlay(registration: &ExtensionOverlayRegistration) {
        let overlay = registration.overlay.borrow_mut().take();
        if let Some(overlay) = overlay {
            overlay.hide();
        }
        registration.component.dispose();
    }
}
