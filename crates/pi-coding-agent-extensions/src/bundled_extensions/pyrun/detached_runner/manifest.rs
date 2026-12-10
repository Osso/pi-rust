use super::*;

/// Field order follows the foreground launch call in `detached-evaluation.ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedPyrunLaunchManifestData {
    pub activation_path: JsString,
    pub bridge_request_path: JsString,
    pub bridge_response_path: JsString,
    pub foreground_completion_path: JsString,
    pub artifacts: DetachedJobArtifacts,
    pub control_db_path: JsString,
    pub params: CanonicalPyrunEvalParams,
    pub runner_address: RuntimeMailboxAddress,
    pub runner_options: PyrunRunnerOptions,
    pub runner_process_identity: crate::core::runtime_process::ProcessIdentity,
    pub session_path: JsString,
    /// Socket of the named Pyrun session's proxy; without it the runner starts its own Python.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_socket_path: Option<JsString>,
    #[serde(serialize_with = "serialize_js_number")]
    pub started_at: f64,
    pub supervisor_process_identity: crate::core::runtime_process::ProcessIdentity,
    /// Absent in legacy manifests written before tool-call correlation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<JsString>,
}

/// `JSON.stringify(number)`: integral finite numbers use integer notation.
fn serialize_js_number<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serde::Serialize::serialize(&pi_js_compat::number::js_number_value(*value), serializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedPyrunLaunchManifest {
    #[serde(flatten)]
    pub data: DetachedPyrunLaunchManifestData,
    #[serde(serialize_with = "serialize_js_number")]
    pub version: f64,
    pub checksum: JsString,
}

fn sync_path(path: &JsString) -> Result<(), JsString> {
    let file = std::fs::File::open(encode_node_utf8(path)).map_err(|error| JsString::from(error.to_string()))?;
    file.sync_all().map_err(|error| JsString::from(error.to_string()))
}

/// `writeDetachedPyrunLaunchManifest`.
pub fn write_detached_pyrun_launch_manifest(
    path: &JsString,
    data: &DetachedPyrunLaunchManifestData,
) -> Result<(), JsString> {
    let mut unsigned = js_json::to_value(data).map_err(|error| JsString::from(error.to_string()))?;
    let Some(object) = unsigned.as_object_mut() else {
        return Err("detached Pyrun manifest must serialize to an object".into());
    };
    object.insert(
        "version".into(),
        pi_js_compat::number::js_number_value(DETACHED_PYRUN_LAUNCH_VERSION).into(),
    );
    let checksum = hash_json(&Value::Object(object.clone()));
    object.insert("checksum".into(), Value::String(checksum.into()));
    let serialized = format!("{}\n", js_json::stringify_lossless(&unsigned));
    write_record_atomically(path, serialized.as_bytes())
}

fn write_record_atomically(path: &JsString, content: &[u8]) -> Result<(), JsString> {
    let temporary_path = js_format!("{}.tmp", path);
    write_private(&temporary_path, content)?;
    sync_path(&temporary_path)?;
    std::fs::rename(encode_node_utf8(&temporary_path), encode_node_utf8(path))
        .map_err(|error| JsString::from(error.to_string()))?;
    let directory = node_dirname(path);
    sync_path(&directory)
}

pub(in super::super) fn write_private(path: &JsString, content: &[u8]) -> Result<(), JsString> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    let mut file = options
        .open(encode_node_utf8(path))
        .map_err(|error| JsString::from(error.to_string()))?;
    file.write_all(content)
        .map_err(|error| JsString::from(error.to_string()))
}

/// `writeDetachedPyrunActivation`.
pub fn write_detached_pyrun_activation(
    path: &JsString,
    identity: &DetachedJobOwnershipIdentity,
) -> Result<(), JsString> {
    let serialized = format!(
        "{}\n",
        js_json::stringify_lossless(&js_json::to_value(identity).map_err(|error| JsString::from(error.to_string()))?)
    );
    write_record_atomically(path, serialized.as_bytes())
}

fn is_manifest_string(value: Option<&Value>) -> bool {
    value.is_some_and(Value::is_string)
}

fn is_manifest_object(value: Option<&Value>, required_strings: &[&str]) -> bool {
    let Some(value) = value.and_then(Value::as_object) else {
        return false;
    };
    required_strings
        .iter()
        .all(|key| value.get(*key).is_some_and(Value::is_string))
}

