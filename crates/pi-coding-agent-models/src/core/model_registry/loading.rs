//! Loading the built-in catalog and models.json into registry state.

use super::*;

impl ModelRegistry {
    pub(super) fn load_models(&self) -> Result<(), CallbackError> {
        let config = self.load_custom_config();
        let mut state = lock(&self.state);
        let (providers, pool_configs) = match config {
            Ok(config) => config,
            Err(error) => {
                state.error = Some(error);
                (JsObject::new(), PoolConfigs::new())
            }
        };
        let providers = &providers;
        state.disabled_providers = disabled_providers_from_config(providers);
        state.disabled_models = disabled_models_from_config(providers);
        state.pool_configs = pool_configs;
        store_provider_request_configs(&mut state, providers);
        let mut models = Self::load_catalog_models(providers, &mut state);
        self.merge_custom_models(providers, &mut state, &mut models);
        drop(state);
        for oauth in self.auth_storage.get_oauth_providers() {
            if let Some(credential) = oauth_credential(&self.auth_storage, oauth.id()) {
                models = oauth.modify_models(models, &credential)?;
            }
        }
        lock(&self.state).catalog_models = models;
        self.rebuild_pools();
        Ok(())
    }

    fn merge_custom_models(&self, providers: &JsObject, state: &mut RegistryState, models: &mut Vec<Model>) {
        for (provider, config) in js_json::object_entries_lossless(providers) {
            let provider = provider.to_utf8().expect("provider identity validated");
            let Some(definitions) = config.get("models").and_then(JsValue::as_array) else {
                continue;
            };
            let defaults = compat::get_models(&provider).into_iter().next();
            for definition in definitions {
                match parse_custom_model(&provider, definition, config, defaults.as_ref()) {
                    Ok(Some(model)) => {
                        store_model_headers(
                            state,
                            &provider,
                            &JsString::from(model.id.as_str()),
                            definition.get("headers"),
                        );
                        replace_or_append_model(models, model);
                    }
                    Ok(None) => {}
                    Err(error) => state.error = Some(self.load_error(&error)),
                }
            }
        }
    }
    fn load_catalog_models(providers: &JsObject, state: &mut RegistryState) -> Vec<Model> {
        let mut models = Vec::new();
        for provider in compat::get_providers() {
            let config = providers.get(&JsString::from(provider.as_str()));
            let provider_models = if provider == "openrouter" {
                crate::core::model_catalog_cache::get_openrouter_catalog_models()
            } else {
                compat::get_models(&provider)
                    .iter()
                    .map(|model| js_json::to_value(model).expect("typed model serializes"))
                    .collect()
            };
            for mut value in provider_models {
                let model_id = value
                    .get("id")
                    .and_then(JsValue::as_string)
                    .expect("catalog model id")
                    .clone();
                match decode_catalog_model(&provider, &model_id, &mut value, config) {
                    Ok(model) => models.push(model),
                    Err(error) => state.error = Some(error),
                }
            }
        }
        models
    }
    pub(super) fn rebuild_pools(&self) {
        let (models, pool_configs) = {
            let state = lock(&self.state);
            let models = state
                .catalog_models
                .iter()
                .filter(|model| {
                    model.provider != "pool"
                        && !state.disabled_providers.contains(&model.provider)
                        && !is_model_disabled_in(&state.disabled_models, &model.provider, &model.id)
                })
                .cloned()
                .collect::<Vec<_>>();
            (models, state.pool_configs.clone())
        };
        let (pool_models, errors) = self.model_pools.configure(&pool_configs, &models);
        let mut state = lock(&self.state);
        state.models = models;
        state.models.extend(pool_models);
        state.pool_error = (!errors.is_empty()).then(|| JsString::join(errors, "\n"));
    }
    fn load_custom_config(&self) -> Result<(JsObject, PoolConfigs), JsString> {
        let Some(path) = self.models_path.as_ref() else {
            return Ok((JsObject::new(), PoolConfigs::new()));
        };
        let os_path = js_json::encode_node_utf8(path);
        if !std::path::Path::new(&os_path).exists() {
            return Ok((JsObject::new(), PoolConfigs::new()));
        }
        let bytes = std::fs::read(os_path)
            .map_err(|error| self.load_error(&pi_js_compat::node_fs::node_read_error(&error, path)))?;
        let value = parse_models_json(&bytes, path)?;
        let errors = pi_ai::utils::validation::schema_error_lines(&schema::models_config_schema().into(), &value);
        if !errors.is_empty() {
            return Err(js_format!(
                "Invalid models.json schema:\n{}\n\nFile: {}",
                JsString::join(errors, "\n"),
                path
            ));
        }
        let providers = value
            .get("providers")
            .and_then(JsValue::as_object)
            .expect("validated providers")
            .clone();
        validate_config(&providers).map_err(|error| self.load_error(&error))?;
        let pool_configs = parse_pool_configs(&value).map_err(|error| self.load_error(&error))?;
        Ok((providers, pool_configs))
    }
    fn load_error(&self, error: &JsString) -> JsString {
        js_format!(
            "Failed to load models.json: {}\n\nFile: {}",
            error,
            self.models_path.as_ref().expect("custom models have a path")
        )
    }
}

