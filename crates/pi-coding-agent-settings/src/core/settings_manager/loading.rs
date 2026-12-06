//! Settings parsing, legacy-key migration, load errors and layered merging.

use super::*;

pub(super) struct SettingsLoad {
    pub(super) settings: Settings,
    pub(super) error: Option<JsString>,
}

fn removed_compaction_setting_error(settings: &Settings) -> Option<JsString> {
    let compaction = settings.get("compaction")?.as_object()?;
    compaction
        .contains_key("thresholdPercent")
        .then(|| "compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens".into())
}

pub(super) fn load_errors_for_scope(scope: SettingsScope, load: &SettingsLoad) -> Vec<SettingsError> {
    let mut errors = Vec::with_capacity(2);
    if let Some(error) = &load.error {
        errors.push(SettingsError {
            scope,
            message: error.clone(),
        });
    }
    if let Some(error) = removed_compaction_setting_error(&load.settings) {
        errors.push(SettingsError { scope, message: error });
    }
    errors
}

pub(super) fn parse_settings(content: &str) -> Result<Settings, SettingsFailure> {
    js_json::parse_lossless(content)
        .map_err(|error| SettingsFailure::new(error.to_string()))?
        .into_object()
        .ok_or_else(|| SettingsFailure::new("Settings must be a JSON object"))
}

pub(super) fn migrate_settings(settings: &mut Settings) {
    if settings.contains_key("queueMode") && !settings.contains_key("steeringMode") {
        let queue_mode = settings.get("queueMode").cloned().unwrap_or(Value::Null);
        settings.insert("steeringMode".into(), queue_mode);
        settings.shift_remove("queueMode");
    }

    if !settings.contains_key("transport")
        && let Some(websockets) = settings.get("websockets").and_then(Value::as_bool)
    {
        settings.insert(
            "transport".into(),
            Value::String(if websockets { "websocket" } else { "sse" }.into()),
        );
        settings.shift_remove("websockets");
    }

    if let Some(skills_settings) = settings.get("skills").cloned().and_then(Value::into_object) {
        if let Some(enable) = skills_settings.get("enableSkillCommands")
            && !settings.contains_key("enableSkillCommands")
        {
            settings.insert("enableSkillCommands".into(), enable.clone());
        }
        match skills_settings.get("customDirectories").and_then(Value::as_array) {
            Some(directories) if !directories.is_empty() => {
                settings.insert("skills".into(), Value::Array(directories.clone()));
            }
            _ => {
                settings.shift_remove("skills");
            }
        }
    }

    if enum_literal(settings.get("approvalPreset")).as_deref() == Some("llm-approved") {
        settings.insert("approvalPreset".into(), Value::String("llm-approved-deny".into()));
    }

    if let Some(retry) = settings.get("retry").cloned().and_then(Value::into_object) {
        let mut retry = retry;
        if let Some(provider) = retry.get("provider") {
            let mut provider = provider.as_object().cloned().unwrap_or_default();
            let max_delay = retry.get("maxDelayMs").and_then(Value::as_f64);
            let provider_delay = provider.get("maxRetryDelayMs");
            if let Some(max_delay) = max_delay
                && provider_delay.is_none_or(Value::is_null)
            {
                provider.insert("maxRetryDelayMs".into(), json_number(max_delay));
                retry.insert("provider".into(), Value::Object(provider));
            }
        } else if let Some(max_delay) = retry.get("maxDelayMs").and_then(Value::as_f64) {
            let mut provider = JsObject::new();
            provider.insert("maxRetryDelayMs".into(), json_number(max_delay));
            retry.insert("provider".into(), Value::Object(provider));
        }
        retry.shift_remove("maxDelayMs");
        settings.insert("retry".into(), Value::Object(retry));
    }
}

/// `JSON.stringify` writes non-finite numbers as `null`.
pub(super) fn json_number(value: f64) -> Value {
    if value.is_finite() {
        Value::Number(value)
    } else {
        Value::Null
    }
}

pub(super) fn deep_merge_settings(base: &Settings, overrides: &Settings) -> Settings {
    let mut result = base.clone();
    for (key, override_value) in overrides {
        let merged = match (base.get(key), override_value) {
            (Some(Value::Object(base_nested)), Value::Object(override_nested)) => {
                Value::Object(deep_merge_settings(base_nested, override_nested))
            }
            _ => override_value.clone(),
        };
        result.insert(key.clone(), merged);
    }
    result
}

pub(super) fn merge_settings_layers(global: &Settings, project: &Settings, overrides: &Settings) -> Settings {
    let with_project = deep_merge_settings(global, project);
    deep_merge_settings(&with_project, overrides)
}
