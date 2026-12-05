use super::*;

impl InteractiveMode {
    pub(super) fn poll_auth_ui(&self) {
        loop {
            let (event, dialog, manual_code, uses_callback_server) = {
                let auth = self.auth_ui.borrow();
                let Some(state) = auth.as_ref() else {
                    return;
                };
                (
                    state.receiver.try_recv().ok(),
                    Rc::clone(&state.dialog),
                    state.manual_code.clone(),
                    state.uses_callback_server,
                )
            };
            let Some(event) = event else {
                return;
            };
            match event {
                AuthUiEvent::Notify(event) => {
                    self.notify_auth_dialog(&dialog, event, manual_code, uses_callback_server)
                }
                AuthUiEvent::Prompt(prompt, respond) => self.show_auth_prompt(&dialog, prompt, respond),
            }
        }
    }

    pub(super) fn mount_auth_dialog(&self, dialog: &Rc<RefCell<LoginDialogComponent>>) {
        self.editor_container.borrow_mut().clear();
        let component: ComponentRef = component(SharedLoginDialog(Rc::clone(dialog)));
        self.editor_container.borrow_mut().add_child(Rc::clone(&component));
        self.ui.set_focus(Some(component));
        self.ui.request_render();
    }

    pub(super) fn restore_auth_dialog(&self, dialog: &Rc<RefCell<LoginDialogComponent>>) {
        self.mount_auth_dialog(dialog);
    }

    pub(super) fn notify_auth_dialog(
        &self,
        dialog: &Rc<RefCell<LoginDialogComponent>>,
        event: AuthEvent,
        manual_code: ManualCodePromise,
        uses_callback_server: bool,
    ) {
        let dialog = dialog.borrow();
        match event {
            AuthEvent::AuthUrl { url, instructions } => {
                dialog.show_auth(&url, instructions.as_ref());
                if uses_callback_server {
                    let input = dialog.show_manual_input(&JsString::from(
                        "Paste redirect URL below, or complete login in browser:",
                    ));
                    tokio::task::spawn_local(async move {
                        let result = match input.await {
                            Ok(value) if value.is_empty() => return,
                            Ok(value) => Ok(value),
                            Err(_) => Err(CallbackError::new("Login cancelled")),
                        };
                        manual_code.send_if_modified(|settled| {
                            if settled.is_some() {
                                return false;
                            }
                            *settled = Some(result.clone());
                            true
                        });
                    });
                }
            }
            AuthEvent::DeviceCode {
                user_code,
                verification_uri,
                interval_seconds,
                expires_in_seconds,
            } => {
                dialog.show_device_code(&pi_ai::OAuthDeviceCodeInfo {
                    user_code,
                    verification_uri,
                    interval_seconds,
                    expires_in_seconds,
                });
                dialog.show_waiting(&"Waiting for authentication...".into());
            }
            AuthEvent::Progress { message } => dialog.show_progress(&message),
        }
    }

