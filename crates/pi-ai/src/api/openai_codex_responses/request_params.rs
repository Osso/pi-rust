use super::*;

pub(super) fn codex_stream_options(model: &Model, request_body: &JsValue) -> OpenAIResponsesStreamOptions {
    let model_id = model.id.clone();
    let service_tier = request_body
        .get("service_tier")
        .and_then(JsValue::as_string)
        .and_then(|service_tier| service_tier.to_utf8().ok());
    OpenAIResponsesStreamOptions {
        service_tier,
        resolve_service_tier: Some(Arc::new(|response_tier, request_tier| {
            resolve_codex_service_tier(response_tier, request_tier).map(str::to_owned)
        })),
        apply_service_tier_pricing: Some(Arc::new(move |usage: &mut Usage, service_tier: Option<&str>| {
            apply_service_tier_pricing(usage, service_tier, &model_id);
        })),
    }
}

fn build_request_body(
    model: &Model,
    context: &Context,
    options: &OpenAICodexResponsesOptions,
    prompt_cache_key: Option<&JsString>,
) -> Result<JsValue, CodexStreamError> {
    let messages = convert_responses_messages(
        model,
        context,
        &codex_tool_call_providers(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(false),
        }),
    )
    .map_err(CodexStreamError::Transport)?;

    let mut body = JsObject::new();
    body.insert("model".into(), JsValue::String(model.id.clone().into()));
    body.insert("store".into(), JsValue::Bool(false));
    body.insert("stream".into(), JsValue::Bool(true));
    body.insert(
        "instructions".into(),
        JsValue::String(
            context
                .system_prompt
                .clone()
                .filter(|prompt| !prompt.is_empty())
                .unwrap_or_else(|| "You are a helpful assistant.".into()),
        ),
    );
    body.insert("input".into(), JsValue::Array(messages));
    body.insert(
        "text".into(),
        JsValue::object(vec![(
            "verbosity",
            JsValue::String(options.text_verbosity.map_or("low", TextVerbosity::as_str).into()),
        )]),
    );
    body.insert(
        "include".into(),
        JsValue::Array(vec![JsValue::String("reasoning.encrypted_content".into())]),
    );
    if let Some(prompt_cache_key) = prompt_cache_key {
        body.insert("prompt_cache_key".into(), JsValue::String(prompt_cache_key.into()));
    }
    body.insert("tool_choice".into(), JsValue::String("auto".into()));
    body.insert("parallel_tool_calls".into(), JsValue::Bool(true));

    append_optional_request_fields(&mut body, context, options);
    append_reasoning_options(&mut body, model, options);

    Ok(JsValue::Object(body))
}

fn append_optional_request_fields(body: &mut JsObject, context: &Context, options: &OpenAICodexResponsesOptions) {
    if let Some(temperature) = options.stream.temperature {
        body.insert("temperature".into(), js_number_value(temperature).into());
    }
    if let Some(service_tier) = options.service_tier {
        let value = match service_tier.as_str() {
            Some(tier) => JsValue::String(tier.into()),
            None => JsValue::Null,
        };
        body.insert("service_tier".into(), value);
    }
    if let Some(tools) = context.tools.as_deref().filter(|tools| !tools.is_empty()) {
        body.insert(
            "tools".into(),
            convert_responses_tools(tools, Some(&ConvertResponsesToolsOptions { strict: Some(None) })),
        );
    }
}

fn append_reasoning_options(body: &mut JsObject, model: &Model, options: &OpenAICodexResponsesOptions) {
    if let Some(reasoning_effort) = options.reasoning_effort {
        let Some(effort) = reasoning_effort_value(model, reasoning_effort) else {
            return;
        };
        body.insert(
            "reasoning".into(),
            JsValue::object(vec![
                ("effort", JsValue::String(effort)),
                (
                    "summary",
                    JsValue::String(
                        options
                            .reasoning_summary
                            .map_or("auto", ReasoningSummary::as_str)
                            .into(),
                    ),
                ),
            ]),
        );
    } else if model.reasoning
        && let Some(effort) = off_reasoning_effort_value(model)
    {
        body.insert(
            "reasoning".into(),
            JsValue::object(vec![("effort", JsValue::String(effort))]),
        );
    }
}

fn off_reasoning_effort_value(model: &Model) -> Option<JsString> {
    model
        .thinking_level_map
        .as_ref()
        .and_then(|map| map.get(&ModelThinkingLevel::Off))
        .cloned()
        .unwrap_or_else(|| Some("none".into()))
}

