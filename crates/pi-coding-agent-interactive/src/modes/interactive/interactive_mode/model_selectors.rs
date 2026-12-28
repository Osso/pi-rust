use super::*;

impl InteractiveMode {
    pub(super) fn show_agent_switcher(&self) {
        let Some(store) = self.multi_agent_store.as_ref() else {
            self.show_status("No agents to select");
            return;
        };
        let source_store = Arc::clone(store);
        let agents_source: Rc<dyn Fn() -> Vec<AgentSnapshot>> = Rc::new(move || source_store.list_agents());
        let selected = store.get_selected_agent_id();
        let mode = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |agent_id| {
            with_mode(mode, |mode| {
                mode.restore_editor();
                let selected = mode
                    .select_agent_view(&agent_id)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                if selected {
                    mode.show_status(if agent_id == "main" {
                        JsString::from("Main thread selected")
                    } else {
                        js_format!("Agent selected: {}", agent_id)
                    });
                }
            });
        });
        let mode = self.ui_id.get();
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode, |mode| mode.restore_editor());
        });
        let mode = self.ui_id.get();
        let on_inactive: Rc<dyn Fn(AgentSnapshot)> = Rc::new(move |agent| {
            with_mode(mode, |mode| {
                mode.show_status(crate::core::multi_agent_store::format_inactive_agent_selection_message(
                    &agent,
                ));
            });
        });
        let switcher = AgentSwitcherComponent::new(agents_source, selected, on_select, on_cancel, on_inactive);
        self.show_selector(component(switcher));
    }

    pub(super) fn show_selector(&self, selector: ComponentRef) {
        let focus = Rc::clone(&selector);
        self.show_selector_with_focus(&selector, focus);
    }

    pub(super) fn show_selector_with_focus(&self, selector: &ComponentRef, focus: ComponentRef) {
        self.editor_container.borrow_mut().clear();
        self.editor_container.borrow_mut().add_child(Rc::clone(selector));
        self.ui.set_focus(Some(focus));
        self.ui.request_render();
    }

    pub(super) fn restore_editor(&self) {
        self.editor_container.borrow_mut().clear();
        self.editor_container
            .borrow_mut()
            .add_child(Rc::clone(&self.editor_handle.borrow()));
        let editor_ref = Rc::clone(&self.editor_handle.borrow());
        self.ui.set_focus(Some(editor_ref));
        self.ui.request_render();
    }

    pub(super) fn update_available_provider_count(&self) -> Result<(), CallbackError> {
        let models = self.get_model_candidates()?;
        let unique_providers: HashSet<&str> = models.iter().map(|model| model.provider.as_str()).collect();
        self.footer_data_provider
            .set_available_provider_count(unique_providers.len() as f64);
        Ok(())
    }

    pub(super) fn persist_enabled_models_for_selector(&self, enabled_ids: EnabledIds, available_model_count: usize) {
        let enabled_patterns = match enabled_ids {
            None => None,
            Some(ids) if ids.len() == available_model_count => None,
            Some(ids) => Some(ids),
        };
        let project_enabled_models =
            self.settings(|settings| settings.get_project_settings().get("enabledModels").cloned());
        let (patterns, scope) =
            resolve_enabled_models_persist_target(project_enabled_models.as_ref(), enabled_patterns);
        if let Err(error) = self.settings_mut(|settings| settings.set_enabled_models(patterns.as_deref(), scope)) {
            self.show_error(error.message());
            return;
        }
        self.show_status("Model selection saved to settings");
    }

    pub(super) fn show_models_selector(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let runtime = session.model_registry().clone();
        // Propagate refresh errors before discovering models.
        runtime.refresh()?;
        let available_models = runtime.get_available()?;
        if available_models.is_empty() {
            self.show_status("No models available");
            return Ok(());
        }

        let session_scoped_models = session.scoped_models();
        let current_scope = if !session_scoped_models.is_empty() {
            Some(session_scoped_models)
        } else {
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_enabled_models)
                .filter(|patterns| !patterns.is_empty())
                .map(|patterns| resolve_model_scope_from_models(&patterns, &available_models).scoped_models)
        };
        let current_enabled_ids = current_scope
            .as_ref()
            .map(|scope| scope.iter().map(scoped_model_id).collect());
        let pattern_mapper = Rc::new(create_scoped_model_pattern_mapper(current_scope.as_deref()));
        let mode_id = self.ui_id.get();
        let available_model_count = available_models.len();
        let change_pattern_mapper = Rc::clone(&pattern_mapper);
        let persist_pattern_mapper = Rc::clone(&pattern_mapper);
        let callbacks = ModelsCallbacks {
            on_change: Rc::new(move |enabled_ids: EnabledIds| {
                let enabled_patterns = change_pattern_mapper(enabled_ids);
                let scoped_models = match enabled_patterns {
                    Some(patterns) if !patterns.is_empty() && patterns.len() < available_model_count => {
                        let models = session
                            .model_registry()
                            .get_available()
                            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error.into()));
                        resolve_model_scope_from_models(&patterns, &models).scoped_models
                    }
                    _ => Vec::new(),
                };
                session.set_scoped_models(scoped_models);
                with_mode(mode_id, |mode| {
                    mode.update_available_provider_count()
                        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                    mode.ui.request_render();
                });
            }),
            on_persist: Rc::new(move |enabled_ids| {
                let enabled_patterns = persist_pattern_mapper(enabled_ids);
                with_mode(mode_id, |mode| {
                    mode.persist_enabled_models_for_selector(enabled_patterns, available_model_count);
                });
            }),
            on_cancel: Rc::new(move || {
                with_mode(mode_id, |mode| {
                    mode.restore_editor();
                    mode.ui.request_render();
                });
            }),
        };
        let selector = ScopedModelsSelectorComponent::new(
            ModelsConfig {
                all_models: available_models,
                enabled_model_ids: current_enabled_ids,
            },
            callbacks,
        );
        self.show_selector(component(selector));
        Ok(())
    }

    pub(super) fn resolve_viewed_session_target(
        &self,
    ) -> Result<Arc<dyn crate::core::extensions::types::ViewedSessionMutationTarget>, CallbackError> {
        let Some(agent_id) = self.child_view.borrow().as_ref().map(|view| view.agent_id.clone()) else {
            return Ok(Arc::new(
                crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget::new(
                    self.session(),
                ),
            ));
        };
        let resolver = self.session_mutation_target_resolver.borrow().clone();
        let target = match resolver {
            Some(resolve) => resolve().map_err(CallbackError::from)?,
            None => None,
        };
        match target {
            Some(ResolvedMutationTarget::Interactive(target)) => Ok(target),
            Some(ResolvedMutationTarget::Core(_)) => Err(CallbackError::new(js_format!(
                "Agent {} does not support interactive session mutation",
                agent_id
            ))),
            None => Err(CallbackError::new(js_format!(
                "Agent {} is not a live session mutation target",
                agent_id
            ))),
        }
    }

    pub(super) fn get_model_candidates(&self) -> Result<Vec<Model>, CallbackError> {
        let session = self.resolve_viewed_session_target()?;
        let scoped = session.scoped_models();
        // Frozen5965 is outside the getter-only catch at5966–5969.
        let model_registry = session.model_registry();
        model_registry.refresh()?;
        Ok(list_selectable_models(&model_registry, &scoped).unwrap_or_default()) // Registry errors yield an empty list.
    }

    pub(super) fn show_model_selector(&self, initial_search: Option<&JsString>) -> Result<(), CallbackError> {
        let session = self.resolve_viewed_session_target()?;
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(&Model)> = Rc::new(move |model| {
            let model = model.clone();
            with_mode(mode_id, |mode| {
                tokio::task::spawn_local(async move {
                    let result = match mode.resolve_viewed_session_target() {
                        Ok(target) => target.set_model(model.clone()).await.map_err(CallbackError::from),
                        Err(error) => Err(error),
                    };
                    mode.restore_editor();
                    match result {
                        Ok(_) => {
                            if let Err(error) = mode.finish_model_selection(&model) {
                                mode.show_error(error.message);
                            }
                        }
                        Err(error) => mode.show_error(error.message),
                    }
                });
            });
        });
        let on_cancel = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        let selector = ModelSelectorComponent::new(
            self.ui.clone(),
            session.model(),
            (*session.model_registry()).clone(),
            session.scoped_models(),
            on_select,
            on_cancel,
            initial_search,
        );
        self.show_selector(selector);
        Ok(())
    }

    /// The model of a viewed child agent never becomes the default.
    fn save_selected_model_as_default(&self) {
        if self.child_view.borrow().is_none() {
            self.session().save_model_as_default();
        }
    }

    pub(super) fn finish_model_selection(&self, model: &Model) -> Result<(), CallbackError> {
        self.save_selected_model_as_default();
        self.refresh_selected_agent_footer_override()?;
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        self.show_status(js_format!("Model: {}", model.id));
        let mode_id = self.ui_id.get();
        let warning_model = model.clone();
        tokio::task::spawn_local(async move {
            if let Some(mode) = with_mode(mode_id, |mode| mode) {
                mode.maybe_warn_about_anthropic_subscription_auth(Some(warning_model))
                    .await;
            }
        });
        self.check_daxnuts_easter_egg(model);
        Ok(())
    }

    pub(super) async fn handle_model_command(&self, search_term: Option<JsString>) -> Result<(), CallbackError> {
        let Some(search) = search_term.filter(|term| !term.is_empty()) else {
            return self.show_model_selector(None);
        };
        let model = find_exact_model_reference_match(&search, &self.get_model_candidates()?);
        let Some(model) = model else {
            return self.show_model_selector(Some(&search));
        };
        let result = match self.resolve_viewed_session_target() {
            Ok(target) => target.set_model(model.clone()).await.map_err(CallbackError::from),
            Err(error) => Err(error),
        };
        match result {
            Ok(_) => {
                if let Err(error) = self.finish_model_selection(&model) {
                    self.show_error(error.message);
                }
            }
            Err(error) => self.show_error(error.message),
        }
        Ok(())
    }

    pub(super) async fn cycle_model(&self, direction: CycleDirection) {
        let target = match self.resolve_viewed_session_target() {
            Ok(target) => target,
            Err(error) => {
                self.show_error(error.message);
                return;
            }
        };
        match target.cycle_model(direction).await {
            Ok(Some(result)) => {
                self.save_selected_model_as_default();
                if let Err(error) = self.refresh_selected_agent_footer_override() {
                    self.show_error(error.message);
                    return;
                }
                self.footer.borrow_mut().invalidate();
                self.update_editor_border_color();
                let thinking = if result.model.reasoning
                    && result.thinking_level != pi_agent_core::harness::types::ThinkingLevel::Off
                {
                    js_format!(" (thinking: {})", result.thinking_level.as_str())
                } else {
                    JsString::default()
                };
                let name = if result.model.name.is_empty() {
                    JsString::from(&result.model.id)
                } else {
                    result.model.name.clone()
                };
                self.show_status(&js_format!("Switched to {}{}", name, thinking));
                self.maybe_warn_about_anthropic_subscription_auth(Some(result.model))
                    .await;
            }
            Ok(None) => {
                self.show_status("No other model in scope; use /scoped-models to choose models to cycle");
            }
            Err(error) => self.show_error(error.message),
        }
    }
}
