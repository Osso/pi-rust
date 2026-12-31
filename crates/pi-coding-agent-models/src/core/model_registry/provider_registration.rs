//! Extension provider registration: validation, merge and registered OAuth providers.

use super::*;

impl ModelRegistry {
    pub fn get_provider(&self, provider: &str) -> Option<ProviderConfigInput> {
        lock(&self.state).registered.get(provider).cloned()
    }

    pub fn register_provider(&self, provider: &str, config: ProviderConfigInput) -> Result<(), CallbackError> {
        validate_provider_config(provider, &config)?;
        let mut merged = self.get_provider(provider).unwrap_or_default();
        upsert_provider_config(&mut merged, config.clone());
        self.apply_provider_config(provider, &merged)?;
        // A callback can register other fields while applying. Commit only the incoming fields.
        lock(&self.state).registered.upsert(provider, config);
        self.rebuild_pools();
        Ok(())
    }
    pub fn unregister_provider(&self, provider: &str) -> Result<(), CallbackError> {
        if lock(&self.state).registered.remove(provider) {
            self.refresh()?;
        }
        Ok(())
    }

    /// Identifies the api providers that this registry added to the process-wide list.
    pub(super) fn api_source(&self) -> String {
        format!("model-registry:{:p}", Arc::as_ptr(&self.state))
    }

    pub(super) fn apply_provider_config(
        &self,
        provider: &str,
        config: &ProviderConfigInput,
    ) -> Result<(), CallbackError> {
        register_provider_callbacks(provider, config, self.api_source());
        let mut state = lock(&self.state);
        store_registered_request_config(&mut state, provider, config);
        let Some(models) = config.models.as_ref().filter(|models| !models.is_empty()) else {
            update_registered_base_urls(&mut state, provider, config);
            return Ok(());
        };
        replace_registered_models(&mut state, provider, models, config)?;
        let Some(modify) = config.oauth.as_ref().and_then(|oauth| oauth.modify_models.as_ref()) else {
            return Ok(());
        };
        let Some(credential) = oauth_credential(&self.auth_storage, provider) else {
            return Ok(());
        };
        // The newly installed models remain visible during callback reentry.
        let models = state.catalog_models.clone();
        drop(state);
        let models = modify(models, &credential)?;
        lock(&self.state).catalog_models = models;
        Ok(())
    }
}

fn register_provider_callbacks(provider: &str, config: &ProviderConfigInput, api_source: String) {
    if let Some(oauth) = &config.oauth {
        pi_ai::oauth::register_oauth_provider(Arc::new(RegisteredOAuth {
            id: provider.into(),
            config: oauth.clone(),
        }));
    }
    for login in config.login_providers.iter().flatten() {
        pi_ai::oauth::register_oauth_provider(Arc::clone(login));
    }
    if let Some(stream) = &config.stream_simple {
        let raw_stream = Arc::clone(stream);
        let simple_stream = Arc::clone(stream);
        compat::register_api_provider(
            ApiProvider::new(
                config.api.as_deref().expect("validated api"),
                move |model, context, options| {
                    raw_stream(
                        model,
                        context,
                        Some(SimpleStreamOptions {
                            stream: options,
                            ..Default::default()
                        }),
                    )
                },
                move |model, context, options| simple_stream(model, context, Some(options)),
            ),
            Some(api_source),
        );
    }
}

fn store_registered_request_config(state: &mut RegistryState, provider: &str, config: &ProviderConfigInput) {
    if config.api_key.as_ref().is_some_and(|key| !key.is_empty())
        || config.headers.is_some()
        || config.auth_header == Some(true)
    {
        state.provider_requests.insert(
            provider.into(),
            ProviderRequestConfig {
                api_key: config.api_key.clone(),
                headers: config.headers.clone(),
                auth_header: config.auth_header.unwrap_or(false),
            },
        );
    }
}

fn replace_registered_models(
    state: &mut RegistryState,
    provider: &str,
    models: &[ProviderModelInput],
    config: &ProviderConfigInput,
) -> Result<(), CallbackError> {
    state.catalog_models.retain(|model| model.provider != provider);
    for model in models {
        let registered = create_registered_model(provider, model, config)?;
        let headers = model.headers.as_ref().map(|headers| {
            headers
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        });
        store_typed_model_headers(state, provider, &model.id, headers);
        state.catalog_models.push(registered);
    }
    Ok(())
}

fn update_registered_base_urls(state: &mut RegistryState, provider: &str, config: &ProviderConfigInput) {
    let Some(url) = &config.base_url else { return };
    // An empty URL only applies when a headers object is present.
    if url.is_empty() && config.headers.is_none() {
        return;
    }
    for model in state
        .catalog_models
        .iter_mut()
        .filter(|model| model.provider == provider)
    {
        model.base_url = url.clone();
    }
}

/// The model's non-empty `api`, else the provider's `api`.
fn resolve_registered_api<'a>(
    provider: &str,
    input: &'a ProviderModelInput,
    config: &'a ProviderConfigInput,
) -> Result<&'a str, CallbackError> {
    input
        .api
        .as_deref()
        .filter(|api| !api.is_empty())
        .or(config.api.as_deref())
        .ok_or_else(|| {
            CallbackError::new(js_format!(
                "Provider {}, model {}: no \"api\" specified.",
                provider,
                input.id
            ))
        })
}

