use super::*;

pub(super) fn append_opencode(data: &JsValue, models: &mut Vec<JsValue>) -> Result<(), GeneratorError> {
    for (provider, path) in [
        ("opencode", "https://opencode.ai/zen"),
        ("opencode-go", "https://opencode.ai/zen/go"),
    ] {
        for entry in values::tool_models(data, provider)? {
            let (owned_id, owned_model) = entry?;
            let (id, source) = (&owned_id, &owned_model);
            if equal(field(source, "status"), "deprecated") {
                continue;
            }
            models.push(build_opencode_model(id, source, provider, path)?);
        }
    }
    Ok(())
}

fn build_opencode_model(
    id: &JsString,
    source: &JsValue,
    provider: &str,
    path: &str,
) -> Result<JsValue, GeneratorError> {
    let npm = field(field(source, "provider"), "npm");
    let mut api = "openai-completions";
    let mut base = format!("{path}/v1");
    let mut compat = object([]);
    if equal(npm, "@ai-sdk/openai") {
        api = "openai-responses";
    } else if equal(npm, "@ai-sdk/anthropic") {
        api = "anthropic-messages";
        base = path.to_owned();
    } else if equal(npm, "@ai-sdk/google") {
        api = "google-generative-ai";
    } else if equal(npm, "@ai-sdk/alibaba") {
        set(&mut compat, "cacheControlFormat", text("anthropic"));
    }
    if provider == "opencode" && id == "grok-build-0.1" {
        set(&mut compat, "supportsReasoningEffort", JsValue::Bool(false));
    }
    if id == "kimi-k2.6" {
        set(&mut compat, "thinkingFormat", text("deepseek"));
        set(&mut compat, "supportsReasoningEffort", JsValue::Bool(false));
    }
    if provider == "opencode-go" {
        if matches_id(id, &["minimax-m2.7", "qwen3.5-plus", "qwen3.6-plus"]) {
            api = "openai-completions";
            base = format!("{path}/v1");
        }
        if matches_id(id, &["qwen3.5-plus", "qwen3.6-plus"]) {
            set(&mut compat, "thinkingFormat", text("qwen"));
        }
    }
    if api == "openai-completions" {
        update_opencode_completions_compat(&mut compat, id, provider);
    }
    let mut model = source_model(id, source, provider, api, &base)?;
    if matches!(&compat, JsValue::Object(map) if !map.is_empty()) {
        insert_before(&mut model, "contextWindow", object([("compat", compat)]));
    }
    Ok(model)
}

fn update_opencode_completions_compat(compat: &mut JsValue, id: &JsString, provider: &str) {
    set(compat, "maxTokensField", text("max_tokens"));
    let unsupported = if provider == "opencode" {
        matches_id(
            id,
            &[
                "deepseek-v4-flash",
                "deepseek-v4-pro",
                "kimi-k2.5",
                "kimi-k2.6",
                "minimax-m2.7",
            ],
        )
    } else {
        id == "kimi-k2.6"
    };
    if unsupported {
        set(compat, "supportsLongCacheRetention", JsValue::Bool(false));
    }
}
