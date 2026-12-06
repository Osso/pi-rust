//! Chat-completions request parameter construction.

use super::*;

// Frozen607/729: lookup preserves missing, explicit null and native string units.
fn map_value(model: &Model, level: ModelThinkingLevel) -> Option<Option<JsString>> {
    model
        .thinking_level_map
        .as_ref()
        .and_then(|map| map.get(&level))
        .cloned()
}

/// `map[level] ?? fallback` for a requested effort string.
fn nullish_effort(model: &Model, effort: &str) -> JsString {
    // Frozen633/640/657/662/668 uses ??, not truthiness.
    ModelThinkingLevel::parse(effort)
        .and_then(|level| map_value(model, level))
        .flatten()
        .unwrap_or_else(|| effort.into())
}

fn insert_nullish_reasoning_effort(
    params: &mut JsObject,
    model: &Model,
    effort: Option<&str>,
    supports_reasoning_effort: bool,
) {
    if let Some(effort) = effort
        && supports_reasoning_effort
    {
        params.insert(
            "reasoning_effort".into(),
            JsValue::String(nullish_effort(model, effort)),
        );
    }
}

/// `map[level]` where a missing key falls back to the requested effort and an
/// explicit `null` stays `None`.
fn strict_effort(model: &Model, effort: &str) -> Option<JsString> {
    match ModelThinkingLevel::parse(effort).and_then(|level| map_value(model, level)) {
        None => Some(effort.into()),
        Some(value) => value,
    }
}

/// `map.off`; `None` means the key is absent, `Some(None)` means explicit null.
fn off_value(model: &Model) -> Option<Option<JsString>> {
    map_value(model, ModelThinkingLevel::Off)
}

fn resolve_chat_template_kwarg_value(model: &Model, effort: Option<&str>, value: &JsValue) -> Option<JsValue> {
    // Frozen717-731: primitive values pass through, every non-null object
    // follows the variable path (including unknown variable names and arrays).
    if !matches!(value, JsValue::Object(_) | JsValue::Array(_)) {
        return Some(value.clone());
    }
    if effort.is_none() && value.get("omitWhenOff").is_some_and(pi_js_compat::js_json::is_truthy) {
        return None;
    }
    if value
        .get("$var")
        .and_then(JsValue::as_string)
        .is_some_and(|value| value == "thinking.enabled")
    {
        return Some(JsValue::Bool(effort.is_some()));
    }
    match effort {
        Some(effort) => strict_effort(model, effort).map(JsValue::String),
        None => off_value(model).flatten().map(JsValue::String),
    }
}

fn build_chat_template_values(model: &Model, effort: Option<&str>, values: &JsValue) -> Option<JsValue> {
    // Frozen702: Object.entries enumerates own numeric keys before string keys.
    let properties = spread_compat_properties(values);
    let resolved = pi_js_compat::js_json::object_entries_lossless(&properties)
        .into_iter()
        .filter_map(|(key, value)| {
            resolve_chat_template_kwarg_value(model, effort, value).map(|value| (key.clone(), value))
        })
        .collect::<JsObject>();
    (!resolved.is_empty()).then_some(JsValue::Object(resolved))
}

