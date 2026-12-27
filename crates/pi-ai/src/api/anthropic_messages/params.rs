//! Anthropic Messages request parameter construction.

use super::*;

pub(super) fn build_params(
    model: &Model,
    context: &Context,
    is_oauth: bool,
    anthropic: &AnthropicOptions,
    options: &StreamOptions,
) -> JsValue {
    let cache_control =
        get_cache_control(model, options.cache_retention, options.request.env.as_ref()).map(JsValue::from);
    let compat = anthropic_compat(model);
    let transformed = transform_messages_with(
        &context.messages,
        model,
        Some(&normalize_tool_call_id),
        now_millis() as f64,
    );

    let adaptive_effort = adaptive_effort(model, anthropic);
    let converted = convert_messages(
        &transformed,
        is_oauth,
        cache_control.as_ref(),
        compat.allow_empty_signature,
        adaptive_effort.filter(|_| compat.supports_per_message_effort),
        compat.moves_system_prompt_after_first_user,
    );
    let top_level_effort = converted.top_level_effort.as_ref().or(adaptive_effort);

    let mut params = JsObject::new();
    params.insert("model".into(), JsValue::String(model.id.clone().into()));
    params.insert("messages".into(), JsValue::Array(converted.messages));
    params.insert(
        "max_tokens".into(),
        js_number_value(options.max_tokens.unwrap_or(model.max_tokens)).into(),
    );
    params.insert("stream".into(), JsValue::Bool(true));

    insert_system_param(&mut params, context, is_oauth, cache_control.as_ref());
    insert_temperature_param(&mut params, options, anthropic, compat.supports_temperature);
    insert_tools_param(
        &mut params,
        context.tools.as_deref().unwrap_or_default(),
        is_oauth,
        compat,
        cache_control.as_ref(),
    );
    insert_thinking_param(&mut params, model, anthropic);
    if let Some(effort) = top_level_effort {
        params.insert("output_config".into(), effort::output_config(effort));
    }
    insert_metadata_param(&mut params, options);
    insert_tool_choice_param(&mut params, anthropic);

    JsValue::Object(params)
}

fn insert_system_param(params: &mut JsObject, context: &Context, is_oauth: bool, cache_control: Option<&JsValue>) {
    let mut system = Vec::new();
    if is_oauth {
        system.push(text_block(CLAUDE_CODE_IDENTITY, cache_control));
    }
    // An empty system prompt adds no block.
    if let Some(prompt) = context.system_prompt.as_ref().filter(|prompt| !prompt.is_empty()) {
        system.push(text_block(&sanitize_surrogates(prompt), cache_control));
    }
    if !system.is_empty() {
        params.insert("system".into(), JsValue::Array(system));
    }
}

pub(super) fn text_block(text: &str, cache_control: Option<&JsValue>) -> JsValue {
    let mut block = JsObject::new();
    block.insert("type".into(), JsValue::String("text".into()));
    block.insert("text".into(), JsValue::String(text.into()));
    if let Some(cache_control) = cache_control {
        block.insert("cache_control".into(), cache_control.clone());
    }
    JsValue::Object(block)
}

fn insert_temperature_param(
    params: &mut JsObject,
    options: &StreamOptions,
    anthropic: &AnthropicOptions,
    supports_temperature: bool,
) {
    if let Some(temperature) = options.temperature
        && anthropic.thinking_enabled != Some(true)
        && supports_temperature
    {
        params.insert("temperature".into(), js_number_value(temperature).into());
    }
}

fn insert_tools_param(
    params: &mut JsObject,
    tools: &[Tool],
    is_oauth: bool,
    compat: AnthropicCompat,
    cache_control: Option<&JsValue>,
) {
    if tools.is_empty() {
        return;
    }
    let tool_cache_control = compat
        .supports_cache_control_on_tools
        .then_some(cache_control)
        .flatten();
    let tools = convert_tools(
        tools,
        is_oauth,
        compat.supports_eager_tool_input_streaming,
        tool_cache_control,
    );
    params.insert("tools".into(), JsValue::Array(tools));
}

fn insert_thinking_param(params: &mut JsObject, model: &Model, anthropic: &AnthropicOptions) {
    if !model.reasoning {
        return;
    }
    match anthropic.thinking_enabled {
        Some(true) => insert_enabled_thinking(params, model, anthropic),
        Some(false) if !thinking_off_is_null(model) => {
            let mut thinking = JsObject::new();
            thinking.insert("type".into(), JsValue::String("disabled".into()));
            params.insert("thinking".into(), JsValue::Object(thinking));
        }
        _ => {}
    }
}

/// The selected effort, when the request uses adaptive thinking. An empty mapped level sends none.
fn adaptive_effort<'a>(model: &Model, anthropic: &'a AnthropicOptions) -> Option<&'a AnthropicEffort> {
    let adaptive = model.reasoning
        && anthropic.thinking_enabled == Some(true)
        && raw_compat(model).is_true("forceAdaptiveThinking");
    anthropic
        .effort
        .as_ref()
        .filter(|effort| adaptive && !effort.is_empty())
}

fn insert_enabled_thinking(params: &mut JsObject, model: &Model, anthropic: &AnthropicOptions) {
    let display = anthropic
        .thinking_display
        .unwrap_or(AnthropicThinkingDisplay::Summarized);
    let mut thinking = JsObject::new();
    if raw_compat(model).is_true("forceAdaptiveThinking") {
        // frozen963
        thinking.insert("type".into(), JsValue::String("adaptive".into()));
        thinking.insert("display".into(), pi_js_compat::js_json!(display));
        params.insert("thinking".into(), JsValue::Object(thinking));
        return;
    }
    thinking.insert("type".into(), JsValue::String("enabled".into()));
    let budget = anthropic
        .thinking_budget_tokens
        .filter(|budget| *budget != 0.0 && budget.is_finite())
        .unwrap_or(1024.0);
    thinking.insert("budget_tokens".into(), js_number_value(budget).into());
    thinking.insert("display".into(), pi_js_compat::js_json!(display));
    params.insert("thinking".into(), JsValue::Object(thinking));
}

fn thinking_off_is_null(model: &Model) -> bool {
    matches!(
        model
            .thinking_level_map
            .as_ref()
            .and_then(|map| map.get(&ModelThinkingLevel::Off)),
        Some(None)
    )
}

fn insert_metadata_param(params: &mut JsObject, options: &StreamOptions) {
    if let Some(metadata) = &options.metadata
        && let Some(user_id) = metadata.get("user_id").and_then(JsValue::as_string)
    {
        let mut object = JsObject::new();
        object.insert("user_id".into(), JsValue::String(user_id.clone()));
        params.insert("metadata".into(), JsValue::Object(object));
    }
}

fn insert_tool_choice_param(params: &mut JsObject, anthropic: &AnthropicOptions) {
    let Some(tool_choice) = &anthropic.tool_choice else {
        return;
    };
    let value = match tool_choice {
        AnthropicToolChoice::Builtin(builtin) => {
            let mut object = JsObject::new();
            object.insert("type".into(), pi_js_compat::js_json!(builtin));
            JsValue::Object(object)
        }
        AnthropicToolChoice::Named(named) => pi_js_compat::js_json!(named),
    };
    params.insert("tool_choice".into(), value);
}
