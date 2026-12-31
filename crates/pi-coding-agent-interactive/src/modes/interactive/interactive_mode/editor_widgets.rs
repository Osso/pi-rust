use super::*;

/// Callbacks of the default editor that a custom extension editor takes over.
struct InheritedEditorHooks {
    on_submit: Option<pi_tui::components::editor::EditorCallback>,
    on_change: Option<pi_tui::components::editor::EditorCallback>,
    on_escape: Option<Rc<dyn Fn()>>,
    on_ctrl_d: Option<Rc<dyn Fn()>>,
    on_paste_image: Option<Rc<dyn Fn()>>,
    action_handlers: IndexMap<JsString, crate::modes::interactive::components::custom_editor::AppActionHandler>,
}

impl InheritedEditorHooks {
    fn capture(default_editor: &mut CustomEditor) -> Self {
        Self {
            on_submit: default_editor.editor_mut().on_submit.clone(),
            on_change: default_editor.editor_mut().on_change.clone(),
            on_escape: default_editor.on_escape.clone(),
            on_ctrl_d: default_editor.on_ctrl_d.clone(),
            on_paste_image: default_editor.on_paste_image.clone(),
            action_handlers: default_editor.action_handlers.clone(),
        }
    }

    /// Submit/change always come from the default editor; the other hooks only fill gaps the
    /// extension editor left, and extension shortcuts forward to the default editor's handler.
    fn apply_to(self, custom: &mut CustomEditor, default_editor: &Rc<RefCell<CustomEditor>>) {
        custom.editor_mut().on_submit = self.on_submit;
        custom.editor_mut().on_change = self.on_change;
        custom.on_escape = custom.on_escape.take().or(self.on_escape);
        custom.on_ctrl_d = custom.on_ctrl_d.take().or(self.on_ctrl_d);
        custom.on_paste_image = custom.on_paste_image.take().or(self.on_paste_image);
        if custom.on_extension_shortcut.is_none() {
            let default_editor = Rc::clone(default_editor);
            custom.on_extension_shortcut = Some(Rc::new(move |data| {
                let shortcut = default_editor.borrow().on_extension_shortcut.clone();
                shortcut.is_some_and(|shortcut| shortcut(data))
            }));
        }
        custom.action_handlers.extend(self.action_handlers);
    }
}

impl InteractiveMode {
    /// `getAutocompleteSourceTag`.
    pub(super) fn get_autocomplete_source_tag(source_info: Option<&SourceInfo>) -> Option<JsString> {
        let source_info = source_info?;
        let scope_prefix = match source_info.scope {
            SourceScope::User => "u",
            SourceScope::Project => "p",
            SourceScope::Temporary => "t",
        };
        let source = source_info.source.trim();
        if ["auto", "local", "cli"].iter().any(|tag| source == *tag) {
            return Some((scope_prefix.to_owned()).into());
        }
        if source.starts_with("npm:") {
            return Some(js_format!("{}:{}", scope_prefix, source));
        }
        if let Some(git_source) = parse_git_url(&source) {
            let reference = git_source
                .reference
                .map(|reference| js_format!("@{}", reference))
                .unwrap_or_default();
            return Some(js_format!(
                "{}:git:{}/{}{}",
                scope_prefix,
                git_source.host,
                git_source.path,
                reference
            ));
        }
        Some((scope_prefix.to_owned()).into())
    }

    /// `prefixAutocompleteDescription`.
    pub(super) fn prefix_autocomplete_description(
        description: Option<&JsString>,
        source_info: Option<&SourceInfo>,
    ) -> Option<JsString> {
        let Some(tag) = Self::get_autocomplete_source_tag(source_info) else {
            return description.cloned();
        };
        Some(if let Some(description) = description {
            js_format!("[{}] {}", tag, description)
        } else {
            js_format!("[{}]", tag)
        })
    }

