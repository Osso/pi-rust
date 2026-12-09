use super::*;

impl InteractiveMode {
    /// The editor currently mounted in the editor container.
    pub(super) fn editor(&self) -> Rc<RefCell<dyn EditorComponent>> {
        Rc::clone(&self.editor.borrow())
    }

    pub(super) fn settings<R>(&self, f: impl FnOnce(&crate::core::settings_manager::SettingsManager) -> R) -> R {
        f(&self.session().settings_manager())
    }

    pub(super) fn cwd(&self) -> JsString {
        self.session().cwd().to_owned()
    }

    pub(super) fn markdown_theme(&self) -> Rc<dyn pi_tui::components::markdown::MarkdownTheme> {
        let indent =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_code_block_indent);
        Rc::new(SettingsMarkdownTheme {
            inner: Rc::from(crate::modes::interactive::theme::get_markdown_theme()),
            code_block_indent: indent,
        })
    }

    /// Relabels every displayed assistant message and the streaming one.
    pub(super) fn apply_hidden_thinking_label(&self, label: Option<JsString>) {
        let label = label.unwrap_or_else(|| "Thinking...".into());
        *self.interaction.hidden_thinking_label.borrow_mut() = label.clone();
        let children = self.chat_container.borrow().children().to_vec();
        let streaming = self.interaction.streaming_component.borrow().clone();
        for child in children.iter().chain(streaming.iter()) {
            if let Some(component) = child
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
            {
                component.set_hidden_thinking_label(label.clone());
            }
        }
        self.ui.request_render();
    }

    pub(super) fn update_output_padding(&self, padding: u8) {
        self.settings_mut(|settings| settings.set_output_pad(padding));
        // A trusted project value still overrides the saved global one.
        let output_pad =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_output_pad) as usize;
        self.interaction.output_pad.set(output_pad);
        if let Some(streaming) = self.interaction.streaming_component.borrow().as_ref()
            && let Some(component) = streaming
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<AssistantMessageComponent>())
        {
            component.set_output_pad(output_pad);
        }
        self.rebuild_chat_from_messages();
    }

    pub(super) fn output_pad(&self) -> usize {
        self.interaction.output_pad.get()
    }

    pub(super) fn rebuild_root_compositor(&self) {
        self.transcript_tail_region.borrow_mut().take();
        self.status_render_region.borrow_mut().take();
        let transcript_tail_ref = component(SharedContainer(Rc::clone(&self.transcript_tail_container)));
        let status_ref = component(SharedContainer(Rc::clone(&self.status_container)));
        let tail_region = self.ui.create_flow_render_region(Rc::clone(&transcript_tail_ref));
        let status_region = self.ui.create_render_region(Rc::clone(&status_ref));
        let tail_region = tail_region.map(Rc::new);
        let status_region = status_region.map(Rc::new);
        *self.transcript_tail_region.borrow_mut() = tail_region.clone();
        *self.status_render_region.borrow_mut() = status_region.clone();

        let on_transcript_tail_layout: Rc<dyn Fn(pi_tui::tui::FlowRenderRegionLayout)> = match tail_region {
            Some(region) => Rc::new(move |layout| region.place(layout)),
            None => Rc::new(|_| {}),
        };
        let on_status_layout: Rc<dyn Fn(pi_tui::tui::RenderRegionRect)> = match status_region {
            Some(region) => Rc::new(move |rect| region.place(rect)),
            None => Rc::new(|_| {}),
        };
        let widget_above_ref = component(SharedContainer(Rc::clone(&self.widget_container_above)));
        // Widgets above the editor get a component render region.
        let on_widget_above_layout = self
            .ui
            .create_render_region(Rc::clone(&widget_above_ref))
            .map(|region| Rc::new(move |rect| region.place(rect)) as Rc<dyn Fn(pi_tui::tui::RenderRegionRect)>);
        let height_ui = Rc::clone(&self.ui);
        let mode_id = self.ui_id.get();
        let root = create_interactive_root_compositor(InteractiveRootCompositorOptions {
            get_height: Rc::new(move || height_ui.terminal().borrow().rows()),
            header: component(SharedContainer(Rc::clone(&self.header_container))),
            loaded_resources: component(SharedContainer(Rc::clone(&self.loaded_resources_container))),
            chat: component(
                crate::modes::interactive::components::render_region_container::SharedRenderRegionContainer(Rc::clone(
                    &self.chat_container,
                )),
            ),
            transcript_tail: transcript_tail_ref,
            pending_messages: component(SharedContainer(Rc::clone(&self.pending_messages_container))),
            on_transcript_tail_layout,
            status: status_ref,
            widget_above: widget_above_ref,
            editor: component(SharedContainer(Rc::clone(&self.editor_container))),
            widget_below: component(SharedContainer(Rc::clone(&self.widget_container_below))),
            footer: component(SharedContainer(Rc::clone(&self.footer_container))),
            on_status_layout,
            on_chat_layout: {
                let chat = Rc::clone(&self.chat_container);
                Rc::new(move |rect| chat.borrow_mut().place(rect))
            },
            on_widget_above_layout,
            on_editor_layout: Rc::new(move |rect| {
                with_mode(mode_id, |mode| mode.handle_editor_layout(rect));
            }),
        });
        *self.root_compositor.borrow_mut() = Some(component(root));
    }

    /// `handleEditorLayout`: positions the currently installed editor, not the one present at mount.
    pub(super) fn handle_editor_layout(&self, rect: pi_tui::tui::RenderRegionRect) {
        let editor = self.editor();
        let mounted = self
            .editor_container
            .borrow()
            .children()
            .iter()
            .any(|child| Rc::ptr_eq(child, &self.editor_handle.borrow()));
        if !mounted {
            crate::modes::interactive::working_editor::clear_working_editor_position(&mut *editor.borrow_mut());
            return;
        }
        crate::modes::interactive::working_editor::position_working_editor(
            &mut *editor.borrow_mut(),
            rect.row,
            rect.col,
        );
    }

    pub(super) fn mount_interactive_tui(&self) {
        self.rebuild_root_compositor();
        if let Some(root) = self.root_compositor.borrow().clone() {
            self.ui.add_child(root);
        }
    }

    pub(super) fn update_terminal_current_directory(&self) {
        let cwd = self.cwd();
        if self.terminal_current_directory.borrow().as_ref() == Some(&cwd) {
            return;
        }
        *self.terminal_current_directory.borrow_mut() = Some(cwd.clone());
        let sequence = crate::utils::terminal_current_directory::format_terminal_current_directory_sequence(&cwd)
            .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
        let terminal = self.ui.terminal();
        terminal.borrow_mut().write(&JsString::from(&sequence));
    }

    pub(super) fn update_terminal_title(&self) {
        let title = terminal_title(self.session().session_name().as_ref(), &self.cwd());
        self.ui.terminal().borrow_mut().set_title(&title);
    }

    /// `getStartupExpansionState`.
    pub(super) fn startup_expansion_state(&self) -> bool {
        self.options.verbose || self.tool_output_expanded.get()
    }

    pub(super) fn show_status(&self, message: impl Into<JsString>) {
        let message = display_message(&message.into());
        let last = self.chat_container.borrow().children().last().cloned();
        let second_last = {
            let container = self.chat_container.borrow();
            let children = container.children();
            children.get(children.len().saturating_sub(2)).cloned()
        };
        let last_status_text = self.interaction.last_status_text.borrow().clone();
        let last_status_spacer = self.interaction.last_status_spacer.borrow().clone();
        if let (Some(last), Some(second_last), Some(last_text), Some(last_spacer)) =
            (last, second_last, last_status_text, last_status_spacer)
            && Rc::ptr_eq(&last, &last_text)
            && Rc::ptr_eq(&second_last, &last_spacer)
        {
            if let Some(text) = last
                .borrow_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Text>())
            {
                text.set_text(with_theme(|theme| theme.fg(ThemeColor::Dim, &message)));
            }
            self.ui.request_render();
            return;
        }

        let spacer = component(Spacer::new(1));
        let text = component(Text::new(with_theme(|theme| theme.fg(ThemeColor::Dim, &message)), 1, 0));
        {
            let mut chat = self.chat_container.borrow_mut();
            chat.add_child(Rc::clone(&spacer));
            chat.add_child(Rc::clone(&text));
        }
        *self.interaction.last_status_spacer.borrow_mut() = Some(spacer);
        *self.interaction.last_status_text.borrow_mut() = Some(text);
        self.ui.request_render();
    }

    pub(super) fn show_config_file_errors(&self) {
        if let Some(error) = self.session().model_registry().get_error() {
            self.show_error(&js_format!("models.json error: {}", error));
        }
        if let Some(error) = self.keybindings.get_error() {
            self.show_error(&js_format!(
                "keybindings.json error: {}; using default keybindings",
                error
            ));
        }
    }

    pub(super) fn show_extension_error(&self, extension_path: &JsString, error: &JsString, stack: Option<&str>) {
        let message = display_message(&js_format!("Extension \"{}\" error: {}", extension_path, error));
        self.chat_container.borrow_mut().add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Error, &message)),
            1,
            0,
        )));
        if let Some(stack) = stack {
            let stack_lines: Vec<JsString> = stack
                .split('\n')
                .skip(1)
                .map(|line| {
                    let trimmed = pi_js_compat::string::js_trim(line);
                    with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("  {}", trimmed)))
                })
                .collect();
            let stack_text = JsString::join(stack_lines, "\n");
            if !stack_text.is_empty() {
                self.chat_container
                    .borrow_mut()
                    .add_child(component(Text::new(stack_text, 1, 0)));
            }
        }
        self.ui.request_render();
    }

    pub(super) fn show_error(&self, message: impl Into<JsString>) {
        let message = display_message(&message.into());
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let text = component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Error, &js_format!("Error: {}", message))),
            self.output_pad(),
            0,
        ));
        self.chat_container.borrow_mut().add_child(text);
        self.ui.request_render();
    }

    pub(super) fn show_warning(&self, message: impl Into<JsString>) {
        let message = display_message(&message.into());
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let text = component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Warning, &js_format!("Warning: {}", message))),
            1,
            0,
        ));
        self.chat_container.borrow_mut().add_child(text);
        self.ui.request_render();
    }

    /// An in-memory theme also stops terminal auto-sync.
    pub(super) fn set_theme_instance(&self, theme: Arc<Theme>) -> ThemeSetResult {
        let result = self.theme_controller.borrow_mut().set_theme_instance(theme);
        self.update_editor_border_color();
        ThemeSetResult {
            success: result.success,
            error: result.error,
        }
    }

    pub(super) fn set_theme_name(&self, name: &JsString) -> ThemeSetResult {
        let result = self.theme_controller.borrow_mut().set_theme_name(name, false);
        if result.success {
            self.settings_mut(|settings| {
                if settings.get_theme() != Some(name) {
                    settings.set_theme(name);
                }
            });
            self.update_editor_border_color();
        }
        ThemeSetResult {
            success: result.success,
            error: result.error,
        }
    }

    pub(super) fn settings_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::core::settings_manager::SettingsManager) -> R,
    ) -> R {
        f(&mut self.session().settings_manager())
    }
}

/// `<app> - [<session name> - ]<cwd basename>`, with control characters shown as spaces so the
/// title text cannot end the title sequence early.
pub(super) fn terminal_title(session_name: Option<&JsString>, cwd: &JsString) -> JsString {
    let app_title = &crate::config::package_config().app_title;
    let basename = node_basename(cwd);
    let title = match session_name {
        Some(name) => js_format!("{} - {} - {}", app_title, name, basename),
        None => js_format!("{} - {}", app_title, basename),
    };
    pi_tui::utils::blank_control_characters(&title)
}

/// Status, warning and error lines carry text from providers, tools, paths and extensions:
/// drop terminal escape sequences and control characters (keeping tabs and line feeds) so the
/// text cannot drive the terminal.
fn display_message(message: &JsString) -> JsString {
    crate::core::tools::render_utils::normalize_display_text(message)
}