/// The JSON.parse message can quote literal `apiKey` values, so a parse failure shows only its location.
fn parse_models_json(bytes: &[u8], path: &JsString) -> Result<JsValue, JsString> {
    // Node's UTF-8 file ingress repairs malformed bytes before JSON.parse.
    let content = String::from_utf8_lossy(bytes);
    js_json::parse_lossless(crate::utils::json::strip_json_comments(&content)).map_err(|error| {
        let (line, column) = error.line_and_column();
        js_format!(
            "Failed to parse models.json: not valid JSON (line {} column {})\n\nFile: {}",
            line,
            column,
            path
        )
    })
}

fn store_provider_request_configs(state: &mut RegistryState, providers: &JsObject) {
    for (provider, config) in js_json::object_entries_lossless(providers) {
        let provider = provider.to_utf8().expect("provider identity validated");
        store_request_config(state, &provider, config);
        if let Some(overrides) = config.get("modelOverrides").and_then(JsValue::as_object) {
            for (id, value) in js_json::object_entries_lossless(overrides) {
                store_model_headers(state, &provider, id, value.get("headers"));
            }
        }
    }
}

fn replace_or_append_model(models: &mut Vec<Model>, model: Model) {
    if let Some(existing) = models
        .iter_mut()
        .find(|existing| existing.provider == model.provider && existing.id == model.id)
    {
        *existing = model;
    } else {
        models.push(model);
    }
}

fn decode_catalog_model(
    provider: &str,
    model_id: &JsString,
    value: &mut JsValue,
    config: Option<&JsValue>,
) -> Result<Model, JsString> {
    let catalog_error = |error: String| {
        if provider == "openrouter" {
            js_format!("Invalid OpenRouter catalog model \"{}\": {}", model_id, error)
        } else {
            error.into()
        }
    };
    if provider == "openrouter" {
        validate_cached_compat(value).map_err(catalog_error)?;
    }
    if let Some(config) = config {
        apply_catalog_config(value, model_id, config);
    }
    validate_model_header_names(provider, model_id, value.get("headers"))?;
    js_json::from_value(value).map_err(|error| catalog_error(error.to_string()))
}

fn apply_catalog_config(value: &mut JsValue, model_id: &JsString, config: &JsValue) {
    if config.get("baseUrl").is_some() || config.get("compat").is_some() {
        let object = value.as_object_mut().expect("model object");
        if let Some(base_url) = config.get("baseUrl") {
            object.insert("baseUrl".into(), base_url.clone());
        }
        merge_model_compat(object, config.get("compat"));
    }
    if let Some(model_override) = config
        .get("modelOverrides")
        .and_then(JsValue::as_object)
        .and_then(|overrides| overrides.get(model_id))
    {
        apply_model_override(value, model_override);
    }
}
