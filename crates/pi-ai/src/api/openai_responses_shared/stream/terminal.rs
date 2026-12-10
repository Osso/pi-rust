use super::*;

fn map_responses_usage(usage: &JsValue) -> Usage {
    let input_details = usage.get("input_tokens_details");
    let cached_tokens = input_details
        .and_then(|details| details.get("cached_tokens"))
        .and_then(JsValue::as_f64)
        .unwrap_or(0.0);
    let cache_write_tokens = input_details
        .and_then(|details| details.get("cache_write_tokens"))
        .and_then(JsValue::as_f64)
        .unwrap_or(0.0);
    let input_tokens = usage.get("input_tokens").and_then(JsValue::as_f64).unwrap_or(0.0);
    Usage {
        input: input_tokens - cached_tokens - cache_write_tokens,
        output: usage.get("output_tokens").and_then(JsValue::as_f64).unwrap_or(0.0),
        cache_read: cached_tokens,
        cache_write: cache_write_tokens,
        cache_write_1h: None,
        reasoning: usage
            .get("output_tokens_details")
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(JsValue::as_f64)
            .unwrap_or(0.0)
            .into(),
        total_tokens: usage.get("total_tokens").and_then(JsValue::as_f64).unwrap_or(0.0),
        cost: UsageCost::default(),
    }
}

fn collect_terminal_encrypted_reasoning(response_output: &[JsValue]) -> HashMap<JsString, JsString> {
    let mut encrypted_content_by_id = HashMap::new();
    for item in response_output {
        let is_reasoning = item
            .get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "reasoning");
        if !is_reasoning {
            continue;
        }
        let Some(id) = item.get("id").and_then(JsValue::as_string) else {
            continue;
        };
        let Some(encrypted_content) = item
            .get("encrypted_content")
            .filter(|value| is_truthy(value))
            .and_then(JsValue::as_string)
        else {
            continue;
        };
        encrypted_content_by_id.insert(id.clone(), encrypted_content.clone());
    }
    encrypted_content_by_id
}

fn backfilled_reasoning_signature(
    signature: &str,
    encrypted_content_by_id: &HashMap<JsString, JsString>,
) -> Result<Option<String>, String> {
    let mut stored_item = pi_js_compat::js_json::parse_lossless(signature).map_err(|error| error.to_string())?;
    let Some(id) = stored_item.get("id").and_then(JsValue::as_string) else {
        return Ok(None);
    };
    let Some(encrypted_content) = encrypted_content_by_id.get(id) else {
        return Ok(None);
    };
    if stored_item.get("encrypted_content").is_some_and(is_truthy) {
        return Ok(None);
    }
    let Some(fields) = stored_item.as_object_mut() else {
        return Ok(None);
    };
    fields.insert(
        JsString::from("encrypted_content"),
        JsValue::String(encrypted_content.clone()),
    );
    Ok(Some(pi_js_compat::js_json::stringify_lossless(&stored_item)))
}

fn backfill_reasoning_signatures(content: &mut [AssistantContent], response_output: &[JsValue]) -> Result<(), String> {
    let encrypted_content_by_id = collect_terminal_encrypted_reasoning(response_output);
    if encrypted_content_by_id.is_empty() {
        return Ok(());
    }

    for block in content {
        let AssistantContent::Thinking(thinking) = block else {
            continue;
        };
        let Some(signature) = thinking
            .thinking_signature
            .as_deref()
            .filter(|signature| !signature.is_empty())
        else {
            continue;
        };
        if let Some(signature) = backfilled_reasoning_signature(signature, &encrypted_content_by_id)? {
            thinking.thinking_signature = Some(signature);
        }
    }
    Ok(())
}

fn update_response_id(response: &JsValue, output: &mut AssistantMessage) {
    if let Some(id) = response
        .get("id")
        .and_then(ingress_metadata_text)
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        output.response_id = Some(id.to_owned());
    }
}

fn update_terminal_image_result(response_output: &[JsValue], output: &mut AssistantMessage) {
    let image_generation_item = response_output.iter().find(|item| {
        item.get("type").and_then(ingress_metadata_text).as_deref() == Some("image_generation_call")
            && item.get("status").and_then(ingress_metadata_text).as_deref() == Some("completed")
            && item.get("result").is_some_and(is_truthy)
    });
    if let Some(item) = image_generation_item
        && let Some(result) = item.get("result").and_then(ingress_metadata_text).as_deref()
    {
        output.image_generation_result = Some(ImageContent::new(result, "image/png"));
    } else if response_output.iter().any(|item| {
        item.get("type").and_then(ingress_metadata_text).as_deref() == Some("image_generation_call")
            && item.get("status").and_then(ingress_metadata_text).as_deref() == Some("failed")
    }) {
        output.image_generation_result = None;
    }
}

