//! Validation and parsing of stored mailbox and agent payloads: file references, steering checkpoints, legacy artifact fields and mailbox kind/status strings.

use super::*;

pub(crate) fn parse_json_object_lossless(value: impl Into<JsString>) -> Option<JsObject> {
    js_json::parse_lossless(value).ok()?.into_object()
}

pub(crate) fn require_native_string_field<'a>(
    data: &'a JsObject,
    field: &str,
    context: &JsString,
) -> Result<&'a JsString, ControlDbError> {
    match data.get(field) {
        Some(JsValue::String(value)) => Ok(value),
        _ => Err(ControlDbError::new(js_format!(
            "Invalid persisted {} at {}: expected a string",
            field,
            context
        ))),
    }
}

pub(super) fn validate_mailbox_payload<'a>(
    data: &'a JsValue,
    context: &JsString,
) -> Result<&'a JsObject, ControlDbError> {
    let JsValue::Object(payload) = data else {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted mailbox payload at {}",
            context
        )));
    };
    validate_mailbox_object(payload, context)?;
    Ok(payload)
}

pub(super) fn validate_mailbox_object(payload: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if payload.is_empty() {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted mailbox payload at {}: expected fields",
            context
        )));
    }
    reject_legacy_artifact_keys(payload, context)?;
    for field in [
        "id",
        "fromAgentId",
        "toAgentId",
        "kind",
        "status",
        "createdAt",
        "updatedAt",
    ] {
        if field == "createdAt" && payload.get(field) == Some(&JsValue::Null) {
            continue;
        }
        if payload.get(field).is_some() {
            require_native_string_field(payload, field, context)?;
        }
    }
    if payload.get("body").is_some() {
        require_native_string_field(payload, "body", context)?;
    }
    validate_file_refs(payload.get("fileRefs"), context)?;
    parse_steering_checkpoint(payload.get("targetCheckpoint"), context)?;
    if payload
        .get("fromUser")
        .is_some_and(|value| value != &JsValue::Bool(true))
    {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted fromUser at {}: expected true",
            context
        )));
    }
    Ok(())
}

pub(crate) fn validate_persisted_agent_payload(data: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if data.is_empty() {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted agent payload at {}: expected fields",
            context
        )));
    }
    reject_legacy_artifact_keys(data, context)?;
    validate_persisted_revision(data, context)?;
    if let Some(policy) = data.get("suppressTerminalNotification")
        && policy.as_bool().is_none()
    {
        return Err(ControlDbError::new(js_format!(
            "Invalid persisted suppressTerminalNotification at {}: expected a boolean",
            context
        )));
    }
    validate_persisted_permission(data, context)?;
    validate_persisted_result(data, context)
}

fn validate_persisted_revision(data: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if let Some(revision) = data.get("revision") {
        let valid = revision
            .as_f64()
            .is_some_and(|value| value >= 0.0 && value.fract() == 0.0);
        if !valid {
            return Err(ControlDbError::new(js_format!(
                "Invalid persisted revision at {}: expected a non-negative integer",
                context
            )));
        }
    }
    Ok(())
}

fn validate_persisted_permission(data: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if let Some(permission) = data.get("permission") {
        let JsValue::Object(permission) = permission else {
            return Err(ControlDbError::new(js_format!(
                "Invalid persisted permission at {}",
                context
            )));
        };
        require_native_string_field(permission, "policy", &js_format!("{}.permission", context))?;
        if !permission.get("narrowed").and_then(JsValue::as_bool).is_some() {
            return Err(ControlDbError::new(js_format!(
                "Invalid persisted narrowed at {}.permission: expected a boolean",
                context
            )));
        }
    }
    Ok(())
}

fn validate_persisted_result(data: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    if let Some(result) = data.get("result") {
        let JsValue::Object(result) = result else {
            return Err(ControlDbError::new(js_format!(
                "Invalid persisted agent result at {}",
                context
            )));
        };
        validate_file_refs(result.get("fileRefs"), &js_format!("{}.result", context))?;
    }
    Ok(())
}

fn reject_legacy_artifact_fields(value: &JsValue, context: &JsString) -> Result<(), ControlDbError> {
    match value {
        JsValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                reject_legacy_artifact_fields(item, &js_format!("{}[{}]", context, index.to_string()))?;
            }
            Ok(())
        }
        JsValue::Object(object) => reject_legacy_artifact_keys(object, context),
        _ => Ok(()),
    }
}