fn parse_json_object_file(content: &str, label: &str, path: &JsString) -> Result<Value, JsString> {
    let parsed: Value = js_json::parse_lossless(content)
        .map_err(|error| js_format!("Invalid {} JSON in {}: {}", label, path, error.into_message()))?;
    if parsed.is_object() {
        Ok(parsed)
    } else {
        Err(js_format!("Invalid {} in {}: expected JSON object", label, path))
    }
}

/// `readDetachedPyrunActivation`.
pub fn read_detached_pyrun_activation(path: &JsString) -> Result<Option<DetachedJobOwnershipIdentity>, JsString> {
    if !exists_sync(path) {
        return Ok(None);
    }
    let content = std::fs::read_to_string(encode_node_utf8(path)).map_err(|error| JsString::from(error.to_string()))?;
    let value = parse_json_object_file(&content, "detached Pyrun activation", path)?;
    let object = value
        .as_object()
        .ok_or_else(|| JsString::from("detached Pyrun activation must be an object"))?;
    let owner = object.get("owner").and_then(Value::as_object);
    let valid = is_manifest_string(object.get("jobId"))
        && owner.is_some_and(|owner| {
            is_manifest_string(owner.get("sessionId"))
                && owner
                    .get("agentId")
                    .is_some_and(|value| value.is_null() || value.is_string())
        })
        && is_manifest_object(object.get("processIdentity"), &[])
        && is_manifest_string(object.get("outputLabel"));
    if !valid {
        return Err(js_format!("Invalid detached Pyrun activation: {}", path));
    }
    js_json::from_value(&value)
        .map(Some)
        .map_err(|error| JsString::from(error.to_string()))
}

/// `readDetachedPyrunLaunchManifest`.
pub fn read_detached_pyrun_launch_manifest(path: &JsString) -> Result<DetachedPyrunLaunchManifest, JsString> {
    let content = std::fs::read_to_string(encode_node_utf8(path)).map_err(|error| JsString::from(error.to_string()))?;
    let value = parse_json_object_file(&content, "detached Pyrun launch manifest", path)?;
    let original = value.clone();
    let mut unsigned = value;
    let Some(object) = unsigned.as_object_mut() else {
        return Err(js_format!("Invalid detached Pyrun launch manifest: {}", path));
    };
    let checksum = object
        .shift_remove(&JsString::from("checksum"))
        .and_then(|checksum| checksum.as_string().cloned());
    let version = object.get("version").and_then(Value::as_f64);
    let started_at = object.get("startedAt").and_then(Value::as_f64);
    let valid = version == Some(DETACHED_PYRUN_LAUNCH_VERSION)
        && checksum.as_ref().is_some_and(|checksum| !checksum.is_empty())
        && started_at.is_some_and(f64::is_finite)
        && valid_launch_manifest_fields(object)
        && checksum.as_ref() == Some(&JsString::from(hash_json(&unsigned)));
    if !valid {
        return Err(js_format!("Invalid detached Pyrun launch manifest: {}", path));
    }
    js_json::from_value(&original).map_err(|error| JsString::from(error.to_string()))
}

fn valid_launch_manifest_fields(object: &pi_js_compat::js_json::JsObject) -> bool {
    is_manifest_string(object.get("activationPath"))
        && is_manifest_object(object.get("artifacts"), &["directory", "outputPath"])
        && is_manifest_string(object.get("bridgeRequestPath"))
        && is_manifest_string(object.get("bridgeResponsePath"))
        && is_manifest_string(object.get("controlDbPath"))
        && is_manifest_string(object.get("foregroundCompletionPath"))
        && is_manifest_object(object.get("params"), &[])
        && is_manifest_object(object.get("runnerAddress"), &[])
        && is_manifest_object(object.get("runnerOptions"), &[])
        && is_manifest_object(object.get("runnerProcessIdentity"), &[])
        && is_manifest_string(object.get("sessionPath"))
        && object.get("sessionSocketPath").is_none_or(Value::is_string)
        && is_manifest_object(object.get("supervisorProcessIdentity"), &[])
        && object.get("toolCallId").is_none_or(Value::is_string)
}