    pub(super) fn show_auth_prompt(
        &self,
        dialog: &Rc<RefCell<LoginDialogComponent>>,
        prompt: AuthPrompt,
        respond: tokio::sync::oneshot::Sender<Result<Option<JsString>, JsString>>,
    ) {
        match prompt.kind {
            AuthPromptKind::Select { message, options } => {
                let mode_id = self.ui_id.get();
                let dialog = Rc::clone(dialog);
                let respond = Rc::new(RefCell::new(Some(respond)));
                let labels: Vec<JsString> = options.iter().map(|option| option.label.clone()).collect();
                let select_respond = Rc::clone(&respond);
                let select_dialog = Rc::clone(&dialog);
                let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |label: JsString| {
                    if let Some(respond) = select_respond.borrow_mut().take() {
                        let id = options
                            .iter()
                            .find(|option| option.label == label)
                            .map(|option| option.id.clone());
                        let _ = respond.send(Ok(id));
                    }
                    with_mode(mode_id, |mode| mode.restore_auth_dialog(&select_dialog));
                });
                let cancel_respond = Rc::clone(&respond);
                let cancel_dialog = Rc::clone(&dialog);
                let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
                    respond_once(&cancel_respond, Ok(None));
                    with_mode(mode_id, |mode| mode.restore_auth_dialog(&cancel_dialog));
                });
                let selector = ExtensionSelectorComponent::new(
                    &JsString::from(&message),
                    labels,
                    on_select,
                    on_cancel,
                    ExtensionSelectorOptions::default(),
                );
                self.editor_container.borrow_mut().clear();
                let component: ComponentRef = component(selector);
                self.editor_container.borrow_mut().add_child(Rc::clone(&component));
                self.ui.set_focus(Some(component));
                self.ui.request_render();
            }
            kind => {
                self.mount_auth_dialog(dialog);
                let receiver = match kind {
                    AuthPromptKind::Text { message, placeholder } => {
                        dialog.borrow().show_prompt(&message, placeholder.as_ref())
                    }
                    AuthPromptKind::Secret { message, placeholder } => {
                        dialog.borrow().show_prompt(&message, placeholder.as_ref())
                    }
                    AuthPromptKind::ManualCode { message, .. } => dialog.borrow().show_manual_input(&message),
                    AuthPromptKind::Select { .. } => unreachable!(),
                };
                tokio::task::spawn_local(async move {
                    let result = receiver.await.map(Some).map_err(|error| error.0);
                    let _ = respond.send(result);
                });
            }
        }
    }

    pub(super) async fn handle_login_command(&self, provider_id: &JsString) {
        let provider_info = self
            .session()
            .auth_storage()
            .get_oauth_providers()
            .into_iter()
            .find(|provider| provider_id == provider.id());
        let Some(provider_info) = provider_info else {
            self.show_status(js_format!("Unknown OAuth provider: {}", provider_id));
            return;
        };
        self.show_login_dialog(provider_info.id(), &JsString::from(provider_info.name()))
            .await;
    }

    pub(super) fn show_login_auth_type_selector(&self) {
        let subscription_label = JsString::from("Use a subscription");
        let options = vec![subscription_label.clone(), JsString::from("Use an API key")];
        let mode_id = self.ui_id.get();
        let on_select: Rc<dyn Fn(JsString)> = Rc::new(move |option| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                let auth_type = if option == subscription_label {
                    LoginAuthType::Oauth
                } else {
                    LoginAuthType::ApiKey
                };
                mode.show_login_provider_selector(auth_type);
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        self.show_selector(component(ExtensionSelectorComponent::new(
            &JsString::from("Select authentication method:"),
            options,
            on_select,
            on_cancel,
            ExtensionSelectorOptions::default(),
        )));
    }

    pub(super) fn show_login_provider_selector(&self, auth_type: LoginAuthType) {
        let provider_options = get_login_provider_options(self.session().model_registry(), Some(auth_type));
        if provider_options.is_empty() {
            let message = match auth_type {
                LoginAuthType::Oauth => "No subscription providers available.",
                LoginAuthType::ApiKey => "No API key providers available.",
            };
            self.show_status(message);
            return;
        }
        let mode_id = self.ui_id.get();
        let options_for_select = provider_options.clone();
        let on_select: Rc<dyn Fn(String)> = Rc::new(move |provider_id: String| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                if let Some(provider_option) = options_for_select
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .cloned()
                {
                    mode.actions
                        .borrow_mut()
                        .push_back(ModeAction::StartProviderLogin(provider_option));
                }
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.show_login_auth_type_selector();
            });
        });
        let runtime = self.session().model_registry().clone();
        self.show_selector(component(OAuthSelectorComponent::new(
            AuthSelectorMode::Login,
            runtime.auth_storage().clone(),
            provider_options,
            on_select,
            on_cancel,
            Some(runtime_auth_status_callback(runtime)),
        )));
    }

    pub(super) async fn show_oauth_selector(&self, logout: bool) {
        if !logout {
            self.show_login_auth_type_selector();
            return;
        }
        let provider_options = match get_logout_provider_options(self.session().model_registry()) {
            Ok(options) => options,
            Err(error) => {
                self.show_error(&js_format!("Could not read stored credentials: {}", error));
                return;
            }
        };
        if provider_options.is_empty() {
            self.show_status(
                "No stored credentials to remove. /logout only removes credentials saved by /login; environment variables and models.json config are unchanged.",
            );
            return;
        }
        let mode_id = self.ui_id.get();
        let options_for_select = provider_options.clone();
        let on_select: Rc<dyn Fn(String)> = Rc::new(move |provider_id: String| {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                let Some(provider_option) = options_for_select
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .cloned()
                else {
                    return;
                };
                tokio::task::spawn_local(async move {
                    let runtime = mode.session().model_registry().clone();
                    let result = runtime
                        .auth_storage()
                        .logout(&provider_option.id)
                        .map_err(crate::core::auth_storage::StorageError::into_callback)
                        .and_then(|()| {
                            // Frozen6839–6852 catches logout/refresh/footer failures together.
                            runtime.refresh()?;
                            mode.update_available_provider_count()
                        });
                    match result {
                        Ok(()) => {
                            let message = if provider_option.auth_type == LoginAuthType::Oauth {
                                js_format!("Logged out of {}", provider_option.name)
                            } else {
                                js_format!(
                                    "Removed stored API key for {}. Environment variables and models.json config are unchanged.",
                                    provider_option.name
                                )
                            };
                            mode.show_status(&message);
                        }
                        Err(error) => {
                            let message = error.message;
                            mode.show_error(&js_format!("Logout failed: {}", message));
                        }
                    }
                });
            });
        });
        let on_cancel: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| {
                mode.restore_editor();
                mode.ui.request_render();
            });
        });
        self.show_selector(component(OAuthSelectorComponent::new(
            AuthSelectorMode::Logout,
            self.session().auth_storage().clone(),
            provider_options,
            on_select,
            on_cancel,
            Some(runtime_auth_status_callback(self.session().model_registry().clone())),
        )));
    }

    pub(super) async fn start_provider_login(&self, provider_option: AuthSelectorProvider) {
        match provider_option.auth_type {
            LoginAuthType::Oauth => {
                self.show_login_dialog(&provider_option.id, &provider_option.name).await;
            }
            LoginAuthType::ApiKey => {
                self.show_api_key_login_dialog(&provider_option.id, &provider_option.name)
                    .await;
            }
        }
    }

    pub(super) async fn show_login_dialog(&self, provider_id: &str, provider_name: &JsString) {
        if let Err(error) = self
            .run_provider_login(provider_id, provider_name, LoginAuthType::Oauth)
            .await
        {
            let message = error.message;
            if message != "Login cancelled" {
                self.show_error(&js_format!("Failed to login to {}: {}", provider_name, message));
            }
        }
    }

    pub(super) async fn show_api_key_login_dialog(&self, provider_id: &str, provider_name: &JsString) {
        if let Err(error) = self
            .run_provider_login(provider_id, provider_name, LoginAuthType::ApiKey)
            .await
        {
            let message = error.message;
            if message != "Login cancelled" {
                self.show_error(&js_format!("Failed to save API key for {}: {}", provider_name, message));
            }
        }
    }

    pub(super) async fn run_provider_login(
        &self,
        provider_id: &str,
        provider_name: &JsString,
        auth_type: LoginAuthType,
    ) -> Result<(), CallbackError> {
        let previous_model = self.session().model();
        let mode_id = self.ui_id.get();
        let request_render: Rc<dyn Fn()> = Rc::new(move || {
            with_mode(mode_id, |mode| mode.ui.request_render());
        });
        let dialog = Rc::new(RefCell::new(LoginDialogComponent::new(
            request_render,
            provider_id,
            Rc::new(|_, _| {}),
            Some(provider_name),
            None,
        )));
        self.mount_auth_dialog(&dialog);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (manual_code, _) = tokio::sync::watch::channel(None);
        let uses_callback_server = self
            .session()
            .auth_storage()
            .get_oauth_providers()
            .iter()
            .find(|provider| provider.id() == provider_id)
            .and_then(|provider| provider.uses_callback_server())
            .unwrap_or(false);
        let signal = dialog.borrow().signal();
        *self.auth_ui.borrow_mut() = Some(AuthUiState {
            receiver,
            dialog: Rc::clone(&dialog),
            manual_code: manual_code.clone(),
            uses_callback_server,
        });
        let interaction = Arc::new(InteractiveAuthInteraction {
            sender: std::sync::Mutex::new(sender),
            signal,
            manual_code,
        });
        let runtime = self.session().model_registry().clone();
        let result = match auth_type {
            LoginAuthType::Oauth => runtime.auth_storage().login(provider_id, interaction).await,
            LoginAuthType::ApiKey => {
                let api_key = interaction
                    .prompt(AuthPrompt {
                        signal: None,
                        kind: AuthPromptKind::Text {
                            message: "Enter API key:".into(),
                            placeholder: None,
                        },
                    })
                    .await
                    .map_err(|error| crate::core::auth_storage::StorageError::new(error.message));
                match api_key {
                    Ok(api_key) if !api_key.trim().is_empty() => runtime.auth_storage().set(
                        provider_id,
                        pi_js_compat::js_json!({"type":"api_key","key": api_key.trim()}),
                    ),
                    Ok(_) => Err(crate::core::auth_storage::StorageError::new("API key cannot be empty.")),
                    Err(error) => Err(error),
                }
            }
        };
        *self.auth_ui.borrow_mut() = None;
        self.restore_editor();
        result.map_err(crate::core::auth_storage::StorageError::into_callback)?;
        self.complete_provider_authentication(provider_id, provider_name, auth_type, previous_model)
            .await?;
        Ok(())
    }

    pub(super) fn schedule_anthropic_subscription_auth_warning(&self, model: Option<Model>) {
        let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) else {
            return;
        };
        let Some(registry) = mode.begin_anthropic_subscription_auth_warning(model) else {
            return;
        };
        tokio::task::spawn_local(async move {
            mode.warn_about_anthropic_subscription_api_key(&registry).await;
        });
    }

    pub(super) async fn maybe_warn_about_anthropic_subscription_auth(&self, model: Option<Model>) {
        if let Some(registry) = self.begin_anthropic_subscription_auth_warning(model) {
            self.warn_about_anthropic_subscription_api_key(&registry).await;
        }
    }

    // The frozen async function handles stored OAuth before its first await.
    // Return the registry only when the asynchronous key lookup is still needed.
    pub(super) fn begin_anthropic_subscription_auth_warning(&self, model: Option<Model>) -> Option<ModelRegistry> {
        let warnings_disabled = self.settings(|settings| {
            settings
                .get_warnings()
                .get("anthropicExtraUsage")
                .and_then(JsValue::as_bool)
        }) == Some(false);
        if warnings_disabled || self.anthropic_subscription_warning_shown.get() {
            return None;
        }
        let model = model.unwrap_or_else(|| self.session().model());
        if model.provider != "anthropic" {
            return None;
        }
        let registry = self.session().model_registry().clone();
        if registry.is_using_oauth(&model) {
            self.anthropic_subscription_warning_shown.set(true);
            self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
            return None;
        }
        Some(registry)
    }

    pub(super) async fn warn_about_anthropic_subscription_api_key(&self, registry: &ModelRegistry) {
        let auth = registry.get_api_key_for_provider("anthropic").await;
        if let Ok(Some(api_key)) = auth
            && api_key.starts_with("sk-ant-oat")
        {
            self.anthropic_subscription_warning_shown.set(true);
            self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
        }
    }

    pub(super) fn handle_armin_says_hi(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let animation = Rc::new(RefCell::new(ArminComponent::new(request_render)));
        self.active_armin_animations.borrow_mut().push(Rc::clone(&animation));
        self.chat_container.borrow_mut().add_child(animation);
        self.ui.request_render();
    }

    pub(super) fn handle_demented_delves(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        self.chat_container
            .borrow_mut()
            .add_child(component(EarendilAnnouncementComponent::new(
                crate::modes::interactive::theme::current_theme(),
            )));
        self.ui.request_render();
    }

    pub(super) fn handle_daxnuts(&self) {
        self.chat_container.borrow_mut().add_child(component(Spacer::new(1)));
        let request_render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let animation = Rc::new(RefCell::new(DaxnutsComponent::new(request_render)));
        self.active_daxnuts_animations.borrow_mut().push(Rc::clone(&animation));
        self.chat_container.borrow_mut().add_child(animation);
        self.ui.request_render();
    }

    pub(super) fn check_daxnuts_easter_egg(&self, model: &Model) {
        if model.provider == "opencode" && model.id.to_lowercase().contains("kimi-k2.5") {
            self.handle_daxnuts();
        }
    }

    pub(super) async fn complete_provider_authentication(
        &self,
        provider_id: &str,
        provider_name: &JsString,
        auth_type: LoginAuthType,
        previous_model: Model,
    ) -> Result<(), CallbackError> {
        // Frozen6867 propagates into the API-key/OAuth caller catches.
        self.session().model_registry().refresh()?;
        let action_label = if auth_type == LoginAuthType::Oauth {
            js_format!("Logged in to {}", provider_name)
        } else {
            js_format!("Saved API key for {}", provider_name)
        };
        let mut selected_model: Option<Model> = None;
        let mut selection_error: Option<JsString> = None;
        if is_unknown_model(Some(&previous_model)) {
            let available_models = self.session().model_registry().get_available()?;
            let provider_models: Vec<Model> = available_models
                .into_iter()
                .filter(|model| model.provider == provider_id)
                .collect();
            let default_model_id = crate::core::model_resolver::default_model_for_provider(provider_id);
            match default_model_id {
                None => {
                    selection_error = Some(js_format!(
                        "{}, but no default model is configured for provider \"{}\". Use /model to select a model.",
                        action_label,
                        provider_id
                    ));
                }
                Some(_) if provider_models.is_empty() => {
                    selection_error = Some(js_format!(
                        "{}, but no models are available for that provider. Use /model to select a model.",
                        action_label
                    ));
                }
                Some(default_model_text) => {
                    selected_model = provider_models
                        .iter()
                        .find(|model| model.id == default_model_text)
                        .cloned();
                    match selected_model.clone() {
                        None => {
                            selection_error = Some(js_format!(
                                "{}, but its default model \"{}\" is not available. Use /model to select a model.",
                                action_label,
                                default_model_text
                            ));
                        }
                        Some(model) => {
                            if let Err(error) = self.session().set_model(model).await {
                                selected_model = None;
                                selection_error = Some(js_format!(
                                    "{}, but selecting its default model failed: {}. Use /model to select a model.",
                                    action_label,
                                    (error.message()).clone()
                                ));
                            }
                        }
                    }
                }
            }
        }

        self.update_available_provider_count()?;
        self.footer.borrow_mut().invalidate();
        self.update_editor_border_color();
        let auth_path = crate::config::get_auth_path()?;
        if let Some(model) = &selected_model {
            self.show_status(&js_format!(
                "{}. Selected {}. Credentials saved to {}",
                action_label,
                model.id,
                auth_path
            ));
            self.schedule_anthropic_subscription_auth_warning(Some(model.clone()));
            self.check_daxnuts_easter_egg(model);
        } else {
            self.show_status(&js_format!("{}. Credentials saved to {}", action_label, auth_path));
            if let Some(error) = selection_error {
                self.show_error(&error);
            } else {
                self.schedule_anthropic_subscription_auth_warning(None);
            }
        }
        Ok(())
    }
}
