//! Catalog metadata mutations; native UTF-16 throughout.
use super::*;
use pi_js_compat::js_json::JsValueParts;

pub(super) fn merge(model: &mut JsValue, key: &str, patch: JsValue) {
    let mut value = match field(model, key) {
        JsValue::Object(map) => JsValue::Object(map.clone()),
        _ => object([]),
    };
    if let (JsValue::Object(value), JsValueParts::Object(patch)) = (&mut value, patch.into_parts()) {
        value.extend(patch);
    }
    set(model, key, value);
}

fn model_text(model: &JsValue, key: &str) -> Result<JsString, GeneratorError> {
    field(model, key)
        .as_string()
        .cloned()
        .ok_or_else(|| type_error(&format!("model.{key}.includes is not a function")))
}
fn one_of(value: &JsString, choices: &[&str]) -> bool {
    choices.iter().any(|choice| value == *choice)
}
fn contains_any(value: &JsString, choices: &[&str]) -> bool {
    choices.iter().any(|choice| value.contains(*choice))
}
fn adaptive(id: &JsString) -> bool {
    contains_any(
        id,
        &[
            "opus-4-6",
            "opus-4.6",
            "opus-4-7",
            "opus-4.7",
            "opus-4-8",
            "opus-4.8",
            "opus-5",
            "opus.5",
            "sonnet-4-6",
            "sonnet-4.6",
            "sonnet-5",
            "sonnet.5",
            "haiku-5",
            "haiku.5",
            "fable-5",
            "mythos-5",
        ],
    )
}
fn xhigh(id: &JsString) -> bool {
    contains_any(id, &["gpt-5.2", "gpt-5.3", "gpt-5.4", "gpt-5.5", "gpt-5.6", "gpt-6"])
}
/// Models that Anthropic documents for per-message effort on its own API, also with a date suffix.
fn per_message_effort(id: &JsString) -> bool {
    id_matches(
        id,
        r"^claude-(?:(?:fable|mythos)-5-[12]|opus-5(?:-[56])?|sonnet-5-[56]|haiku-5-5)(?:-\d{8})?$",
    )
}
fn temperature_unsupported(id: &JsString) -> bool {
    contains_any(
        &id.to_lowercase(),
        &[
            "opus-4-7",
            "opus-4.7",
            "opus-4-8",
            "opus-4.8",
            "opus-5",
            "opus.5",
            "sonnet-5-5",
            "sonnet-5.5",
            "haiku-5-5",
            "haiku-5.5",
        ],
    )
}
fn default_compat() -> JsValue {
    literal(
        &json!({"supportsStore":true,"supportsDeveloperRole":true,"supportsReasoningEffort":true,"supportsUsageInStreaming":true,"maxTokensField":"max_completion_tokens","requiresToolResultName":false,"requiresAssistantAfterToolResult":false,"requiresThinkingAsText":false,"requiresReasoningContentOnAssistantMessages":false,"thinkingFormat":"openai","openRouterRouting":{},"vercelGatewayRouting":{},"chatTemplateKwargs":{},"zaiToolStream":false,"supportsStrictMode":true,"sendSessionAffinityHeaders":false,"supportsLongCacheRetention":true}),
    )
}

pub(super) fn detect_compat(model: &JsValue) -> Result<JsValue, GeneratorError> {
    use crate::api::openai_completions::detect_chat_compat;
    use crate::types::{MaxTokensField, ThinkingFormat};

    let provider = model_text(model, "provider")?;
    let base = model_text(model, "baseUrl")?;
    let id = model_text(model, "id")?;
    let detected = detect_chat_compat(
        |name| provider == name,
        |host| base.contains(host),
        |prefix| id.starts_with(prefix),
        one_of(&id, &["deepseek-ai/DeepSeek-R1", "MiniMaxAI/MiniMax-M2.7"]),
    );
    let mut compat = default_compat();
    for (key, value) in [
        ("supportsStore", detected.supports_store),
        ("supportsDeveloperRole", detected.supports_developer_role),
        ("supportsReasoningEffort", detected.supports_reasoning_effort),
        (
            "requiresReasoningContentOnAssistantMessages",
            detected.requires_reasoning_content_on_assistant_messages,
        ),
        ("supportsStrictMode", detected.supports_strict_mode),
        ("supportsLongCacheRetention", detected.supports_long_cache_retention),
    ] {
        set(&mut compat, key, JsValue::Bool(value));
    }
    let max_tokens_field = match detected.max_tokens_field {
        MaxTokensField::MaxTokens => "max_tokens",
        MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
    };
    set(&mut compat, "maxTokensField", text(max_tokens_field));
    let format = match detected.thinking_format {
        ThinkingFormat::Deepseek => "deepseek",
        ThinkingFormat::Zai => "zai",
        ThinkingFormat::Together => "together",
        ThinkingFormat::AntLing => "ant-ling",
        ThinkingFormat::Openrouter => "openrouter",
        _ => "openai",
    };
    set(&mut compat, "thinkingFormat", text(format));
    if detected.cache_control_format.is_some() {
        let map = compat.as_object_mut().expect("compat is an object");
        let affinity = map.shift_remove(&JsString::from("sendSessionAffinityHeaders")).unwrap();
        let retention = map.shift_remove(&JsString::from("supportsLongCacheRetention")).unwrap();
        map.insert("cacheControlFormat".into(), text("anthropic"));
        map.insert("sendSessionAffinityHeaders".into(), affinity);
        map.insert("supportsLongCacheRetention".into(), retention);
    }
    Ok(compat)
}