fn apply_terminal_usage_pricing(
    response: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
) {
    if let Some(usage) = response.get("usage").filter(|usage| is_truthy(usage)) {
        output.usage = map_responses_usage(usage);
    }
    output.usage.cost = calculate_cost(model, &output.usage);

    let response_service_tier_text = response.get("service_tier").and_then(ingress_metadata_text);
    let response_service_tier = response_service_tier_text.as_deref();
    let Some(options) = options else {
        return;
    };
    let service_tier = match &options.resolve_service_tier {
        Some(resolve) => resolve(response_service_tier, options.service_tier.as_deref()),
        None => response_service_tier
            .map(str::to_owned)
            .or_else(|| options.service_tier.clone()),
    };
    if let Some(apply) = &options.apply_service_tier_pricing {
        apply(&mut output.usage, service_tier.as_deref());
    }
}

fn finalize_response(
    response: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
) -> Result<(), String> {
    let empty = Vec::new();
    let response_output = response.get("output").and_then(JsValue::as_array).unwrap_or(&empty);
    backfill_reasoning_signatures(&mut output.content, response_output)?;
    update_response_id(response, output);
    update_terminal_image_result(response_output, output);
    apply_terminal_usage_pricing(response, output, model, options);

    let status_text = response.get("status").and_then(ingress_metadata_text);
    let mapped = map_stop_reason(status_text.as_deref())?;
    output.stop_reason = mapped.stop_reason;
    output.error_message = mapped.error_message;
    if output
        .content
        .iter()
        .any(|block| matches!(block, AssistantContent::ToolCall(_)))
        && output.stop_reason == StopReason::Stop
    {
        output.stop_reason = StopReason::ToolUse;
    }
    Ok(())
}

struct MappedStopReason {
    stop_reason: StopReason,
    error_message: Option<JsString>,
}

fn map_stop_reason(status: Option<&str>) -> Result<MappedStopReason, String> {
    let Some(status) = status else {
        return Ok(MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        });
    };
    Ok(match status {
        "completed" => MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        },
        "incomplete" => MappedStopReason {
            stop_reason: StopReason::Length,
            error_message: None,
        },
        "failed" | "cancelled" => MappedStopReason {
            stop_reason: StopReason::Error,
            error_message: None,
        },
        "in_progress" | "queued" => MappedStopReason {
            stop_reason: StopReason::Stop,
            error_message: None,
        },
        other => {
            return Err(format!("Unhandled stop reason: {other}"));
        }
    })
}

pub(super) fn finish_completed_response(
    event: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
) -> Result<(), JsString> {
    *saw_terminal_response_event = true;
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    finalize_response(&response, output, model, options).map_err(JsString::from)
}

pub(super) fn finish_incomplete_response(
    event: &JsValue,
    output: &mut AssistantMessage,
    model: &Model,
    options: Option<&OpenAIResponsesStreamOptions>,
    saw_terminal_response_event: &mut bool,
) -> Result<(), JsString> {
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    *saw_terminal_response_event = true;
    finalize_response(&response, output, model, options).map_err(JsString::from)?;
    output.stop_reason = StopReason::Length;
    let reason = response
        .get("incomplete_details")
        .and_then(|details| details.get("reason"))
        .and_then(ingress_metadata_text)
        .unwrap_or_else(|| "unknown".to_owned());
    if reason != "max_output_tokens" {
        return Err(format!("Incomplete response returned, reason: {reason}").into());
    }
    Ok(())
}

pub(super) fn responses_failed_error(event: &JsValue) -> JsString {
    let response = event.get("response").cloned().unwrap_or(JsValue::Null);
    let error = response.get("error");
    let details = response.get("incomplete_details");
    match error.filter(|error| is_truthy(error)) {
        Some(error) => {
            let code = error
                .get("code")
                .filter(|code| is_truthy(code))
                .map_or_else(|| "unknown".into(), |code| js_string(Some(code)));
            let message = error
                .get("message")
                .filter(|message| is_truthy(message))
                .map_or_else(|| "no message".into(), |message| human_error_text(Some(message)));
            pi_js_compat::js_format!("{}: {}", code, message)
        }
        None => match details
            .and_then(|details| details.get("reason"))
            .and_then(ingress_metadata_text)
            .as_deref()
        {
            Some(reason) => format!("incomplete: {reason}"),
            None => "Unknown error (no error details in response)".to_owned(),
        }
        .into(),
    }
}

pub(super) fn join_content_text(content: Option<&JsValue>) -> pi_js_compat::js_json::JsString {
    content
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.get("text")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default()
                })
                .enumerate()
                .fold(pi_js_compat::js_json::JsString::default(), |mut text, (index, part)| {
                    if index > 0 {
                        text.push_str("\n\n");
                    }
                    text.push_str(part);
                    text
                })
        })
        .unwrap_or_default()
}

pub(super) fn join_message_content(content: Option<&JsValue>) -> pi_js_compat::js_json::JsString {
    content
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    if item.get("type").and_then(ingress_metadata_text).as_deref() == Some("output_text") {
                        item.get("text")
                            .and_then(JsValue::as_string)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        item.get("refusal")
                            .and_then(JsValue::as_string)
                            .cloned()
                            .unwrap_or_default()
                    }
                })
                .fold(pi_js_compat::js_json::JsString::default(), |mut text, part| {
                    text.push_str(part);
                    text
                })
        })
        .unwrap_or_default()
}
