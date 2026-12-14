//! Default agent profiles, enum parsing and JSON value accessors over a settings document.

use super::*;

pub(super) fn default_agent_profile(name: &str) -> Option<AgentProfileSettings> {
    let profile = match name {
        "browser" => AgentProfileSettings {
            context: Some(AgentProfileContext::Fresh),
            model: None,
            thinking_level: None,
            tools: Some(vec!["browser-cli".into()]),
            implement_as: None,
        },
        "explore" => AgentProfileSettings {
            context: None,
            model: Some("openai/gpt-5-mini".into()),
            thinking_level: Some(AgentProfileThinkingLevel::Low),
            tools: None,
            implement_as: None,
        },
        "implement" => AgentProfileSettings {
            context: None,
            model: Some("openai/gpt-5.5".into()),
            thinking_level: Some(AgentProfileThinkingLevel::Medium),
            tools: None,
            implement_as: None,
        },
        "foreman" => AgentProfileSettings {
            context: Some(AgentProfileContext::Fresh),
            model: None,
            thinking_level: Some(AgentProfileThinkingLevel::Medium),
            tools: None,
            implement_as: None,
        },
        "verifier" => AgentProfileSettings {
            context: None,
            model: Some("openai/gpt-5-mini".into()),
            thinking_level: Some(AgentProfileThinkingLevel::Low),
            tools: None,
            implement_as: None,
        },
        "documentation-update" => AgentProfileSettings {
            context: None,
            model: Some("openai/gpt-5-mini".into()),
            thinking_level: Some(AgentProfileThinkingLevel::Low),
            tools: None,
            implement_as: None,
        },
        "reviewer" => AgentProfileSettings {
            context: Some(AgentProfileContext::Fresh),
            model: Some("openai/gpt-5.5".into()),
            thinking_level: Some(AgentProfileThinkingLevel::Medium),
            tools: None,
            implement_as: None,
        },
        _ => return None,
    };
    Some(profile)
}

pub(super) fn parse_queue_mode(value: Option<&str>) -> Option<pi_agent_core::harness::QueueMode> {
    match value {
        Some("all") => Some(pi_agent_core::harness::QueueMode::All),
        Some("one-at-a-time") => Some(pi_agent_core::harness::QueueMode::OneAtATime),
        _ => None,
    }
}

pub(super) fn parse_thinking_level(value: Option<&str>) -> Option<ThinkingLevel> {
    match value {
        Some("off") => Some(ThinkingLevel::Off),
        Some("minimal") => Some(ThinkingLevel::Minimal),
        Some("low") => Some(ThinkingLevel::Low),
        Some("medium") => Some(ThinkingLevel::Medium),
        Some("high") => Some(ThinkingLevel::High),
        Some("xhigh") => Some(ThinkingLevel::XHigh),
        Some("max") => Some(ThinkingLevel::Max),
        Some("ultra") => Some(ThinkingLevel::Ultra),
        _ => None,
    }
}

pub(super) fn parse_transport(value: Option<&str>) -> Option<Transport> {
    match value {
        Some("sse") => Some(Transport::Sse),
        Some("websocket") => Some(Transport::Websocket),
        Some("websocket-cached") => Some(Transport::WebsocketCached),
        Some("auto") => Some(Transport::Auto),
        _ => None,
    }
}

pub(super) fn parse_packages(value: Option<&Value>) -> Result<Vec<PackageSource>, SettingsFailure> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let entries = value
        .as_array()
        .ok_or_else(|| SettingsFailure::new("packages must be an array"))?;
    entries
        .iter()
        .map(|entry| {
            package_source_from_value(entry)
                .map_err(|error| SettingsFailure::new(format!("Invalid package source: {error}")))
        })
        .collect()
}

pub(super) fn packages_to_value(packages: &[PackageSource]) -> Value {
    Value::Array(
        packages
            .iter()
            .map(|package| js_json::to_value(package).expect("package source serializes"))
            .collect(),
    )
}

pub(super) fn strings_to_value(values: &[JsString]) -> Value {
    Value::Array(values.iter().map(|value| Value::String(value.clone())).collect())
}

pub(super) fn string_array(value: Option<&Value>) -> Option<Vec<JsString>> {
    let values = value?.as_array()?;
    values.iter().map(|value| value.as_string().cloned()).collect()
}

/// Settings enum values are ASCII literals. A string with unpaired units matches none of them,
/// so treating its failed UTF-8 conversion as "no literal" is exact, not lossy.
pub(super) fn enum_literal(value: Option<&Value>) -> Option<String> {
    value?.as_string()?.to_utf8().ok()
}

fn nested_value<'a>(settings: &'a Settings, field: &str, nested_key: &str) -> Option<&'a Value> {
    settings
        .get(field)
        .and_then(Value::as_object)
        .and_then(|object| object.get(nested_key))
}

pub(super) fn nested_number(settings: &Settings, field: &str, nested_key: &str) -> Option<f64> {
    nested_value(settings, field, nested_key).and_then(Value::as_f64)
}

pub(super) fn nested_bool(settings: &Settings, field: &str, nested_key: &str) -> Option<bool> {
    nested_value(settings, field, nested_key).and_then(Value::as_bool)
}

pub(super) fn nested_string<'a>(settings: &'a Settings, field: &str, nested_key: &str) -> Option<&'a JsString> {
    nested_value(settings, field, nested_key).and_then(Value::as_string)
}

pub(super) fn set_value(settings: &mut Settings, key: &str, value: Value) {
    settings.insert(key.into(), value);
}

pub(super) fn set_string(settings: &mut Settings, key: &str, value: impl Into<JsString>) {
    settings.insert(key.into(), Value::String(value.into()));
}

pub(super) fn set_bool(settings: &mut Settings, key: &str, value: bool) {
    settings.insert(key.into(), Value::Bool(value));
}

pub(super) fn set_number(settings: &mut Settings, key: &str, value: f64) {
    settings.insert(key.into(), json_number(value));
}

pub(super) fn set_string_array(settings: &mut Settings, key: &str, values: &[JsString]) {
    settings.insert(key.into(), strings_to_value(values));
}

pub(super) fn set_nested(settings: &mut Settings, field: &str, nested_key: &str, value: Value) {
    let mut object = settings
        .get(field)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    object.insert(nested_key.into(), value);
    settings.insert(field.into(), Value::Object(object));
}

pub(super) fn set_number_nested(settings: &mut Settings, field: &str, nested_key: &str, value: f64) {
    set_nested(settings, field, nested_key, json_number(value));
}

/// `Math.max(min, Math.floor(value))`; `NaN` stays `NaN`.
pub(super) fn js_floor_max(value: f64, min: f64) -> f64 {
    let floored = value.floor();
    if floored.is_nan() { floored } else { floored.max(min) }
}

/// `Math.max(min, Math.min(max, Math.floor(value)))`; `NaN` stays `NaN`.
pub(super) fn js_floor_clamp(value: f64, min: f64, max: f64) -> f64 {
    let floored = value.floor();
    if floored.is_nan() {
        floored
    } else {
        floored.min(max).max(min)
    }
}

pub(super) fn push_unique(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|existing| existing == value) {
        values.push(value.to_owned());
    }
}

pub(super) fn push_nested(values: &mut Vec<(String, Vec<String>)>, field: &str, nested_key: &str) {
    if let Some((_, nested)) = values.iter_mut().find(|(name, _)| name == field) {
        push_unique(nested, nested_key);
    } else {
        values.push((field.to_owned(), vec![nested_key.to_owned()]));
    }
}