fn apply_completions(model: &mut JsValue) -> Result<(), GeneratorError> {
    if !equal(field(model, "api"), "openai-completions") {
        return Ok(());
    }
    let detected = detect_compat(model)?;
    let defaults = default_compat();
    let mut delta = object([]);
    for (key, value) in entries(&detected) {
        if defaults.as_object().unwrap().get(key) == Some(value) {
            continue;
        }
        delta.as_object_mut().unwrap().insert(key.clone(), value.clone());
    }
    if let (JsValue::Object(delta), JsValue::Object(existing)) = (&mut delta, field(model, "compat")) {
        delta.extend(existing.clone());
    }
    if delta.as_object().unwrap().is_empty() {
        model.as_object_mut().unwrap().shift_remove(&JsString::from("compat"));
    } else {
        set(model, "compat", delta);
    }
    Ok(())
}

fn id_matches(id: &JsString, pattern: &str) -> bool {
    pi_js_compat::js_regex::JsRegex::new(pattern)
        .expect("frozen constant regexp")
        .is_match(id.to_lowercase())
}

fn merge_thinking_levels(model: &mut JsValue, levels: serde_json::Value) {
    merge(model, "thinkingLevelMap", literal(&levels));
}

fn apply_api_thinking(model: &mut JsValue, id: &JsString, provider: &JsString, api: &JsString) {
    if api == "openai-responses" {
        apply_openai_responses_thinking(model, id, provider);
    }
    if xhigh(id) {
        merge_thinking_levels(model, json!({"xhigh":"xhigh"}));
    }
    if provider == "openai" && id == "gpt-5.5" {
        merge_thinking_levels(model, json!({"minimal":null}));
    }
    if id.ends_with("gpt-5.5-pro") {
        merge_thinking_levels(model, json!({"off":null,"minimal":null,"low":null}));
    }
    if contains_any(id, &["opus-4-6", "opus-4.6"]) {
        merge_thinking_levels(model, json!({"xhigh":"max"}));
    }
    if contains_any(id, &["opus-4-7", "opus-4.7", "opus-4-8", "opus-4.8"]) {
        merge_thinking_levels(model, json!({"xhigh":"xhigh"}));
    }
    if api == "anthropic-messages" {
        apply_anthropic_thinking(model, id);
        if provider == "anthropic" && per_message_effort(id) {
            merge(model, "compat", literal(&json!({"supportsPerMessageEffort":true})));
        }
    }
    if api == "openai-completions" && id.contains("deepseek-v4") {
        let map = if provider == "openrouter" {
            json!({"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"})
        } else {
            json!({"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"})
        };
        merge_thinking_levels(model, map);
    }
}

fn apply_openai_responses_thinking(model: &mut JsValue, id: &JsString, provider: &JsString) {
    if id.starts_with("gpt-5") {
        merge_thinking_levels(model, json!({"off":null}));
    }
    if provider == "openai"
        && one_of(
            id,
            &[
                "gpt-5.1",
                "gpt-5.2",
                "gpt-5.3-codex",
                "gpt-5.4",
                "gpt-5.4-mini",
                "gpt-5.4-nano",
                "gpt-5.5",
            ],
        )
    {
        merge_thinking_levels(model, json!({"off":"none"}));
    }
}

fn apply_anthropic_thinking(model: &mut JsValue, id: &JsString) {
    if id.contains("fable-5") {
        merge_thinking_levels(model, json!({"off":null,"xhigh":"xhigh"}));
    }
    if adaptive(id) {
        merge(model, "compat", literal(&json!({"forceAdaptiveThinking":true})));
    }
    if temperature_unsupported(id) {
        merge(model, "compat", literal(&json!({"supportsTemperature":false})));
    }
}

fn apply_google_thinking(model: &mut JsValue, id: &JsString, api: &JsString) {
    if !one_of(api, &["google-generative-ai", "google-vertex"]) {
        return;
    }
    if id_matches(id, r"gemini-3(?:\.\d+)?-pro") {
        merge_thinking_levels(
            model,
            json!({"off":null,"minimal":null,"low":"LOW","medium":null,"high":"HIGH"}),
        );
    }
    if id_matches(id, r"gemini-3(?:\.\d+)?-flash")
        || one_of(&id.to_lowercase(), &["gemini-flash-latest", "gemini-flash-lite-latest"])
    {
        merge_thinking_levels(model, json!({"off":null}));
    }
    if id_matches(id, r"gemma-?4") {
        merge_thinking_levels(
            model,
            json!({"off":null,"minimal":"MINIMAL","low":null,"medium":null,"high":"HIGH"}),
        );
    }
}

