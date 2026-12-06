//! Request body encoding and Gemini/Vertex field transforms.

use super::*;

pub(super) fn encode_request_body(mut body: JsObject, extra_body: Option<&JsObject>) -> Vec<u8> {
    if let Some(extra_body) = extra_body {
        merge_extra_body(&mut body, extra_body);
    }
    stringify_lossless(&JsValue::Object(body)).into_bytes()
}

/// The SDK merges objects recursively and replaces arrays, scalars and nulls.
fn merge_extra_body(target: &mut JsObject, source: &JsObject) {
    for (key, source_value) in object_entries_lossless(source) {
        let target_value = target.entry(key.clone()).or_default();
        if let (Some(target), Some(source)) = (target_value.as_object_mut(), source_value.as_object()) {
            merge_extra_body(target, source);
        } else {
            warn_on_extra_body_type_change(key, target_value, source_value);
            *target_value = source_value.clone();
        }
    }
}

fn warn_on_extra_body_type_change(key: &JsString, old: &JsValue, new: &JsValue) {
    if !is_truthy(old) || !is_truthy(new) {
        return;
    }
    let old_type = json_typeof(old);
    let new_type = json_typeof(new);
    if old_type != new_type {
        let key = encode_node_utf8(key);
        let _ = writeln!(
            std::io::stderr().lock(),
            "includeExtraBodyToRequestInit:deepMerge: Type mismatch for key \"{key}\". Original type: {old_type}, New type: {new_type}. Overwriting."
        );
    }
}

fn json_typeof(value: &JsValue) -> &'static str {
    match value {
        JsValue::Bool(_) => "boolean",
        JsValue::Number(_) => "number",
        JsValue::String(_) => "string",
        JsValue::Null | JsValue::Array(_) | JsValue::Object(_) => "object",
    }
}

/// Transform `GenerateContentParameters` into the wire body.
pub(super) fn request_body(vertexai: bool, params: &JsValue) -> Result<JsObject, GoogleRequestError> {
    let mut body = JsObject::new();
    if let Some(contents) = params.get("contents").and_then(JsValue::as_array) {
        body.insert(
            "contents".into(),
            JsValue::Array(
                contents
                    .iter()
                    .map(|content| transform_content(vertexai, content))
                    .collect::<Result<_, _>>()?,
            ),
        );
    }
    let Some(config) = params.get("config").filter(|config| config.is_object()) else {
        return Ok(body);
    };
    if let Some(system_instruction) = config.get("systemInstruction").filter(|value| !value.is_null()) {
        body.insert(
            "systemInstruction".into(),
            transform_system_instruction(vertexai, system_instruction)?,
        );
    }
    if let Some(tools) = config.get("tools").and_then(JsValue::as_array) {
        let tools = tools
            .iter()
            .map(|tool| transform_tool(vertexai, tool))
            .collect::<Result<_, _>>()?;
        body.insert("tools".into(), JsValue::Array(tools));
    }
    validate_backend_config(vertexai, config)?;
    if let Some(tool_config) = config.get("toolConfig").filter(|value| !value.is_null()) {
        body.insert("toolConfig".into(), transform_tool_config(vertexai, tool_config));
    }
    body.insert("generationConfig".into(), generation_config(vertexai, config));
    Ok(body)
}

/// SDK `generateContentConfigTo{Mldev,Vertex}` pass-through generation fields, in SDK order.
/// Fields the SDK transforms or rejects (responseSchema, speechConfig, imageConfig, safetySettings,
/// routing/model configs) are not produced by pi and stay unported.
fn generation_config(vertexai: bool, config: &JsValue) -> JsValue {
    const SHARED: [&str; 16] = [
        "temperature",
        "topP",
        "topK",
        "candidateCount",
        "maxOutputTokens",
        "stopSequences",
        "responseLogprobs",
        "logprobs",
        "presencePenalty",
        "frequencyPenalty",
        "seed",
        "responseMimeType",
        "responseJsonSchema",
        "responseModalities",
        "mediaResolution",
        "thinkingConfig",
    ];
    let extra: &[&str] = if vertexai { &[] } else { &["enableEnhancedCivicAnswers"] };
    let mut generation_config = JsObject::new();
    for key in SHARED.iter().chain(extra) {
        if let Some(value) = config.get(key).filter(|value| !value.is_null()) {
            generation_config.insert((*key).into(), value.clone());
        }
    }
    JsValue::Object(generation_config)
}

fn transform_content(vertexai: bool, content: &JsValue) -> Result<JsValue, GoogleRequestError> {
    let mut result = JsObject::new();
    if let Some(parts) = content.get("parts").and_then(JsValue::as_array) {
        result.insert(
            "parts".into(),
            JsValue::Array(
                parts
                    .iter()
                    .map(|part| transform_part(vertexai, part))
                    .collect::<Result<_, _>>()?,
            ),
        );
    }
    copy_non_null_field(&mut result, content, "role");
    Ok(JsValue::Object(result))
}