pub fn build_params(
    model: &Model,
    context: &Context,
    stream_options: &StreamOptions,
    options: &OpenAICompletionsOptions,
    compat: &ResolvedOpenAICompletionsCompat,
    cache_retention: CacheRetention,
) -> JsValue {
    let messages = convert_messages(model, context, compat);
    let cache_control = get_compat_cache_control(compat, cache_retention);

    let mut params = JsObject::new();
    params.insert("model".into(), JsValue::String(model.id.clone().into()));
    params.insert("messages".into(), JsValue::Array(messages.clone()));
    params.insert("stream".into(), JsValue::Bool(true));
    if ((model.base_url.contains("api.openai.com") && cache_retention != CacheRetention::None)
        || (cache_retention == CacheRetention::Long && compat.supports_long_cache_retention))
        && let Some(key) = clamp_openai_prompt_cache_key(stream_options.session_id.as_ref())
    {
        params.insert("prompt_cache_key".into(), JsValue::String(key));
    }
    if cache_retention == CacheRetention::Long && compat.supports_long_cache_retention {
        params.insert("prompt_cache_retention".into(), JsValue::String("24h".into()));
    }
    if compat.supports_usage_in_streaming {
        params.insert(
            "stream_options".into(),
            lossless_object(vec![("include_usage", JsValue::Bool(true))]),
        );
    }
    if compat.supports_store {
        params.insert("store".into(), JsValue::Bool(false));
    }
    if let Some(max_tokens) = stream_options.max_tokens.filter(|max_tokens| *max_tokens != 0.0) {
        let field = match compat.max_tokens_field {
            MaxTokensField::MaxTokens => "max_tokens",
            MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
        };
        params.insert(field.into(), js_number_value(max_tokens).into());
    }
    if let Some(temperature) = stream_options.temperature {
        params.insert("temperature".into(), js_number_value(temperature).into());
    }

    let active_tools = context.tools.as_deref().filter(|tools| !tools.is_empty());
    let mut tools_value = match active_tools {
        Some(tools) => Some(convert_tools(tools, compat)),
        None if has_tool_history(&context.messages) => Some(JsValue::Array(Vec::new())),
        None => None,
    };
    if let Some(tools) = &tools_value {
        params.insert("tools".into(), tools.clone());
    }
    if active_tools.is_some() && compat.zai_tool_stream {
        params.insert("tool_stream".into(), JsValue::Bool(true));
    }

    if let Some(cache_control) = &cache_control {
        let mut cache_messages = messages;
        apply_anthropic_cache_control(&mut cache_messages, &mut tools_value, cache_control);
        params.insert("messages".into(), JsValue::Array(cache_messages));
        if let Some(tools) = tools_value {
            params.insert("tools".into(), tools);
        }
    }

    if let Some(tool_choice) = &options.tool_choice {
        params.insert("tool_choice".into(), tool_choice.clone().into());
    }

    insert_chat_reasoning_params(&mut params, model, options, compat);

    insert_chat_routing_params(&mut params, model);

    JsValue::Object(params)
}

fn insert_chat_reasoning_params(
    params: &mut JsObject,
    model: &Model,
    options: &OpenAICompletionsOptions,
    compat: &ResolvedOpenAICompletionsCompat,
) {
    let effort = options.reasoning_effort.as_deref();
    if compat.thinking_format == ThinkingFormat::Zai && model.reasoning {
        let thinking = if effort.is_some() {
            lossless_object(vec![
                ("type", JsValue::String("enabled".into())),
                ("clear_thinking", JsValue::Bool(false)),
            ])
        } else {
            lossless_object(vec![("type", JsValue::String("disabled".into()))])
        };
        params.insert("thinking".into(), thinking);
        if let Some(effort) = effort
            && compat.supports_reasoning_effort
            && let Some(mapped) = strict_effort(model, effort)
        {
            params.insert("reasoning_effort".into(), JsValue::String(mapped));
        }
    } else if compat.thinking_format == ThinkingFormat::Qwen && model.reasoning {
        params.insert("enable_thinking".into(), JsValue::Bool(effort.is_some()));
    } else if compat.thinking_format == ThinkingFormat::QwenChatTemplate && model.reasoning {
        params.insert(
            "chat_template_kwargs".into(),
            lossless_object(vec![
                ("enable_thinking", JsValue::Bool(effort.is_some())),
                ("preserve_thinking", JsValue::Bool(true)),
            ]),
        );
    } else if compat.thinking_format == ThinkingFormat::ChatTemplate && model.reasoning {
        if let Some(values) = build_chat_template_values(model, effort, &compat.chat_template_kwargs) {
            params.insert("chat_template_kwargs".into(), values);
        }
    } else {
        insert_chat_effort_params(params, model, effort, compat);
    }
}