fn is_openrouter_mandatory_reasoning_gemini(id: &JsString) -> bool {
    let id = id.to_lowercase();
    if !id.starts_with("google/gemini-") {
        return false;
    }
    [
        r"gemini-2\.5-pro",
        r"gemini-3(?:\.\d+)?-pro",
        r"gemini-3\.[5-9]-flash",
        r"gemini-4-",
    ]
    .iter()
    .any(|pattern| {
        pi_js_compat::js_regex::JsRegex::new(*pattern)
            .expect("frozen constant regexp")
            .is_match(&id)
    })
}

fn apply_provider_thinking(model: &mut JsValue, id: &JsString, provider: &JsString) {
    if provider == "groq" && id == "qwen/qwen3-32b" {
        merge_thinking_levels(model, json!({"minimal":null,"low":null,"medium":null,"high":"default"}));
    }
    if one_of(provider, &["openai-codex", "openai-codex-gc", "openai-codex-team"]) {
        apply_codex_thinking(model, id);
    }
    if one_of(provider, &["moonshotai", "moonshotai-cn"]) && one_of(id, &["kimi-k2.7-code", "kimi-k2.7-code-highspeed"])
    {
        merge_thinking_levels(model, json!({"off":null}));
    }
    if provider == "openrouter" {
        apply_openrouter_thinking(model, id);
    }
    if provider == "fireworks" && id.contains("glm-5p2") {
        merge_thinking_levels(
            model,
            json!({"off":"none","minimal":null,"low":"high","medium":"high","xhigh":"max"}),
        );
    }
    if provider == "opencode-go" {
        apply_opencode_go_thinking(model, id);
    }
    if provider == "opencode" && id == "grok-build-0.1" {
        merge_thinking_levels(model, json!({"off":null,"minimal":null,"low":null,"medium":null}));
    }
    if provider == "ant-ling" && is_truthy(field(model, "reasoning")) {
        merge_thinking_levels(
            model,
            json!({"off":null,"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"}),
        );
    }
}

fn apply_opencode_go_thinking(model: &mut JsValue, id: &JsString) {
    if id == "glm-5.2" {
        merge_thinking_levels(
            model,
            json!({"off":null,"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"}),
        );
    }
    if id == "kimi-k2.6" {
        merge_thinking_levels(model, json!({"minimal":null,"low":null,"medium":null}));
    }
}

fn apply_codex_thinking(model: &mut JsValue, id: &JsString) {
    if xhigh(id) {
        merge_thinking_levels(model, json!({"minimal":"low"}));
    }
    if id == "gpt-5.6-sol" {
        merge_thinking_levels(model, json!({"max":"max","ultra":"max"}));
    }
    if id == "gpt-6-astra" {
        merge_thinking_levels(model, json!({"off":null,"max":"max"}));
    }
}

fn apply_openrouter_thinking(model: &mut JsValue, id: &JsString) {
    if id.starts_with("inception/mercury-2") {
        merge_thinking_levels(model, json!({"off":null}));
    }
    if is_truthy(field(model, "reasoning")) && is_openrouter_mandatory_reasoning_gemini(id) {
        // These OpenRouter Gemini endpoints reject explicit reasoning.effort="none".
        merge_thinking_levels(model, json!({"off":null}));
    }
    if id == "z-ai/glm-5.2" {
        merge_thinking_levels(model, json!({"xhigh":"xhigh"}));
    }
}

fn thinking_model_id(model: &JsValue) -> Result<JsString, GeneratorError> {
    let first_starts_with = equal(field(model, "api"), "openai-responses");
    let first_method = if first_starts_with { "startsWith" } else { "includes" };
    let missing_receiver = match model.get("id") {
        Some(JsValue::String(id)) => return Ok(id.clone()),
        None => "undefined",
        Some(JsValue::Null) => "null",
        Some(JsValue::Array(_)) if !first_starts_with => {
            // Arrays implement includes, but not the next call at frozen480.
            return Err(type_error("model.id.endsWith is not a function"));
        }
        _ => {
            let expression = if first_starts_with {
                "model.id.startsWith"
            } else {
                "modelId.includes"
            };
            return Err(type_error(&format!("{expression} is not a function")));
        }
    };
    Err(type_error(&format!(
        "Cannot read properties of {missing_receiver} (reading '{first_method}')"
    )))
}

/// Final metadata pass: thinking first, then completions compatibility.
pub fn apply_model_metadata(model: &mut JsValue) -> Result<(), GeneratorError> {
    let id = thinking_model_id(model)?;
    let provider = model_text(model, "provider")?;
    let api = model_text(model, "api")?;
    apply_api_thinking(model, &id, &provider, &api);
    apply_google_thinking(model, &id, &api);
    apply_provider_thinking(model, &id, &provider);
    apply_completions(model)
}