fn reasoning_effort_value(model: &Model, effort: CodexReasoningEffort) -> Option<JsString> {
    let key = match effort {
        CodexReasoningEffort::None => return off_reasoning_effort_value(model),
        CodexReasoningEffort::Minimal => ModelThinkingLevel::Minimal,
        CodexReasoningEffort::Low => ModelThinkingLevel::Low,
        CodexReasoningEffort::Medium => ModelThinkingLevel::Medium,
        CodexReasoningEffort::High => ModelThinkingLevel::High,
        CodexReasoningEffort::Xhigh => ModelThinkingLevel::Xhigh,
        CodexReasoningEffort::Max => ModelThinkingLevel::Max,
        CodexReasoningEffort::Ultra => ModelThinkingLevel::Ultra,
    };
    match model.thinking_level_map.as_ref().and_then(|map| map.get(&key)) {
        Some(Some(mapped)) => Some(mapped.clone()),
        Some(None) | None => Some(effort.as_str().into()),
    }
}

fn get_service_tier_cost_multiplier(model_id: &str, service_tier: Option<&str>) -> f64 {
    match service_tier {
        Some("flex") => 0.5,
        Some("priority") => {
            if model_id == "gpt-5.5" {
                2.5
            } else {
                2.0
            }
        }
        _ => 1.0,
    }
}

fn apply_service_tier_pricing(usage: &mut Usage, service_tier: Option<&str>, model_id: &str) {
    let multiplier = get_service_tier_cost_multiplier(model_id, service_tier);
    if multiplier == 1.0 {
        return;
    }
    usage.cost.input *= multiplier;
    usage.cost.output *= multiplier;
    usage.cost.cache_read *= multiplier;
    usage.cost.cache_write *= multiplier;
    usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
}

fn resolve_codex_service_tier<'a>(
    response_service_tier: Option<&'a str>,
    request_service_tier: Option<&'a str>,
) -> Option<&'a str> {
    if response_service_tier == Some("default") && matches!(request_service_tier, Some("flex" | "priority")) {
        return request_service_tier;
    }
    response_service_tier.or(request_service_tier)
}

pub(super) fn codex_tool_call_providers() -> std::collections::BTreeSet<String> {
    CODEX_TOOL_CALL_PROVIDERS
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}

fn normalize_timeout_ms(value: Option<f64>) -> Result<Option<f64>, CodexStreamError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if !value.is_finite() || value < 0.0 {
        return Err(CodexStreamError::Transport(
            format!("Invalid timeoutMs: {}", value).into(),
        ));
    }
    Ok(Some(value.floor()))
}

pub(super) fn compress_request_body_zstd(body_json: &str) -> Option<Vec<u8>> {
    zstd::stream::encode_all(body_json.as_bytes(), REQUEST_COMPRESSION_ZSTD_LEVEL).ok()
}

pub(super) struct PreparedCodexRequest<'a> {
    pub(super) cache_session_id: Option<&'a JsString>,
    pub(super) account_id: String,
    pub(super) body: JsValue,
    pub(super) body_json: String,
    pub(super) sse_headers: CodexHeaders,
    pub(super) websocket_headers: IndexMap<String, JsString>,
    pub(super) http_timeout_ms: Option<f64>,
    pub(super) websocket_connect_timeout_ms: Option<f64>,
}

pub(super) async fn prepare_codex_request<'a>(
    model: &Model,
    context: &Context,
    options: &'a OpenAICodexResponsesOptions,
) -> Result<PreparedCodexRequest<'a>, CodexStreamError> {
    let api_key = codex_api_key(model, options)?;
    let account_id = extract_account_id(api_key)?;
    let session_id = options
        .stream
        .session_id
        .as_ref()
        .filter(|_| options.stream.cache_retention.as_ref() != Some(&crate::types::CacheRetention::None));
    let cache_session_id = session_id.filter(|id| !id.is_empty());
    let codex_session_id = clamp_openai_prompt_cache_key(session_id);
    let request_session_id = codex_session_id.as_ref().filter(|id| !id.is_empty());
    let body = build_request_body(model, context, options, codex_session_id.as_ref())?;
    let body = apply_payload_hook(body, model, options).await?;
    let websocket_request_id = websocket_request_id(request_session_id)?;
    let sse_headers = build_sse_headers(
        model.headers.as_ref(),
        options.stream.request.headers.as_ref(),
        &account_id,
        api_key,
        request_session_id,
    )?;
    let websocket_headers = build_websocket_headers(
        model.headers.as_ref(),
        options.stream.request.headers.as_ref(),
        &account_id,
        api_key,
        &websocket_request_id,
    )?;
    let account_id = js_json::to_js_string(&account_id).map_err(codex_conversion_error)?;
    let account_id = account_id.to_utf8().expect("validated account header is scalar");
    let body_json =
        serde_json::to_string(&body).map_err(|error| CodexStreamError::Transport(error.to_string().into()))?;
    let http_timeout_ms = normalize_timeout_ms(options.stream.request.timeout_ms)?;
    let websocket_connect_timeout_ms = normalize_timeout_ms(options.stream.websocket_connect_timeout_ms)?;
    Ok(PreparedCodexRequest {
        cache_session_id,
        account_id,
        body,
        body_json,
        sse_headers,
        websocket_headers,
        http_timeout_ms,
        websocket_connect_timeout_ms,
    })
}