fn insert_chat_effort_params(
    params: &mut JsObject,
    model: &Model,
    effort: Option<&str>,
    compat: &ResolvedOpenAICompletionsCompat,
) {
    if compat.thinking_format == ThinkingFormat::Deepseek && model.reasoning {
        if effort.is_some() {
            params.insert(
                "thinking".into(),
                lossless_object(vec![("type", JsValue::String("enabled".into()))]),
            );
        } else if off_value(model) != Some(None) {
            params.insert(
                "thinking".into(),
                lossless_object(vec![("type", JsValue::String("disabled".into()))]),
            );
        }
        insert_nullish_reasoning_effort(params, model, effort, compat.supports_reasoning_effort);
    } else if compat.thinking_format == ThinkingFormat::Openrouter && model.reasoning {
        if let Some(effort) = effort {
            params.insert(
                "reasoning".into(),
                lossless_object(vec![("effort", JsValue::String(nullish_effort(model, effort)))]),
            );
        } else if off_value(model) != Some(None) {
            params.insert(
                "reasoning".into(),
                lossless_object(vec![(
                    "effort",
                    JsValue::String(off_value(model).flatten().unwrap_or_else(|| "none".into())),
                )]),
            );
        }
    } else if compat.thinking_format == ThinkingFormat::AntLing && model.reasoning && effort.is_some() {
        if let Some(mapped) = effort
            .and_then(ModelThinkingLevel::parse)
            .and_then(|level| map_value(model, level))
            .flatten()
        {
            params.insert(
                "reasoning".into(),
                lossless_object(vec![("effort", JsValue::String(mapped))]),
            );
        }
    } else if compat.thinking_format == ThinkingFormat::Together && model.reasoning {
        params.insert(
            "reasoning".into(),
            lossless_object(vec![("enabled", JsValue::Bool(effort.is_some()))]),
        );
        insert_nullish_reasoning_effort(params, model, effort, compat.supports_reasoning_effort);
    } else if compat.thinking_format == ThinkingFormat::StringThinking && model.reasoning {
        if let Some(effort) = effort {
            params.insert("thinking".into(), JsValue::String(nullish_effort(model, effort)));
        } else if off_value(model) != Some(None) {
            params.insert(
                "thinking".into(),
                JsValue::String(off_value(model).flatten().unwrap_or_else(|| "none".into())),
            );
        }
    } else if let Some(effort) = effort
        && model.reasoning
        && compat.supports_reasoning_effort
    {
        params.insert(
            "reasoning_effort".into(),
            JsValue::String(nullish_effort(model, effort)),
        );
    } else if effort.is_none()
        && model.reasoning
        && compat.supports_reasoning_effort
        && let Some(off_value) = off_value(model).flatten()
    {
        params.insert("reasoning_effort".into(), JsValue::String(off_value));
    }
}

fn insert_chat_routing_params(params: &mut JsObject, model: &Model) {
    if let Some(ModelCompat::OpenAICompletions(raw_compat)) = &model.compat {
        // Frozen677-690 reads the raw routing values using truthiness, not
        // typed arrays or Option presence. Never discard nested JSON or order.
        if let Some(routing) = raw_compat
            .open_router_routing
            .as_ref()
            .filter(|value| pi_js_compat::js_json::is_truthy(value))
        {
            params.insert("provider".into(), routing.clone());
        }
        if let Some(routing) = raw_compat
            .vercel_gateway_routing
            .as_ref()
            .filter(|value| pi_js_compat::js_json::is_truthy(value))
        {
            let gateway = ["only", "order"]
                .into_iter()
                .filter_map(|key| {
                    routing
                        .get(key)
                        .filter(|value| pi_js_compat::js_json::is_truthy(value))
                        .map(|value| (key.into(), value.clone()))
                })
                .collect::<JsObject>();
            if !gateway.is_empty() {
                params.insert(
                    "providerOptions".into(),
                    lossless_object(vec![("gateway", JsValue::Object(gateway))]),
                );
            }
        }
    }
}
