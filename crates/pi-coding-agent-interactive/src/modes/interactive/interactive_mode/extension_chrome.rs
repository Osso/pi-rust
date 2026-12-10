use super::*;

impl InteractiveMode {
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
}