fn transform_part(vertexai: bool, part: &JsValue) -> Result<JsValue, GoogleRequestError> {
    let mut result = JsObject::new();
    if let Some(function_call) = part.get("functionCall").filter(|value| !value.is_null()) {
        result.insert(
            "functionCall".into(),
            if vertexai {
                function_call.clone()
            } else {
                transform_studio_part_field(function_call, &["id", "args", "name"], &["partialArgs", "willContinue"])?
            },
        );
    }
    copy_non_null_field(&mut result, part, "functionResponse");
    if let Some(inline_data) = part.get("inlineData").filter(|value| !value.is_null()) {
        result.insert(
            "inlineData".into(),
            if vertexai {
                inline_data.clone()
            } else {
                transform_studio_part_field(inline_data, &["data", "mimeType"], &["displayName"])?
            },
        );
    }
    for key in ["text", "thought", "thoughtSignature"] {
        copy_non_null_field(&mut result, part, key);
    }
    Ok(JsValue::Object(result))
}

fn transform_studio_part_field(
    value: &JsValue,
    supported: &[&str],
    unsupported: &[&str],
) -> Result<JsValue, GoogleRequestError> {
    for &field in unsupported {
        if value.get(field).is_some() {
            return Err(unsupported_field(false, field));
        }
    }
    let mut result = JsObject::new();
    for &field in supported {
        copy_non_null_field(&mut result, value, field);
    }
    Ok(JsValue::Object(result))
}

fn transform_system_instruction(vertexai: bool, instruction: &JsValue) -> Result<JsValue, GoogleRequestError> {
    if !matches!(instruction, JsValue::String(_)) {
        return transform_content(vertexai, instruction);
    }
    let part = JsValue::object([("text", instruction.clone())]);
    Ok(JsValue::object([
        ("parts", JsValue::Array(vec![part])),
        ("role", JsValue::String("user".into())),
    ]))
}

fn transform_tool(vertexai: bool, tool: &JsValue) -> Result<JsValue, GoogleRequestError> {
    let mut result = JsObject::new();
    if let Some(declarations) = tool.get("functionDeclarations").and_then(JsValue::as_array) {
        let declarations = if vertexai {
            declarations
                .iter()
                .map(transform_vertex_declaration)
                .collect::<Result<_, _>>()?
        } else {
            declarations.clone()
        };
        result.insert("functionDeclarations".into(), JsValue::Array(declarations));
    }
    Ok(JsValue::Object(result))
}

fn transform_vertex_declaration(declaration: &JsValue) -> Result<JsValue, GoogleRequestError> {
    if declaration.get("behavior").is_some() {
        return Err(unsupported_field(true, "behavior"));
    }
    let mut result = JsObject::new();
    for key in [
        "description",
        "name",
        "parameters",
        "parametersJsonSchema",
        "response",
        "responseJsonSchema",
    ] {
        copy_non_null_field(&mut result, declaration, key);
    }
    Ok(JsValue::Object(result))
}

fn unsupported_field(vertexai: bool, field: &str) -> GoogleRequestError {
    let backend = if vertexai {
        "Gemini Enterprise Agent Platform (previously known as Vertex AI)"
    } else {
        "Gemini API"
    };
    GoogleRequestError::new(format!("{field} parameter is not supported in {backend}."), None)
}

fn validate_backend_config(vertexai: bool, config: &JsValue) -> Result<(), GoogleRequestError> {
    let tool_config = &config["toolConfig"];
    if vertexai {
        if tool_config.get("includeServerSideToolInvocations").is_some() {
            return Err(unsupported_field(vertexai, "includeServerSideToolInvocations"));
        }
        if config.get("enableEnhancedCivicAnswers").is_some() {
            return Err(unsupported_field(vertexai, "enableEnhancedCivicAnswers"));
        }
    } else if tool_config["functionCallingConfig"]
        .get("streamFunctionCallArguments")
        .is_some()
    {
        return Err(unsupported_field(vertexai, "streamFunctionCallArguments"));
    }
    Ok(())
}

fn transform_tool_config(vertexai: bool, tool_config: &JsValue) -> JsValue {
    let mut result = JsObject::new();
    copy_non_null_field(&mut result, tool_config, "retrievalConfig");
    if let Some(calling) = tool_config
        .get("functionCallingConfig")
        .filter(|value| !value.is_null())
    {
        let calling = if vertexai {
            calling.clone()
        } else {
            let mut selected = JsObject::new();
            copy_non_null_field(&mut selected, calling, "allowedFunctionNames");
            copy_non_null_field(&mut selected, calling, "mode");
            JsValue::Object(selected)
        };
        result.insert("functionCallingConfig".into(), calling);
    }
    if !vertexai {
        copy_non_null_field(&mut result, tool_config, "includeServerSideToolInvocations");
    }
    JsValue::Object(result)
}

fn copy_non_null_field(target: &mut JsObject, source: &JsValue, key: &str) {
    if let Some(value) = source.get(key).filter(|value| !value.is_null()) {
        target.insert(key.into(), value.clone());
    }
}
