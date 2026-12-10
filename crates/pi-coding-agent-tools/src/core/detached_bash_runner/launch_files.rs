//! Writes the signed launch manifest and the activation, activation-intent and foreground-cancellation marker files, and reads activations back.

use super::*;

/// `writeDetachedBashLaunchManifest`.
pub fn write_detached_bash_launch_manifest(
    path: &JsString,
    data: &DetachedBashLaunchManifestData,
) -> Result<(), DetachedBashRunnerError> {
    let unsigned = manifest_unsigned_value(data)?;
    let checksum = hash_json(&JsValue::Object(unsigned.clone()));
    let mut manifest = unsigned;
    manifest.insert("checksum".into(), JsValue::String(checksum.into()));
    write_atomic_json(path, &JsValue::Object(manifest))
}

fn manifest_unsigned_value(data: &DetachedBashLaunchManifestData) -> Result<JsObject, DetachedBashRunnerError> {
    let manifest = DetachedBashLaunchManifest {
        data: data.clone(),
        version: DETACHED_BASH_LAUNCH_VERSION,
        checksum: String::new(),
    };
    let JsValueParts::Object(mut unsigned) = js_json::to_value(&manifest)?.into_parts() else {
        return Err(DetachedBashRunnerError::new(
            "Detached Bash launch manifest must serialize to an object".to_owned(),
        ));
    };
    unsigned.shift_remove("checksum");
    Ok(unsigned)
}

/// `writeDetachedBashActivation`.
pub fn write_detached_bash_activation(
    path: &JsString,
    identity: &DetachedJobOwnershipIdentity,
) -> Result<(), DetachedBashRunnerError> {
    write_atomic_json(path, &js_json::to_value(identity)?)
}

pub(super) fn bash_activation_intent_path(activation_path: &JsString) -> JsString {
    activation_path.clone() + ".pending"
}

/// Mark an activation attempt until `activate` returns, including when it returns an error.
pub fn with_detached_bash_activation_intent<T>(
    activation_path: &JsString,
    activate: impl FnOnce() -> Result<T, DetachedBashRunnerError>,
) -> Result<T, DetachedBashRunnerError> {
    let intent_path = bash_activation_intent_path(activation_path);
    let result = (|| {
        let identity =
            read_process_identity(std::process::id()).map_err(|error| DetachedBashRunnerError::new(error.message))?;
        write_atomic_json(&intent_path, &js_json::to_value(&identity)?)?;
        activate()
    })();
    remove_activation_intent(&intent_path)?;
    result
}

fn remove_activation_intent(path: &JsString) -> Result<(), DetachedBashRunnerError> {
    match fs::remove_file(encode_node_utf8(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(
            &error, "unlink", path,
        ))),
    }
}

/// Create the marker that tells the detached runner to kill a foreground Bash payload.
/// The marker file whose presence makes the runner kill its foreground payload.
pub fn detached_bash_foreground_cancellation_path(directory: &JsString) -> JsString {
    node_join(directory, FOREGROUND_BASH_CANCELLATION_MARKER)
}

pub fn request_detached_bash_foreground_cancellation(directory: &JsString) -> Result<(), DetachedBashRunnerError> {
    let path = detached_bash_foreground_cancellation_path(directory);
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(encode_node_utf8(&path))
        .map_err(|error| DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(&error, "open", &path)))?;
    Ok(())
}

pub(super) fn parse_json_object_file(path: &JsString, label: &str) -> Result<JsObject, DetachedBashRunnerError> {
    let data = fs::read_to_string(encode_node_utf8(path)).map_err(|error| {
        let cause = pi_js_compat::node_fs::node_fs_error(&error, "open", path);
        DetachedBashRunnerError::new(js_format!("Invalid {} JSON in {}: {}", label, path, cause))
    })?;
    let parsed = js_json::parse_lossless(&data).map_err(|error| {
        DetachedBashRunnerError::new(js_format!(
            "Invalid {} JSON in {}: {}",
            label,
            path,
            error.into_message()
        ))
    })?;
    parsed
        .as_object()
        .cloned()
        .ok_or_else(|| DetachedBashRunnerError::new(js_format!("Invalid {} in {}: expected JSON object", label, path)))
}

pub(super) fn has_string_field(object: &JsObject, key: &str) -> bool {
    object.get(key).and_then(JsValue::as_string).is_some()
}

