//! models.json parsing: disabled providers/models, pools, overrides, custom models and validation.

use super::*;

pub(super) fn disabled_providers_from_config(providers: &JsObject) -> HashSet<String> {
    js_json::object_entries_lossless(providers)
        .into_iter()
        .filter(|(_, config)| config.get("disabled").and_then(JsValue::as_bool) == Some(true))
        .map(|(provider, _)| provider.to_utf8().expect("models.json provider ID was validated"))
        .collect()
}

pub(super) fn parse_pool_configs(config: &JsValue) -> Result<PoolConfigs, JsString> {
    let Some(pools) = config.get("pools").and_then(JsValue::as_object) else {
        return Ok(PoolConfigs::new());
    };
    let mut result = PoolConfigs::new();
    for (name, references) in js_json::object_entries_lossless(pools) {
        let name = name
            .to_utf8()
            .map_err(|_| JsString::from("models.json pool name contains an unpaired UTF-16 unit"))?;
        let references = references.as_array().expect("validated pool references");
        let references = references
            .iter()
            .map(|reference| {
                reference
                    .as_string()
                    .expect("validated pool member reference")
                    .to_utf8()
                    .map_err(|_| JsString::from("models.json pool member reference contains an unpaired UTF-16 unit"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        result.insert(name, references);
    }
    Ok(result)
}

pub(super) fn disabled_models_from_config(providers: &JsObject) -> IndexMap<String, Vec<Minimatch>> {
    let mut disabled_models = IndexMap::new();
    for (provider, config) in js_json::object_entries_lossless(providers) {
        let Some(patterns) = config.get("disabledModels").and_then(JsValue::as_array) else {
            continue;
        };
        if patterns.is_empty() {
            continue;
        }
        let provider = provider
            .to_utf8()
            .expect("models.json provider ID was validated")
            .to_lowercase();
        let patterns = patterns.iter().filter_map(|pattern| {
            let pattern = pattern
                .as_string()
                .expect("models.json disabled model pattern was validated");
            compile_minimatch(pattern.replace("/", "\0"), &disabled_model_match_options())
        });
        // Provider keys that differ only in case name one provider, so their rules combine.
        disabled_models
            .entry(provider)
            .or_insert_with(Vec::new)
            .extend(patterns);
    }
    disabled_models
}

/// Model IDs match case-insensitively; `/` is not a path separator in IDs.
fn disabled_model_match_options() -> MinimatchOptions {
    MinimatchOptions {
        nocase: true,
        nonegate: true,
        nocomment: true,
        ..Default::default()
    }
}

pub(super) fn is_model_disabled_in(
    disabled_models: &IndexMap<String, Vec<Minimatch>>,
    provider: &str,
    id: &str,
) -> bool {
    let Some(patterns) = disabled_models.get(&provider.to_lowercase()) else {
        return false;
    };
    let id = JsString::from(id).replace("/", "\0");
    patterns.iter().any(|pattern| pattern.matches(id.clone(), false))
}

pub(super) fn store_request_config(state: &mut RegistryState, provider: &str, config: &JsValue) {
    if config.get("apiKey").is_none()
        && config.get("headers").is_none()
        && config.get("authHeader").and_then(JsValue::as_bool) != Some(true)
    {
        return;
    }
    state.provider_requests.insert(
        provider.into(),
        ProviderRequestConfig {
            api_key: config.get("apiKey").and_then(JsValue::as_string).cloned(),
            headers: config
                .get("headers")
                .map(|value| js_json::from_value(value).expect("validated headers")),
            auth_header: config.get("authHeader").and_then(JsValue::as_bool).unwrap_or(false),
        },
    );
}
pub(super) fn store_model_headers(state: &mut RegistryState, provider: &str, id: &JsString, headers: Option<&JsValue>) {
    // Model and provider identities use the approved scalar domain.
    let key = (
        provider.to_owned(),
        id.to_utf8().expect("model identity must be scalar"),
    );
    let headers: Option<IndexMap<String, JsString>> =
        headers.map(|value| js_json::from_value(value).expect("validated headers"));
    if let Some(headers) = headers.filter(|headers| !headers.is_empty()) {
        state.model_headers.insert(key, headers);
    } else {
        state.model_headers.shift_remove(&key);
    }
}
pub(super) fn store_typed_model_headers(
    state: &mut RegistryState,
    provider: &str,
    id: &str,
    headers: Option<IndexMap<String, JsString>>,
) {
    let key = (provider.to_owned(), id.to_owned());
    if let Some(headers) = headers.filter(|headers| !headers.is_empty()) {
        state.model_headers.insert(key, headers);
    } else {
        state.model_headers.shift_remove(&key);
    }
}
fn merge_objects(base: Option<&JsValue>, overrides: Option<&JsValue>) -> Option<JsValue> {
    if overrides.is_none() {
        return base.cloned();
    }
    let mut result = base.and_then(JsValue::as_object).cloned().unwrap_or_default();
    if let Some(overrides) = overrides.and_then(JsValue::as_object) {
        for (key, value) in js_json::object_entries_lossless(overrides) {
            result.insert(key.clone(), value.clone());
        }
    }
    Some(JsValue::Object(result))
}
fn merge_compat_properties(base: Option<&JsValue>, overrides: Option<&JsValue>) -> JsObject {
    let mut merged = JsObject::new();
    for value in base.into_iter().chain(overrides) {
        let properties = spread_compat_properties(value);
        for (key, value) in js_json::object_entries_lossless(&properties) {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

fn merge_openrouter_routing(base: Option<&JsValue>, overrides: Option<&JsValue>) -> JsObject {
    let mut merged = merge_compat_properties(base, overrides);
    let (Some(base), Some(overrides)) = (
        base.and_then(JsValue::as_object),
        overrides.and_then(JsValue::as_object),
    ) else {
        return merged;
    };

    for (key, override_value) in js_json::object_entries_lossless(overrides) {
        let Some(base_value) = base.get(key).and_then(JsValue::as_object) else {
            continue;
        };
        let Some(override_value) = override_value.as_object() else {
            continue;
        };
        let mut nested = base_value.clone();
        for (nested_key, value) in js_json::object_entries_lossless(override_value) {
            nested.insert(nested_key.clone(), value.clone());
        }
        merged.insert(key.clone(), JsValue::Object(nested));
    }
    merged
}

fn merge_compat(base: Option<&JsValue>, overrides: Option<&JsValue>) -> Option<JsValue> {
    // Frozen282 preserves the base when there is no truthy override. With an
    // override, :286/:292-310 spread both values, even if one is absent.
    if !overrides.is_some_and(js_json::is_truthy) {
        return base.cloned();
    }
    let mut merged = merge_compat_properties(base, overrides);
    for key in ["openRouterRouting", "vercelGatewayRouting", "chatTemplateKwargs"] {
        let base = base.and_then(|base| base.get(key));
        let overrides = overrides.and_then(|overrides| overrides.get(key));
        if base.is_some_and(js_json::is_truthy) || overrides.is_some_and(js_json::is_truthy) {
            let properties = if key == "openRouterRouting" {
                merge_openrouter_routing(base, overrides)
            } else {
                merge_compat_properties(base, overrides)
            };
            merged.insert(key.into(), JsValue::Object(properties));
        }
    }
    Some(JsValue::Object(merged))
}
pub(super) fn merge_model_compat(model: &mut JsObject, overrides: Option<&JsValue>) {
    let compat = merge_compat(model.get(&JsString::from("compat")), overrides);
    if let Some(compat) = compat {
        model.insert("compat".into(), compat);
    }
}
pub(super) fn apply_model_override(model: &mut JsValue, overrides: &JsValue) {
    let object = model.as_object_mut().expect("model object");
    for key in ["name", "reasoning", "input", "contextWindow", "maxTokens"] {
        if let Some(value) = overrides.get(key) {
            object.insert(key.into(), value.clone());
        }
    }
    if let Some(value) = merge_objects(
        object.get(&JsString::from("thinkingLevelMap")),
        overrides.get("thinkingLevelMap"),
    ) {
        object.insert("thinkingLevelMap".into(), value);
    }
    if let Some(cost) = overrides.get("cost") {
        let base = object.get(&JsString::from("cost")).expect("model cost");
        let merged: JsObject = ["input", "output", "cacheRead", "cacheWrite"]
            .into_iter()
            .map(|key| {
                (
                    key.into(),
                    cost.get(key).or_else(|| base.get(key)).expect("cost field").clone(),
                )
            })
            .collect();
        object.insert("cost".into(), JsValue::Object(merged));
    }
    merge_model_compat(object, overrides.get("compat"));
}
pub(super) fn parse_custom_model(
    provider: &str,
    definition: &JsValue,
    config: &JsValue,
    defaults: Option<&Model>,
) -> Result<Option<Model>, JsString> {
    let api = definition
        .get("api")
        .or_else(|| config.get("api"))
        .cloned()
        .or_else(|| defaults.map(|model| JsValue::String(model.api.as_str().into())));
    let url = definition
        .get("baseUrl")
        .or_else(|| config.get("baseUrl"))
        .cloned()
        .or_else(|| defaults.map(|model| JsValue::String(model.base_url.clone())));
    let (Some(api), Some(url)) = (api, url) else {
        return Ok(None);
    };
    let id = definition.get("id").expect("validated id");
    let mut object: JsObject = [
        ("id", id.clone()),
        ("name", definition.get("name").unwrap_or(id).clone()),
        ("api", api),
        ("provider", JsValue::String(provider.into())),
        ("baseUrl", url),
        (
            "reasoning",
            definition.get("reasoning").cloned().unwrap_or(JsValue::Bool(false)),
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect();
    if let Some(value) = definition.get("thinkingLevelMap") {
        object.insert("thinkingLevelMap".into(), value.clone());
    }
    for (key, default) in [
        ("input", serde_json::json!(["text"])),
        (
            "cost",
            serde_json::json!({"input":0,"output":0,"cacheRead":0,"cacheWrite":0}),
        ),
        ("contextWindow", serde_json::json!(128000)),
        ("maxTokens", serde_json::json!(16384)),
    ] {
        object.insert(key.into(), definition.get(key).cloned().unwrap_or(default.into()));
    }
    if let Some(compat) = merge_compat(config.get("compat"), definition.get("compat")) {
        object.insert("compat".into(), compat);
    }
    js_json::from_value(&JsValue::Object(object))
        .map(Some)
        .map_err(|error| error.to_string().into())
}
pub(super) fn validate_model_header_names(
    provider: &str,
    id: &JsString,
    headers: Option<&JsValue>,
) -> Result<(), String> {
    let id = js_json::stringify_lossless(&JsValue::String(id.clone()));
    validate_opaque_header_names(headers, &format!("provider {provider}, model {id}"))
}

pub(super) fn validate_config(providers: &JsObject) -> Result<(), JsString> {
    let builtins = compat::get_providers();
    for (provider, config) in js_json::object_entries_lossless(providers) {
        let provider_id = provider
            .to_utf8()
            .map_err(|_| JsString::from("models.json provider ID contains an unpaired UTF-16 unit"))?;
        let models = config
            .get("models")
            .and_then(JsValue::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let builtin = builtins.contains(&provider_id);
        if models.is_empty() && !has_provider_settings(config) {
            return Err(js_format!(
                "Provider {}: must specify \"disabled\", \"disabledModels\", \"baseUrl\", \"headers\", \"apiKey\", \"compat\", \"modelOverrides\", or \"models\".",
                provider
            ));
        }
        if !models.is_empty() && !builtin && config.get("baseUrl").is_none() {
            return Err(js_format!(
                "Provider {}: \"baseUrl\" is required when defining custom models.",
                provider
            ));
        }
        validate_opaque_header_names(config.get("headers"), &format!("provider {provider_id}"))?;
        if let Some(overrides) = config.get("modelOverrides").and_then(JsValue::as_object) {
            for (id, model) in js_json::object_entries_lossless(overrides) {
                validate_model_header_names(&provider_id, id, model.get("headers"))?;
            }
        }
        let requires_model_api = !builtin && config.get("api").is_none();
        for model in models {
            validate_custom_model(&provider_id, model, requires_model_api)?;
        }
    }
    Ok(())
}

fn has_provider_settings(config: &JsValue) -> bool {
    if config.get("disabled").and_then(JsValue::as_bool) == Some(true) {
        return true;
    }
    let settings = ["baseUrl", "headers", "apiKey", "compat", "disabledModels"];
    settings.iter().any(|key| config.get(key).is_some())
        || config
            .get("modelOverrides")
            .and_then(JsValue::as_object)
            .is_some_and(|overrides| !overrides.is_empty())
}

fn validate_custom_model(provider: &str, model: &JsValue, requires_model_api: bool) -> Result<(), JsString> {
    let id = model.get("id").and_then(JsValue::as_string).expect("validated id");
    if id.to_utf8().is_err() {
        return Err("model ID contains an unpaired UTF-16 unit".into());
    }
    validate_model_header_names(provider, id, model.get("headers"))?;
    if requires_model_api && model.get("api").is_none() {
        return Err(js_format!(
            "Provider {}, model {}: no \"api\" specified. Set at provider or model level.",
            provider,
            id
        ));
    }
    for field in ["contextWindow", "maxTokens"] {
        if model
            .get(field)
            .and_then(JsValue::as_f64)
            .is_some_and(|value| value <= 0.0)
        {
            return Err(js_format!("Provider {}, model {}: invalid {}", provider, id, field));
        }
    }
    Ok(())
}