fn reject_legacy_artifact_keys(object: &JsObject, context: &JsString) -> Result<(), ControlDbError> {
    for (key, nested) in object {
        if key == "artifactIds" || key == "artifactRefs" {
            return Err(ControlDbError::new(js_format!(
                "Legacy artifact fields are not supported at {}.{}",
                context,
                key
            )));
        }
        reject_legacy_artifact_fields(nested, &js_format!("{}.{}", context, key))?;
    }
    Ok(())
}

fn file_ref_items<'a>(value: Option<&'a JsValue>, context: &JsString) -> Result<Option<&'a [JsValue]>, ControlDbError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let JsValue::Array(items) = value else {
        return Err(ControlDbError::new(js_format!(
            "Invalid file references at {}: expected an array",
            context
        )));
    };
    Ok(Some(items))
}

fn file_ref_fields<'a>(
    item: &'a JsValue,
    index: usize,
    context: &JsString,
) -> Result<(&'a JsString, Option<&'a JsString>), ControlDbError> {
    let invalid = |reason: &str| {
        ControlDbError::new(js_format!(
            "Invalid file reference at {}[{}]{}",
            context,
            index.to_string(),
            reason
        ))
    };
    let reference = item.as_object().ok_or_else(|| invalid(""))?;
    let path = reference
        .get("path")
        .and_then(JsValue::as_string)
        .filter(|path| path.starts_with("/"))
        .ok_or_else(|| invalid(": path must be absolute"))?;
    let label = match reference.get("label") {
        None => None,
        Some(JsValue::String(label)) => Some(label),
        Some(_) => return Err(invalid(": label must be a string")),
    };
    Ok((path, label))
}

fn validate_file_refs(value: Option<&JsValue>, context: &JsString) -> Result<(), ControlDbError> {
    for (index, item) in file_ref_items(value, context)?.unwrap_or_default().iter().enumerate() {
        file_ref_fields(item, index, context)?;
    }
    Ok(())
}

pub(crate) fn parse_file_refs(
    value: Option<&JsValue>,
    context: &JsString,
) -> Result<Option<Vec<AgentFileReference>>, ControlDbError> {
    let Some(items) = file_ref_items(value, context)? else {
        return Ok(None);
    };
    let mut refs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let (path, label) = file_ref_fields(item, index, context)?;
        refs.push(AgentFileReference {
            path: path.clone(),
            label: label.cloned(),
        });
    }
    Ok(Some(refs))
}

pub(crate) fn parse_steering_checkpoint(
    value: Option<&JsValue>,
    context: &JsString,
) -> Result<Option<SteeringCheckpoint>, ControlDbError> {
    let Some(value) = value else {
        return Ok(None);
    };
    match value {
        JsValue::String(tag) if tag == "next_model_call" => Ok(Some(SteeringCheckpoint::NextModelCall)),
        JsValue::String(tag) if tag == "after_tool_result" => Ok(Some(SteeringCheckpoint::AfterToolResult)),
        JsValue::String(tag) if tag == "when_waiting" => Ok(Some(SteeringCheckpoint::WhenWaiting)),
        _ => Err(ControlDbError::new(js_format!(
            "Invalid steering checkpoint at {}",
            context
        ))),
    }
}

pub(crate) fn to_runtime_mailbox_message_kind<T: PartialEq<str> + ?Sized>(value: &T) -> RuntimeMailboxMessageKind {
    [
        ("message", RuntimeMailboxMessageKind::Message),
        ("ask", RuntimeMailboxMessageKind::Ask),
        ("reply", RuntimeMailboxMessageKind::Reply),
        ("steer", RuntimeMailboxMessageKind::Steer),
        ("parent_request", RuntimeMailboxMessageKind::ParentRequest),
        ("system", RuntimeMailboxMessageKind::System),
    ]
    .into_iter()
    .find(|(name, _)| value == *name)
    .map_or(RuntimeMailboxMessageKind::Message, |(_, kind)| kind)
}

pub(crate) fn to_runtime_mailbox_message_status<T: PartialEq<str> + ?Sized>(value: &T) -> RuntimeMailboxMessageStatus {
    if value == "pending" {
        RuntimeMailboxMessageStatus::Pending
    } else if value == "claimed" {
        RuntimeMailboxMessageStatus::Claimed
    } else {
        RuntimeMailboxMessageStatus::Failed
    }
}
