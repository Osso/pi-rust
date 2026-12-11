//! API key and request header resolution for models and providers.

use super::*;

impl ModelRegistry {
    pub async fn get_api_key_for_provider(&self, provider: &str) -> Result<Option<JsString>, StorageError> {
        let key = self
            .auth_storage
            .get_api_key(provider, GetApiKeyOptions::default())
            .await?;
        if key.is_some() {
            return Ok(key);
        }
        let key = lock(&self.state)
            .provider_requests
            .get(provider)
            .and_then(|config| config.api_key.clone());
        let Some(key) = key.filter(|key| !key.is_empty()) else {
            return Ok(None);
        };
        let env = self.provider_env(provider)?;
        Ok(resolve_config_value_uncached(&key, env.as_ref()))
    }
    fn provider_env(&self, provider: &str) -> Result<Option<HashMap<String, JsString>>, StorageError> {
        Self::provider_env_from(&self.auth_storage, provider)
    }
    fn provider_env_from(
        auth_storage: &AuthStorage,
        provider: &str,
    ) -> Result<Option<HashMap<String, JsString>>, StorageError> {
        auth_storage
            .get_provider_env(provider)
            .map(|value| js_json::from_value(&value).map_err(|error| StorageError::new(error.to_string())))
            .transpose()
    }
    pub async fn get_api_key_and_headers(&self, model: &Model) -> Result<ResolvedRequestAuth, CallbackError> {
        if model.provider == "pool" {
            let configured = self
                .has_configured_auth(model)
                .map_err(|error| CallbackError::new(error.to_string()))?;
            return Ok(if configured {
                ResolvedRequestAuth::Ok {
                    api_key: Some("pool".into()),
                    headers: None,
                    env: None,
                }
            } else {
                ResolvedRequestAuth::Err {
                    error: js_format!("Pool \"{}\": no member has configured authentication", model.id),
                }
            });
        }
        if lock(&self.state).disabled_providers.contains(&model.provider) {
            return Ok(ResolvedRequestAuth::Err {
                error: js_format!("Provider \"{}\" is disabled in models.json", model.provider),
            });
        }
        match Self::resolve_request_auth_from_state(&self.auth_storage, &self.state, model).await {
            Ok(result) => Ok(result),
            Err(error) => Ok(ResolvedRequestAuth::Err {
                error: stringify_auth_rejection(&error)?,
            }),
        }
    }
    pub(super) async fn resolve_request_auth_from_state(
        auth_storage: &AuthStorage,
        state: &Arc<Mutex<RegistryState>>,
        model: &Model,
    ) -> Result<ResolvedRequestAuth, CallbackError> {
        auth_storage.reload();
        let config = lock(state)
            .provider_requests
            .get(&model.provider)
            .cloned()
            .unwrap_or_default();
        let env = Self::provider_env_from(auth_storage, &model.provider).map_err(StorageError::into_callback)?;
        let api_key_from_auth_storage = auth_storage
            .get_api_key(
                &model.provider,
                GetApiKeyOptions {
                    include_fallback: config.auth_header && config.api_key.as_ref().is_none_or(JsString::is_empty),
                    throw_on_refresh_failure: true,
                },
            )
            .await
            .map_err(StorageError::into_callback)?;
        if api_key_from_auth_storage.is_none() && auth_storage.has(&model.provider) {
            return Ok(ResolvedRequestAuth::Err {
                error: js_format!(
                    "Credential for \"{}\" in auth.json resolved to no API key",
                    model.provider
                ),
            });
        }
        let key = match api_key_from_auth_storage {
            Some(key) => Some(key),
            None => config
                .api_key
                .as_ref()
                .filter(|key| !key.is_empty())
                .map(|key| {
                    resolve_config_value_or_throw(
                        key,
                        &js_format!("API key for provider \"{}\"", model.provider),
                        env.as_ref(),
                    )
                })
                .transpose()
                .map_err(|error| CallbackError::new(error.message().clone()))?,
        };

        let model_headers = lock(state)
            .model_headers
            .get(&(model.provider.clone(), model.id.clone()))
            .cloned();
        let mut headers = resolve_request_headers(model, &config, model_headers.as_ref(), env.as_ref())?;
        if config.auth_header {
            let Some(key) = key.as_ref().filter(|key| !key.is_empty()) else {
                return Ok(ResolvedRequestAuth::Err {
                    error: crate::core::auth_guidance::no_api_key_for_request_message(&model.provider),
                });
            };
            headers.insert("Authorization".into(), Some(JsString::from("Bearer ") + key));
        }
        Ok(ResolvedRequestAuth::Ok {
            api_key: key,
            headers: (!headers.is_empty()).then_some(headers),
            env: env.filter(|env| !env.is_empty()).map(|env| env.into_iter().collect()),
        })
    }
}

fn resolve_request_headers(
    model: &Model,
    config: &ProviderRequestConfig,
    model_headers: Option<&IndexMap<String, JsString>>,
    env: Option<&HashMap<String, JsString>>,
) -> Result<ProviderHeaders, CallbackError> {
    let mut headers: ProviderHeaders = model
        .headers
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| (name, Some(value)))
        .collect();
    let resolved_model_headers = resolve_headers_or_throw(
        model_headers,
        &js_format!("model \"{}/{}\"", model.provider, model.id),
        env,
        None,
    )
    .map_err(|error| CallbackError::new(error.message().clone()))?;
    let resolved_provider_headers = resolve_headers_or_throw(
        config.headers.as_ref(),
        &js_format!("provider \"{}\"", model.provider),
        env,
        model_headers,
    )
    .map_err(|error| CallbackError::new(error.message().clone()))?;
    for resolved in [resolved_provider_headers, resolved_model_headers]
        .into_iter()
        .flatten()
    {
        headers.extend(resolved.into_iter().map(|(name, value)| (name, Some(value))));
    }
    Ok(headers)
}