fn is_valid_detached_bash_activation(value: &JsValue) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(owner) = object.get("owner").and_then(JsValue::as_object) else {
        return false;
    };
    let valid_agent_id = matches!(owner.get("agentId"), Some(JsValue::Null | JsValue::String(_)));
    let valid_owner = owner.get("sessionId").and_then(JsValue::as_string).is_some() && valid_agent_id;
    let valid_identity = object.get("processIdentity").and_then(JsValue::as_object).is_some();
    has_string_field(object, "jobId") && valid_owner && valid_identity && has_string_field(object, "outputLabel")
}

/// `readDetachedBashActivation`; `None` when the file does not exist.
pub fn read_detached_bash_activation(
    path: &JsString,
) -> Result<Option<DetachedJobOwnershipIdentity>, DetachedBashRunnerError> {
    if !exists_sync(path) {
        return Ok(None);
    }
    let value = JsValue::Object(parse_json_object_file(path, "detached Bash activation")?);
    if !is_valid_detached_bash_activation(&value) {
        return Err(DetachedBashRunnerError::new(js_format!(
            "Invalid detached Bash activation: {}",
            path
        )));
    }
    Ok(Some(
        js_json::from_value(&value).map_err(DetachedBashRunnerError::from)?,
    ))
}

pub(super) async fn wait_for_detached_bash_launch_manifest(
    path: &JsString,
) -> Result<DetachedBashLaunchManifest, DetachedBashRunnerError> {
    let deadline = Instant::now() + Duration::from_millis(LAUNCH_MANIFEST_TIMEOUT_MS);
    while !exists_sync(path) {
        if Instant::now() >= deadline {
            return Err(DetachedBashRunnerError::new(js_format!(
                "Timed out waiting for detached Bash launch manifest: {}",
                path
            )));
        }
        tokio::time::sleep(Duration::from_millis(LAUNCH_MANIFEST_POLL_MS)).await;
    }
    read_detached_bash_launch_manifest(path)
}

pub fn read_detached_bash_launch_manifest(
    path: &JsString,
) -> Result<DetachedBashLaunchManifest, DetachedBashRunnerError> {
    let parsed = parse_json_object_file(path, "detached Bash launch manifest")?;
    let Some(checksum) = valid_detached_bash_launch_manifest_checksum(&parsed) else {
        return Err(DetachedBashRunnerError::new(js_format!(
            "Invalid detached Bash launch manifest: {}",
            path
        )));
    };
    let data = js_json::from_value(&JsValue::Object(parsed))?;
    Ok(DetachedBashLaunchManifest {
        data,
        version: DETACHED_BASH_LAUNCH_VERSION,
        checksum,
    })
}

fn valid_detached_bash_launch_manifest_checksum(object: &JsObject) -> Option<String> {
    if !has_valid_detached_bash_launch_manifest_shape(object) {
        return None;
    }
    let stored_checksum = object.get("checksum").and_then(JsValue::as_string)?;
    let mut unsigned = object.clone();
    unsigned.shift_remove("checksum");
    let checksum = hash_json(&JsValue::Object(unsigned));
    (stored_checksum == &JsString::from(checksum.clone())).then_some(checksum)
}

fn has_valid_detached_bash_launch_manifest_shape(object: &JsObject) -> bool {
    let version_matches = object.get("version").and_then(JsValue::as_f64) == Some(DETACHED_BASH_LAUNCH_VERSION as f64);
    let string_fields = [
        "activationPath",
        "command",
        "controlDbPath",
        "cwd",
        "foregroundCompletionPath",
        "sessionPath",
    ];
    let strings_are_valid = string_fields.iter().all(|field| has_string_field(object, field));
    let args_are_valid = object
        .get("args")
        .and_then(JsValue::as_array)
        .is_some_and(|args| args.iter().all(|arg| arg.as_string().is_some()));
    let artifacts_are_valid = object
        .get("artifacts")
        .and_then(JsValue::as_object)
        .is_some_and(|artifacts| has_string_field(artifacts, "directory") && has_string_field(artifacts, "outputPath"));
    let env_is_valid = object.get("env").and_then(JsValue::as_object).is_some();
    let runner_address_is_valid = object.get("runnerAddress").and_then(JsValue::as_object).is_some();

    version_matches
        && strings_are_valid
        && args_are_valid
        && artifacts_are_valid
        && env_is_valid
        && runner_address_is_valid
}