/// The model's `baseUrl`, else the provider's; it must be non-empty.
fn resolve_registered_base_url(
    provider: &str,
    input: &ProviderModelInput,
    config: &ProviderConfigInput,
) -> Result<JsString, CallbackError> {
    input
        .base_url
        .clone()
        .or_else(|| config.base_url.clone())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            CallbackError::new(js_format!(
                "Provider {}: \"baseUrl\" is required when defining models.",
                provider
            ))
        })
}

fn create_registered_model(
    provider: &str,
    input: &ProviderModelInput,
    config: &ProviderConfigInput,
) -> Result<Model, CallbackError> {
    // Frozen933 uses || for api,941 uses ?? for endpoint,936-950 builds a new
    // Model rather than cloning the registration input's additional fields.
    let api = resolve_registered_api(provider, input, config)?;
    let base_url = resolve_registered_base_url(provider, input, config)?;
    let compat = input
        .compat
        .as_ref()
        .map(|value| ModelCompat::parse(api, value.clone()).map_err(|error| CallbackError::new(error.to_string())))
        .transpose()?;
    Ok(Model {
        id: input.id.clone(),
        name: input.name.clone(),
        api: api.into(),
        provider: provider.into(),
        base_url,
        reasoning: input.reasoning,
        thinking_level_map: input.thinking_level_map.clone(),
        input: input.input.clone(),
        cost: input.cost.clone(),
        context_window: input.context_window,
        max_tokens: input.max_tokens,
        auto_compaction_threshold: None,
        headers: None,
        compat,
        properties: Default::default(),
    })
}

pub(super) fn validate_cached_compat(model: &JsValue) -> Result<(), String> {
    let Some(compat) = model.get("compat") else {
        return Ok(());
    };
    let Some(api) = model.get("api").and_then(JsValue::as_string) else {
        return Ok(());
    };
    let api = api
        .to_utf8()
        .map_err(|_| "model.api contains an unpaired UTF-16 surrogate".to_owned())?;
    pi_ai::types::ModelCompat::validate_catalog(&api, compat).map_err(|error| error.to_string())
}

fn validate_provider_config(provider: &str, config: &ProviderConfigInput) -> Result<(), CallbackError> {
    if config.stream_simple.is_some() && config.api.as_ref().is_none_or(std::string::String::is_empty) {
        return Err(CallbackError::new(js_format!(
            "Provider {}: \"api\" is required when registering streamSimple.",
            provider
        )));
    }
    let Some(models) = config.models.as_ref().filter(|models| !models.is_empty()) else {
        return Ok(());
    };
    if config.base_url.as_ref().is_none_or(JsString::is_empty) {
        return Err(CallbackError::new(js_format!(
            "Provider {}: \"baseUrl\" is required when defining models.",
            provider
        )));
    }
    if config.api_key.as_ref().is_none_or(JsString::is_empty)
        && config.oauth.is_none()
        && config.login_providers.as_ref().is_none_or(Vec::is_empty)
    {
        return Err(CallbackError::new(js_format!(
            "Provider {}: \"apiKey\" or \"oauth\" is required when defining models.",
            provider
        )));
    }
    models
        .iter()
        .try_for_each(|model| validate_provider_model(provider, config, model))
}

fn validate_provider_model(
    provider: &str,
    config: &ProviderConfigInput,
    model: &ProviderModelInput,
) -> Result<(), CallbackError> {
    if model.api.as_ref().is_none_or(std::string::String::is_empty)
        && config.api.as_ref().is_none_or(std::string::String::is_empty)
    {
        return Err(CallbackError::new(js_format!(
            "Provider {}, model {}: no \"api\" specified.",
            provider,
            model.id
        )));
    }
    if model.compat.as_ref().is_some_and(|value| !value.is_object()) {
        return Err(CallbackError::new(js_format!(
            "Provider {}, model {}: compat must be an object.",
            provider,
            model.id
        )));
    }
    Ok(())
}
pub(super) fn upsert_provider_config(existing: &mut ProviderConfigInput, incoming: ProviderConfigInput) {
    macro_rules! update { ($($field:ident),*) => { $(if incoming.$field.is_some() { existing.$field = incoming.$field; })* }; }
    update!(
        name,
        base_url,
        api_key,
        api,
        stream_simple,
        headers,
        auth_header,
        oauth,
        login_providers,
        models
    );
}
struct RegisteredOAuth {
    id: String,
    config: ExtensionOAuthConfig,
}
impl OAuthProviderInterface for RegisteredOAuth {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.config.name
    }
    fn uses_callback_server(&self) -> Option<bool> {
        self.config.uses_callback_server
    }
    fn login(
        &self,
        callbacks: Arc<dyn OAuthLoginCallbacks>,
    ) -> BoxFuture<'static, Result<OAuthCredentials, pi_ai::auth::AuthError>> {
        (self.config.login)(callbacks)
    }
    fn refresh_token(
        &self,
        credentials: OAuthCredentials,
    ) -> BoxFuture<'static, Result<OAuthCredentials, pi_ai::auth::AuthError>> {
        (self.config.refresh_token)(credentials, AbortSignal::default())
    }
    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        (self.config.get_api_key)(credentials)
    }
    fn modify_models(&self, models: Vec<Model>, credentials: &OAuthCredentials) -> Result<Vec<Model>, CallbackError> {
        match &self.config.modify_models {
            Some(modify) => modify(models, credentials),
            None => Ok(models),
        }
    }
}
