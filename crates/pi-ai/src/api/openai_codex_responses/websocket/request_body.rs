//! `response.create` frames and cached-input delta request bodies.

use super::*;

pub(super) fn response_create_frame(body: &JsValue) -> JsValue {
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String("response.create".into()));
    frame.extend(spread_payload_properties(body));
    JsValue::Object(frame)
}

fn spread_payload_properties(body: &JsValue) -> JsObject {
    let mut frame = JsObject::new();
    match body {
        JsValue::Object(object) => {
            for (key, value) in object {
                frame.insert(key.clone(), value.clone());
            }
        }
        JsValue::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                frame.insert(index.to_string().into(), value.clone());
            }
        }
        JsValue::String(text) => {
            for (index, unit) in text.units().iter().enumerate() {
                frame.insert(
                    index.to_string().into(),
                    JsValue::String(JsString::from_utf16(vec![*unit])),
                );
            }
        }
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => {}
    }
    frame
}

pub(super) fn convert_response_items(model: &Model, output: &AssistantMessage) -> Result<Vec<JsValue>, JsString> {
    let response_context = Context {
        system_prompt: None,
        messages: vec![ChatMessage::Assistant(Box::new(output.clone()))],
        tools: None,
    };
    convert_responses_messages(
        model,
        &response_context,
        &codex_tool_call_providers(),
        Some(&ConvertResponsesMessagesOptions {
            include_system_prompt: Some(false),
        }),
    )
    .map(|items| {
        items
            .into_iter()
            .filter(|item| {
                !item
                    .get("type")
                    .and_then(JsValue::as_string)
                    .is_some_and(|kind| kind == "function_call_output")
            })
            .collect()
    })
}

pub(super) fn codex_type_error(message: impl Into<JsString>) -> CallbackError {
    pi_js_compat::node_error::NativeNodeError::from_constructor(
        pi_js_compat::node_error::NativeErrorClass::TypeError,
        message,
    )
    .into()
}

fn request_body_without_input(body: &JsValue) -> Result<JsValue, CallbackError> {
    if matches!(body, JsValue::Null) {
        return Err(codex_type_error(
            "Cannot destructure property 'input' of 'body' as it is null.",
        ));
    }
    let mut rest = spread_payload_properties(body);
    rest.shift_remove("input");
    rest.shift_remove("previous_response_id");
    Ok(JsValue::Object(rest))
}

fn request_bodies_match_except_input(a: &JsValue, b: &JsValue) -> Result<bool, CallbackError> {
    Ok(js_json::stringify_lossless(&request_body_without_input(a)?)
        == js_json::stringify_lossless(&request_body_without_input(b)?))
}

fn input_or_empty(body: &JsValue) -> JsValue {
    body.get("input")
        .filter(|value| !matches!(value, JsValue::Null))
        .cloned()
        .unwrap_or_else(|| JsValue::Array(Vec::new()))
}

pub(super) fn payload_length(value: &JsValue) -> Option<JsValue> {
    match value {
        JsValue::Array(values) => Some(JsValue::Number(values.len() as f64)),
        JsValue::String(text) => Some(JsValue::Number(text.units().len() as f64)),
        JsValue::Object(properties) => properties.get("length").cloned(),
        _ => None,
    }
}

fn spread_cached_input(value: JsValue) -> Result<Vec<JsValue>, CallbackError> {
    match value.into_parts() {
        JsValueParts::Array(values) => Ok(values),
        JsValueParts::String(text) => {
            let mut index = 0;
            let mut values = Vec::new();
            while index < text.units().len() {
                let paired = (0xd800..=0xdbff).contains(&text.units()[index])
                    && text
                        .units()
                        .get(index + 1)
                        .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit));
                let end = index + if paired { 2 } else { 1 };
                values.push(JsValue::String(text.slice(index, end)));
                index = end;
            }
            Ok(values)
        }
        _ => Err(codex_type_error(
            "(continuation.lastRequestBody.input ?? []) is not iterable",
        )),
    }
}

fn slice_cached_input(value: &JsValue, start: usize, end: usize) -> Result<JsValue, CallbackError> {
    match value {
        JsValue::Array(values) => Ok(JsValue::Array(
            values[start.min(values.len())..end.min(values.len())].to_vec(),
        )),
        JsValue::String(text) => Ok(JsValue::String(
            text.slice(start.min(text.units().len()), end.min(text.units().len())),
        )),
        _ => Err(codex_type_error("currentInput.slice is not a function")),
    }
}

fn cached_websocket_input_delta(
    body: &JsValue,
    continuation: &CachedWebSocketContinuationState,
) -> Result<Option<JsValue>, CallbackError> {
    if !request_bodies_match_except_input(body, &continuation.last_request_body)? {
        return Ok(None);
    }
    let current = input_or_empty(body);
    let mut baseline = spread_cached_input(input_or_empty(&continuation.last_request_body))?;
    baseline.extend(continuation.last_response_items.iter().cloned());
    let length = payload_length(&current)
        .map(|value| js_json::to_js_number(&value))
        .transpose()
        .map_err(codex_type_error)?
        .unwrap_or(f64::NAN);
    if length < baseline.len() as f64 {
        return Ok(None);
    }
    let prefix = slice_cached_input(&current, 0, baseline.len())?;
    if js_json::stringify_lossless(&prefix) != js_json::stringify_lossless(&JsValue::Array(baseline.clone())) {
        return Ok(None);
    }
    slice_cached_input(&current, baseline.len(), usize::MAX).map(Some)
}

pub(super) fn build_cached_websocket_request_body(
    entry: &mut CacheEntry,
    body: &JsValue,
) -> Result<JsValue, CallbackError> {
    let Some(continuation) = entry.continuation.clone() else {
        return Ok(body.clone());
    };
    let Some(delta) = cached_websocket_input_delta(body, &continuation)? else {
        entry.continuation = None;
        return Ok(body.clone());
    };
    if continuation.last_response_id.is_empty() {
        entry.continuation = None;
        return Ok(body.clone());
    }
    let mut object = spread_payload_properties(body);
    object.insert(
        "previous_response_id".into(),
        JsValue::String(continuation.last_response_id.into()),
    );
    object.insert("input".into(), delta);
    Ok(JsValue::Object(object))
}