    /// `createBaseAutocompleteProvider`.
    pub(super) fn create_base_autocomplete_provider(&self) -> Rc<dyn AutocompleteProvider> {
        let mut commands: Vec<CommandEntry> = Vec::new();
        let builtin_commands = crate::core::slash_commands::builtin_slash_commands();
        let builtin_names: HashSet<JsString> = builtin_commands
            .iter()
            .map(|command| JsString::from(command.name))
            .collect();
        self.append_builtin_autocomplete_commands(&mut commands, builtin_commands);

        let extension_commands: Vec<_> = self
            .session()
            .extension_runner()
            .get_registered_commands()
            .into_iter()
            .filter(|command| !builtin_names.contains(&command.invocation_name))
            .collect();
        let mut taken_command_names = builtin_names;
        taken_command_names.extend(extension_commands.iter().map(|command| command.invocation_name.clone()));
        let templates = self.session().prompt_templates();
        for template in templates
            .into_iter()
            .filter(|template| !taken_command_names.contains(&template.name))
        {
            let mut slash = SlashCommand::new(&template.name);
            slash.description =
                Self::prefix_autocomplete_description(Some(&template.description), Some(&template.source_info));
            slash.argument_hint = template.argument_hint;
            commands.push(CommandEntry::Command(slash));
        }

        for command in extension_commands {
            let mut slash = SlashCommand::new(&command.invocation_name);
            slash.description =
                Self::prefix_autocomplete_description(command.description.as_ref(), Some(&command.source_info));
            if let Some(completions) = command.get_argument_completions.clone() {
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    completions(prefix)
                        .and_then(|items| {
                            items
                                .map(|items| {
                                    items
                                        .into_iter()
                                        .map(|item| {
                                            autocomplete_item_from_value(&item)
                                                .ok_or_else(|| JsString::from("Invalid extension argument completion"))
                                        })
                                        .collect::<Result<Vec<_>, _>>()
                                })
                                .transpose()
                        })
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error))
                }));
            }
            commands.push(CommandEntry::Command(slash));
        }

        if self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_enable_skill_commands) {
            let skills = self.session().resource_loader().get_skills();
            for skill in skills.skills {
                let mut slash = SlashCommand::new(js_format!("skill:{}", skill.name));
                slash.description =
                    Self::prefix_autocomplete_description(Some(&skill.description), Some(&skill.source_info));
                commands.push(CommandEntry::Command(slash));
            }
        }

        Rc::new(CombinedAutocompleteProvider::new(
            commands,
            self.cwd(),
            self.fd_path.borrow().clone(),
        ))
    }

    fn append_builtin_autocomplete_commands(
        &self,
        commands: &mut Vec<CommandEntry>,
        builtin_commands: Vec<crate::core::slash_commands::BuiltinSlashCommand>,
    ) {
        for command in builtin_commands {
            let mut slash = SlashCommand::new(command.name);
            slash.description = Some(command.description);
            slash.argument_hint = command.argument_hint.map(JsString::from);
            if command.name == "cd" {
                slash.argument_hint = Some(JsString::from("<path>"));
                let cwd = self.cwd();
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    Some(get_directory_completions(prefix, &cwd))
                }));
            }
            if command.name == "model" {
                let session = self.session();
                slash.get_argument_completions = Some(Box::new(move |prefix: &JsString| {
                    let scoped = session.scoped_models();
                    let models = list_selectable_models(session.model_registry(), &scoped)
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error));
                    model_argument_completions(&models, prefix)
                }));
            }
            commands.push(CommandEntry::Command(slash));
        }
    }

    /// `setupAutocompleteProvider`.
    pub(super) fn setup_autocomplete_provider(&self) {
        let mut provider = self.create_base_autocomplete_provider();
        for factory in self.autocomplete_provider_wrappers.borrow().iter() {
            provider = factory(Rc::clone(&provider));
        }
        *self.autocomplete_provider.borrow_mut() = Some(Rc::clone(&provider));
        self.default_editor
            .borrow_mut()
            .set_autocomplete_provider(Rc::clone(&provider));
        let current = self.editor();
        let is_default = Rc::ptr_eq(
            &current,
            &(self.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>),
        );
        if !is_default {
            current.borrow_mut().set_autocomplete_provider(provider);
        }
    }

    /// `setCustomEditorComponent`.
    pub(super) fn set_custom_editor_component(
        &self,
        factory: Option<ExtensionEditorFactory>,
    ) -> Result<(), CallbackError> {
        *self.editor_component_factory.borrow_mut() = factory.clone();

        let current_text = self.editor().borrow().get_expanded_text()?;
        let dialog_open = !self.extension_editor_dialogs.borrow().is_empty();
        crate::modes::interactive::working_editor::clear_working_editor(&mut *self.editor().borrow_mut());
        if !dialog_open {
            self.editor_container.borrow_mut().clear();
        }

        let next_editor: Rc<RefCell<dyn EditorComponent>> = if let Some(factory) = factory {
            self.create_custom_editor(factory, &current_text)?
        } else {
            self.default_editor.borrow_mut().set_text(&current_text);
            self.default_editor.clone()
        };

        let handle: ComponentRef = component(AnyEditorHandle(Rc::clone(&next_editor)));
        *self.editor.borrow_mut() = next_editor;
        *self.editor_handle.borrow_mut() = Rc::clone(&handle);
        if dialog_open {
            let mode_id = self.ui_id.get();
            *self.interaction.restore_extension_editor_slot.borrow_mut() = Some(Rc::new(move || {
                with_mode(mode_id, |mode| mode.restore_editor());
            }));
        } else {
            self.editor_container.borrow_mut().add_child(Rc::clone(&handle));
            self.ui.set_focus(Some(handle));
        }
        self.update_editor_border_color();
        self.sync_working_editor_state();
        self.ui.request_render();
        Ok(())
    }

    fn create_custom_editor(
        &self,
        factory: ExtensionEditorFactory,
        current_text: &JsString,
    ) -> Result<Rc<RefCell<dyn EditorComponent>>, CallbackError> {
        let new_editor = factory(
            self.new_extension_ui_tui(),
            crate::modes::interactive::theme::get_editor_theme(),
            self.keybindings.clone(),
        );
        let mut default_editor = self.default_editor.borrow_mut();
        let border_color = default_editor.get_border_color();
        let padding_x = default_editor.get_padding_x();
        let autocomplete_max_visible = default_editor.get_autocomplete_max_visible();
        let hooks = InheritedEditorHooks::capture(&mut default_editor);
        drop(default_editor);

        let mut editor = new_editor.borrow_mut();
        editor.set_text(current_text)?;
        editor.set_border_color(border_color);
        editor.set_padding_x(padding_x);
        editor.set_autocomplete_max_visible(autocomplete_max_visible);
        if let Some(provider) = self.autocomplete_provider.borrow().clone() {
            editor.set_autocomplete_provider(provider);
        }
        if let Some(custom) = editor.as_any_mut().and_then(|any| any.downcast_mut::<CustomEditor>()) {
            hooks.apply_to(custom, &self.default_editor);
        }
        drop(editor);
        Ok(new_editor)
    }

    pub(super) fn update_editor_border_color(&self) {
        self.apply_editor_border_color();
        self.ui.request_render();
    }

    pub(super) fn apply_editor_border_color(&self) {
        let editor = self.editor();
        let Ok(mut editor) = editor.try_borrow_mut() else {
            self.actions.borrow_mut().push_back(ModeAction::RefreshEditorBorder);
            return;
        };
        let color = if self.is_bash_mode.get() {
            ThemeColor::BashMode
        } else {
            crate::modes::interactive::theme::thinking_border_theme_color(self.session().thinking_level())
        };
        let style: pi_tui::components::text::StyleFn =
            Rc::new(move |text: &JsString| with_theme(|theme| theme.fg(color, text)));
        editor.set_border_color(style);
    }

    pub(super) fn render_widgets(&self) {
        Self::render_widget_container(
            &self.widget_container_above,
            &self.interaction.extension_widgets_above.borrow(),
            true,
            true,
        );
        if let Some(store) = self.multi_agent_store.as_ref()
            && crate::modes::interactive::theme::current_theme_if_initialized().is_some()
        {
            self.widget_container_above
                .borrow_mut()
                .add_child(component(AgentSelectionBannerComponent::new(Some(Arc::clone(store)))));
        }
        Self::render_widget_container(
            &self.widget_container_below,
            &self.interaction.extension_widgets_below.borrow(),
            false,
            false,
        );
    }

    pub(super) fn render_widget_container(
        container: &Rc<RefCell<Container>>,
        widgets: &IndexMap<JsString, ExtensionWidget>,
        spacer_when_empty: bool,
        leading_spacer: bool,
    ) {
        let mut container = container.borrow_mut();
        container.clear();
        if widgets.is_empty() {
            if spacer_when_empty {
                container.add_child(component(Spacer::new(1)));
            }
            return;
        }
        if leading_spacer {
            container.add_child(component(Spacer::new(1)));
        }
        for widget in widgets.values() {
            match widget {
                ExtensionWidget::Lines(lines) => {
                    let children = lines
                        .iter()
                        .map(|line| component(Text::new(line.clone(), 1, 0)))
                        .collect();
                    container.add_child(component(Container::with_children(children)));
                }
                ExtensionWidget::Component(widget) => container.add_child(Rc::clone(widget)),
            }
        }
    }

    pub(super) fn request_extension_component_render(&self, identity: usize) -> Result<(), CallbackError> {
        let above = self.interaction.extension_widgets_above.borrow();
        let below = self.interaction.extension_widgets_below.borrow();
        let target = above.values().chain(below.values()).find_map(|widget| {
            let ExtensionWidget::Component(component) = widget else {
                return None;
            };
            let mut widget = component.borrow_mut();
            let adapter = widget.as_any_mut()?.downcast_mut::<ExtensionComponentAdapter>()?;
            (adapter.inner.render_identity() == identity).then(|| Rc::clone(component))
        });
        if let Some(target) = target {
            self.ui.request_component_render(&target)?;
        } else {
            self.ui.request_render();
        }
        Ok(())
    }

    pub(super) fn remove_extension_widget(&self, key: &JsString) {
        for widgets in [
            &self.interaction.extension_widgets_above,
            &self.interaction.extension_widgets_below,
        ] {
            let component = match widgets.borrow().get(key) {
                Some(ExtensionWidget::Component(component)) => Some(Rc::clone(component)),
                _ => None,
            };
            if let Some(component) = component {
                component.borrow_mut().dispose();
            }
            widgets.borrow_mut().shift_remove(key);
        }
    }

    pub(super) fn add_extension_widget(
        &self,
        key: &JsString,
        content: Option<ExtensionWidget>,
        placement: WidgetPlacement,
    ) {
        self.remove_extension_widget(key);
        let Some(content) = content else {
            self.render_widgets();
            self.ui.request_render();
            return;
        };
        let widgets = match placement {
            WidgetPlacement::AboveEditor => &self.interaction.extension_widgets_above,
            WidgetPlacement::BelowEditor => &self.interaction.extension_widgets_below,
        };
        widgets.borrow_mut().insert(key.to_owned(), content);
        self.render_widgets();
        self.ui.request_render();
    }

    pub(super) fn string_widget_lines(content: &[JsString]) -> Vec<JsString> {
        let mut lines: Vec<JsString> = content.iter().take(MAX_WIDGET_LINES).cloned().collect();
        if content.len() > MAX_WIDGET_LINES {
            lines.push(with_theme(|theme| {
                theme.fg(ThemeColor::Muted, "... (widget truncated)")
            }));
        }
        lines
    }

    pub(super) fn clear_extension_widgets(&self) {
        for widgets in [
            &self.interaction.extension_widgets_above,
            &self.interaction.extension_widgets_below,
        ] {
            let components: Vec<_> = widgets
                .borrow()
                .values()
                .filter_map(|widget| match widget {
                    ExtensionWidget::Component(component) => Some(Rc::clone(component)),
                    ExtensionWidget::Lines(_) => None,
                })
                .collect();
            for component in components {
                component.borrow_mut().dispose();
            }
        }
        self.interaction.extension_widgets_above.borrow_mut().clear();
        self.interaction.extension_widgets_below.borrow_mut().clear();
        self.render_widgets();
    }
}
