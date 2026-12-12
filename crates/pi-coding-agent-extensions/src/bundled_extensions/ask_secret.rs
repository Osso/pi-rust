//! Bundled `ask-secret` extension at the common source pin.

use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::sync::{Arc, OnceLock};

use pi_agent_core::agent::types::{AgentToolResult, AgentToolUpdateCallback};
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionContext, ExtensionMode, ExtensionUiDialogOptions, HandlerError, ToolDefinition,
};
use crate::utils::paths::{node_basename, node_dirname, node_join};

const AUTH_SUDO_EXECUTABLE: &str = "authsudo";
const SECRETS_BROKER_ADMIN: &str = "/usr/bin/secrets-broker-admin";
const PROVISION_OPERATION: &str = "provision-browser";
#[cfg(unix)]
const DIRECTORY_MODE: u32 = 0o700;
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;
#[cfg(not(unix))]
const UNSUPPORTED_SECRET_FILE: &str =
    "ask_secret file secrets require Unix owner-only permissions, which this platform does not support";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskSecretBrowserField {
    #[serde(rename = "type")]
    pub field_type: JsString,
    pub name: JsString,
    pub selector: JsString,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskSecretProvisionRequest {
    pub record: JsString,
    pub fields: Vec<AskSecretBrowserField>,
    /// Serialized request fields, preserving the caller's object key order.
    #[serde(skip)]
    pub fields_json: String,
}

pub type AskSecretProvisioner = Arc<
    dyn Fn(
            AskSecretProvisionRequest,
            Vec<JsString>,
            Option<AbortSignal>,
        ) -> BoxFuture<'static, Result<(), HandlerError>>
        + Send
        + Sync,
>;
pub type AskSecretRenameFile =
    Arc<dyn Fn(JsString, JsString) -> BoxFuture<'static, Result<(), HandlerError>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct AskSecretToolOptions {
    pub provision: Option<AskSecretProvisioner>,
    pub rename_file: Option<AskSecretRenameFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskSecretDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<JsString>,
    pub status: AskSecretStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskSecretStatus {
    Provisioned,
    Cancelled,
    Unavailable,
}

enum SecretRequest {
    Browser(AskSecretProvisionRequest),
    File { path: JsString, label: JsString },
}

pub fn ask_secret_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_tool(create_ask_secret_tool_definition(AskSecretToolOptions::default()))
}

pub fn create_ask_secret_tool_definition(options: AskSecretToolOptions) -> ToolDefinition {
    let provision = options.provision.unwrap_or_else(|| {
        Arc::new(|request, values, signal| Box::pin(provision_browser_credential(request, values, signal)))
    });
    let rename_file = options
        .rename_file
        .unwrap_or_else(|| Arc::new(|source, destination| Box::pin(rename_secret_file(source, destination))));
    ToolDefinition {
        name: "ask_secret".to_owned(),
        label: "Ask Secret".into(),
        description:
            "Prompt for browser credentials or one file-backed secret without returning secret values to the model."
                .into(),
        prompt_snippet: Some(
            "Prompt for browser credentials or a single file-backed secret through a hidden interactive prompt.".into(),
        ),
        prompt_guidelines: None,
        approval_required: Some(true),
        approval_kind: None,
        parameters: ask_secret_schema(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: Some(pi_agent_core::harness::types::ToolExecutionMode::Sequential),
        execute: ask_secret_execute(provision, rename_file),
        render_call: None,
        render_result: None,
    }
}

fn ask_secret_execute(
    provision: AskSecretProvisioner,
    rename_file: AskSecretRenameFile,
) -> crate::core::extensions::types::ToolExecute {
    Arc::new(
        move |_tool_call_id: String,
              params: JsValue,
              signal: Option<AbortSignal>,
              _on_update: Option<AgentToolUpdateCallback>,
              ctx: Option<ExtensionContext>| {
            let provision = Arc::clone(&provision);
            let rename_file = Arc::clone(&rename_file);
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                execute_ask_secret(provision, rename_file, params, signal, ctx).await
            })
        },
    )
}

/// Renames like Node `fs.rename`, reporting failures as Node errors with a `dest` property.
async fn rename_secret_file(source: JsString, destination: JsString) -> Result<(), HandlerError> {
    tokio::fs::rename(encode_node_utf8(&source), encode_node_utf8(&destination))
        .await
        .map_err(|error| {
            let mut record = pi_js_compat::node_fs::node_fs_error_record(&error, "rename", &source);
            record.message = pi_js_compat::node_fs::node_fs_dest_error(&error, "rename", &source, &destination);
            HandlerError::from(NativeNodeError::from(record).with_property("dest", JsValue::String(destination)))
        })
}

fn ask_secret_schema() -> serde_json::Value {
    let field_schema = ask_secret_field_schema();
    json!({
        "type":"object",
        "properties":{
            "path":{"type":"string","description":"File secret: absolute destination path. Use with label, not record/fields."},
            "label":{"type":"string","description":"File secret: non-empty user-facing label for the masked secret prompt."},
            "record":{"type":"string","description":"Browser credentials: Secrets Broker record path. Use with fields, not path/label."},
            "fields":{"type":"array","items":field_schema,"minItems":1}
        },"additionalProperties":false
    })
}

fn ask_secret_field_schema() -> serde_json::Value {
    json!({
        "type":"object","required":["type","name","selector"],
        "properties":{
            "type":{"anyOf":[{"type":"string","const":"text"},{"type":"string","const":"email"},{"type":"string","const":"password"}]},
            "name":{"type":"string","description":"Non-empty user-facing credential field name."},
            "selector":{"type":"string","description":"CSS selector for the browser field."}
        },"additionalProperties":false
    })
}

async fn execute_ask_secret(
    provision: AskSecretProvisioner,
    rename_file: AskSecretRenameFile,
    params: JsValue,
    signal: Option<AbortSignal>,
    ctx: ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    let request = parse_request(&params)?;
    #[cfg(windows)]
    if matches!(&request, SecretRequest::File { .. }) {
        return Err(HandlerError::new(UNSUPPORTED_SECRET_FILE));
    }
    validate_request(&request)?;
    if !ctx.has_ui()? || !matches!(ctx.mode()?, ExtensionMode::Tui | ExtensionMode::Rpc) {
        return Ok(status_result(
            "Error: ask_secret requires an interactive TUI or RPC session",
            AskSecretStatus::Unavailable,
        ));
    }
    match request {
        SecretRequest::Browser(request) => execute_browser_request(provision, request, signal, ctx).await,
        SecretRequest::File { path, label } => execute_file_request(rename_file, path, label, signal, ctx).await,
    }
}

async fn execute_browser_request(
    provision: AskSecretProvisioner,
    request: AskSecretProvisionRequest,
    signal: Option<AbortSignal>,
    ctx: ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    let mut values = Vec::new();
    for field in &request.fields {
        let value = ctx
            .ui()?
            .input(
                &field.name,
                Some(&pi_js_compat::js_format!("Enter {}", field.name)),
                Some(&ExtensionUiDialogOptions {
                    signal: signal.clone(),
                    timeout: None,
                    secret: (field.field_type == "password").then_some(true),
                    ..Default::default()
                }),
            )
            .await
            .map_err(HandlerError::from)?;
        let Some(value) = value else {
            return Ok(status_result(
                "Secret provisioning cancelled.",
                AskSecretStatus::Cancelled,
            ));
        };
        values.push(value);
    }
    provision(request.clone(), values, signal).await?;
    ask_secret_result(
        pi_js_compat::js_format!("Provisioned Secrets Broker record {}.", request.record),
        &AskSecretDetails {
            path: None,
            record: Some(request.record),
            status: AskSecretStatus::Provisioned,
        },
    )
}

async fn execute_file_request(
    rename_file: AskSecretRenameFile,
    path: JsString,
    label: JsString,
    signal: Option<AbortSignal>,
    ctx: ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    validate_file_destination(&path)?;
    let secret = ctx
        .ui()?
        .input(
            &label,
            Some(&"Enter secret".into()),
            Some(&ExtensionUiDialogOptions {
                signal: signal.clone(),
                timeout: None,
                secret: Some(true),
                ..Default::default()
            }),
        )
        .await
        .map_err(HandlerError::from)?;
    let Some(secret) = secret else {
        return Ok(status_result(
            "Secret provisioning cancelled.",
            AskSecretStatus::Cancelled,
        ));
    };
    let mut payload = encode_node_utf8(&secret).into_bytes();
    payload.push(b'\n');
    let result = write_secret_payload_atomically(&path, &payload, rename_file, signal).await;
    payload.fill(0);
    result?;
    ask_secret_result(
        pi_js_compat::js_format!("Saved secret to {}.", path),
        &AskSecretDetails {
            path: Some(path),
            record: None,
            status: AskSecretStatus::Provisioned,
        },
    )
}

fn parse_request(params: &JsValue) -> Result<SecretRequest, HandlerError> {
    let is_file = params.get("path").is_some() || params.get("label").is_some();
    let is_browser = params.get("record").is_some() || params.get("fields").is_some();
    if is_file == is_browser {
        return Err(HandlerError::new(
            "ask_secret takes either path and label, or record and fields",
        ));
    }
    if is_file {
        require_field(params, "path", "path is required with label")?;
        require_field(params, "label", "label is required with path")?;
        return Ok(SecretRequest::File {
            path: string_field(params, "path")?,
            label: string_field(params, "label")?,
        });
    }
    require_field(params, "record", "record is required with fields")?;
    require_field(params, "fields", "fields is required with record")?;
    let raw_fields = params.get("fields");
    let fields = parse_browser_fields(raw_fields)?;
    Ok(SecretRequest::Browser(AskSecretProvisionRequest {
        record: string_field(params, "record")?,
        fields,
        fields_json: raw_fields.map(js_json::stringify_lossless).unwrap_or_default(),
    }))
}

fn parse_browser_fields(raw_fields: Option<&JsValue>) -> Result<Vec<AskSecretBrowserField>, HandlerError> {
    raw_fields
        .and_then(JsValue::as_array)
        .ok_or_else(|| HandlerError::new("fields must be an array"))?
        .iter()
        .map(|field| {
            Ok(AskSecretBrowserField {
                field_type: field
                    .get("type")
                    .and_then(JsValue::as_string)
                    .cloned()
                    .unwrap_or_default(),
                name: string_field(field, "name")?,
                selector: string_field(field, "selector")?,
            })
        })
        .collect()
}

fn require_field(params: &JsValue, field: &str, message: &str) -> Result<(), HandlerError> {
    if params.get(field).is_none() {
        return Err(HandlerError::new(message));
    }
    Ok(())
}

fn string_field(params: &JsValue, name: &str) -> Result<JsString, HandlerError> {
    params
        .get(name)
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| HandlerError::new(format!("{name} must be a string")))
}

fn validate_request(request: &SecretRequest) -> Result<(), HandlerError> {
    let request = match request {
        SecretRequest::File { path, label } => {
            validate_argument(path, "path")?;
            validate_argument(label, "label")?;
            if !path.starts_with("/") {
                return Err(HandlerError::new("path must be absolute"));
            }
            return Ok(());
        }
        SecretRequest::Browser(request) => request,
    };
    validate_argument(&request.record, "record")?;
    if request.fields.is_empty() {
        return Err(HandlerError::new("fields must not be empty"));
    }
    for (index, field) in request.fields.iter().enumerate() {
        if field.field_type != "text" && field.field_type != "email" && field.field_type != "password" {
            return Err(HandlerError::new(format!("fields[{index}].type is invalid")));
        }
        validate_argument(&field.name, &format!("fields[{index}].name"))?;
        validate_argument(&field.selector, &format!("fields[{index}].selector"))?;
    }
    if request.record.starts_with("/") || request.record.split('/').any(|segment| segment == "..") {
        return Err(HandlerError::new("record must be a relative Secrets Broker path"));
    }
    Ok(())
}

fn validate_argument(value: &JsString, name: &str) -> Result<(), HandlerError> {
    if value.trim().is_empty() {
        return Err(HandlerError::new(format!("{name} must not be empty")));
    }
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(r"\p{C}").expect("constant control character pattern"));
    if char::decode_utf16(value.units().iter().copied()).any(|decoded| match decoded {
        Ok(character) => pattern.is_match(&character.to_string()),
        Err(_) => true,
    }) {
        return Err(HandlerError::new(format!("{name} must not contain control characters")));
    }
    Ok(())
}

fn file_error(error: &std::io::Error, operation: &str, path: &JsString) -> HandlerError {
    NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(error, operation, path)).into()
}

fn validate_file_destination(path: &JsString) -> Result<(), HandlerError> {
    match std::fs::symlink_metadata(encode_node_utf8(path)) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(HandlerError::new("path must not reference a symbolic link"))
        }
        Ok(metadata) if !metadata.is_file() => {
            Err(HandlerError::new("path must reference a regular file or not exist"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(file_error(&error, "lstat", path)),
    }
}

/// Creates `path` as a new file readable only by its owner.
#[cfg(unix)]
fn create_private_secret_file(path: &JsString) -> Result<std::fs::File, HandlerError> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(encode_node_utf8(path))
        .map_err(|error| file_error(&error, "open", path))?;
    file.set_permissions(std::fs::Permissions::from_mode(FILE_MODE))
        .map_err(|error| file_error(&error, "fchmod", path))?;
    Ok(file)
}

/// Without owner-only permissions a secret file could be readable by other users, so it is refused.
#[cfg(not(unix))]
fn create_private_secret_file(_path: &JsString) -> Result<std::fs::File, HandlerError> {
    Err(HandlerError::new(UNSUPPORTED_SECRET_FILE))
}

/// Creates `directory` and its missing ancestors readable only by their owner.
#[cfg(unix)]
fn create_private_directory(directory: &JsString) -> Result<(), HandlerError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(encode_node_utf8(directory))
        .map_err(|error| file_error(&error, "mkdir", directory))
}

#[cfg(not(unix))]
fn create_private_directory(_directory: &JsString) -> Result<(), HandlerError> {
    Err(HandlerError::new(UNSUPPORTED_SECRET_FILE))
}

fn write_and_sync_secret(path: &JsString, payload: &[u8]) -> Result<(), HandlerError> {
    let mut file = create_private_secret_file(path)?;
    file.write_all(payload)
        .map_err(|error| file_error(&error, "write", path))?;
    file.sync_all().map_err(|error| file_error(&error, "fsync", path))
}

async fn write_secret_payload_atomically(
    path: &JsString,
    payload: &[u8],
    rename_file: AskSecretRenameFile,
    signal: Option<AbortSignal>,
) -> Result<(), HandlerError> {
    throw_if_aborted(signal.as_ref())?;
    let parent = node_dirname(path);
    create_private_directory(&parent)?;
    validate_file_destination(path)?;
    let temporary = node_join(
        &parent,
        pi_js_compat::js_format!(
            ".{}.{}.tmp",
            node_basename(path),
            pi_ai::utils::random_uuid::random_uuid()?
        ),
    );
    let result = async {
        write_and_sync_secret(&temporary, payload)?;
        throw_if_aborted(signal.as_ref())?;
        validate_file_destination(path)?;
        rename_file(temporary.clone(), path.clone()).await
    }
    .await;
    let cleanup = remove_temporary_secret(&temporary);
    combine_write_and_cleanup(result, cleanup)
}

fn remove_temporary_secret(temporary: &JsString) -> Result<(), HandlerError> {
    match std::fs::remove_file(encode_node_utf8(temporary)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(file_error(&error, "unlink", temporary)),
    }
}

/// A failed write and a failed cleanup surface together as an `AggregateError`.
fn combine_write_and_cleanup(
    result: Result<(), HandlerError>,
    cleanup: Result<(), HandlerError>,
) -> Result<(), HandlerError> {
    match (result, cleanup) {
        (Err(write), Err(cleanup)) => {
            let errors = [write, cleanup]
                .into_iter()
                .map(|error| pi_ai::request::CallbackError::from(error).thrown_value().value())
                .collect::<Vec<_>>();
            Err(NativeNodeError::from_constructor(
                NativeErrorClass::AggregateError,
                "Secret file write and cleanup failed",
            )
            .with_property("errors", JsValue::Array(errors))
            .into())
        }
        (Err(error), _) | (_, Err(error)) => Err(error),
        _ => Ok(()),
    }
}

fn throw_if_aborted(signal: Option<&AbortSignal>) -> Result<(), HandlerError> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(HandlerError::new("ask_secret cancelled"));
    }
    Ok(())
}

fn ask_secret_result(text: impl Into<JsString>, details: &AskSecretDetails) -> Result<AgentToolResult, HandlerError> {
    Ok(AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(js_json::to_value(details).map_err(|error| HandlerError::new(error.to_string()))?),
        is_error: None,
        terminate: None,
    })
}

fn status_result(text: &str, status: AskSecretStatus) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(pi_js_compat::js_json!({"status": match status {
            AskSecretStatus::Provisioned => "provisioned", AskSecretStatus::Cancelled => "cancelled", AskSecretStatus::Unavailable => "unavailable",
        }})),
        is_error: None,
        terminate: None,
    }
}

async fn provision_browser_credential(
    request: AskSecretProvisionRequest,
    values: Vec<JsString>,
    signal: Option<AbortSignal>,
) -> Result<(), HandlerError> {
    throw_if_aborted(signal.as_ref())?;
    let mut child = spawn_browser_provisioner(&request).map_err(|_| provisioning_failure(signal.as_ref()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| HandlerError::new("Secrets Broker provisioning has no stdin"))?;
    let value = js_json::to_value(&values).map_err(|error| HandlerError::new(error.to_string()))?;
    let mut payload = js_json::stringify_lossless(&value).into_bytes();
    let operation = async {
        stdin.write_all(&payload).await.map_err(|_| ())?;
        stdin.shutdown().await.map_err(|_| ())?;
        drop(stdin);
        child.wait().await.map(|status| status.code()).map_err(|_| ())
    };
    let result = match signal.as_ref() {
        Some(signal) => tokio::select! { result = operation => result, _ = signal.wait() => Err(()) },
        None => operation.await,
    };
    payload.fill(0);
    if signal.as_ref().is_some_and(AbortSignal::aborted) {
        terminate_aborted_provisioner(&mut child, signal.as_ref()).await?;
        return Err(HandlerError::new("ask_secret cancelled"));
    }
    match result {
        Ok(Some(0)) => Ok(()),
        _ => Err(provisioning_failure(signal.as_ref())),
    }
}

fn spawn_browser_provisioner(request: &AskSecretProvisionRequest) -> std::io::Result<tokio::process::Child> {
    tokio::process::Command::from(pi_js_compat::node_child_process::node_command(AUTH_SUDO_EXECUTABLE))
        .args([
            "-u",
            "secrets-broker",
            SECRETS_BROKER_ADMIN,
            PROVISION_OPERATION,
            "--record",
        ])
        .arg(encode_node_utf8(&request.record))
        .arg("--fields-json")
        .arg(&request.fields_json)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

async fn terminate_aborted_provisioner(
    child: &mut tokio::process::Child,
    signal: Option<&AbortSignal>,
) -> Result<(), HandlerError> {
    if child.id().is_some() {
        crate::utils::child_process::send_child_sigterm(child).map_err(|_| provisioning_failure(signal))?;
        child.wait().await.map_err(|_| provisioning_failure(signal))?;
    }
    Ok(())
}

fn provisioning_failure(signal: Option<&AbortSignal>) -> HandlerError {
    if signal.is_some_and(AbortSignal::aborted) {
        HandlerError::new("ask_secret cancelled")
    } else {
        HandlerError::new("Secrets Broker provisioning failed")
    }
}

#[cfg(test)]
mod gap_ask_secret_tests {
    use super::*;
    use pi_js_compat::js_json as value;

    #[test]
    fn gap_ask_secret_request_validation() {
        for (params, expected) in [
            (
                value!({}),
                "ask_secret takes either path and label, or record and fields",
            ),
            (
                value!({"path":"/a","label":"Secret","record":"test","fields":[]}),
                "ask_secret takes either path and label, or record and fields",
            ),
            (value!({"label":"Secret"}), "path is required with label"),
            (value!({"path":"/a"}), "label is required with path"),
            (value!({"path":"relative","label":"Secret"}), "path must be absolute"),
            (value!({"path":"/a","label":"  "}), "label must not be empty"),
            (
                value!({"path":"/a","label":"a\nb"}),
                "label must not contain control characters",
            ),
            (value!({"fields":[]}), "record is required with fields"),
            (value!({"record":"test"}), "fields is required with record"),
            (value!({"record":"test","fields":[]}), "fields must not be empty"),
            (
                value!({"record":"test","fields":[{"type":"number","name":"Account","selector":"#account"}]}),
                "fields[0].type is invalid",
            ),
            (
                value!({"record":"../test","fields":[{"type":"email","name":"Account","selector":"#account"}]}),
                "record must be a relative Secrets Broker path",
            ),
            (
                value!({"record":"test","fields":[{"type":"password","name":"Account","selector":" "}]}),
                "fields[0].selector must not be empty",
            ),
        ] {
            let result = parse_request(&params).and_then(|request| validate_request(&request));
            assert_eq!(result.unwrap_err().message, expected, "{params:?}");
        }
        for params in [
            value!({"path":"/a","label":"Secret"}),
            value!({"record":"test","fields":[{"type":"text","name":"User","selector":"#user"},{"type":"email","name":"Email","selector":"#email"},{"type":"password","name":"Password","selector":"#pass"}]}),
        ] {
            validate_request(&parse_request(&params).unwrap()).unwrap();
        }
    }

    fn rename_secret() -> AskSecretRenameFile {
        Arc::new(|source, destination| {
            Box::pin(async move {
                std::fs::rename(encode_node_utf8(&source), encode_node_utf8(&destination)).unwrap();
                Ok(())
            })
        })
    }

    #[tokio::test]
    async fn secret_fsync_failure_prevents_rename_and_preserves_existing_file() {
        const CHILD: &str = "PI_SECRET_FSYNC_TEST_DIR";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = std::path::PathBuf::from(root);
            let dest = root.join("secret");
            std::fs::write(&dest, b"previous\n").unwrap();
            let rename: AskSecretRenameFile = Arc::new(|_, _| {
                panic!("rename called after failed fsync");
            });
            let error = write_secret_payload_atomically(&dest.to_str().unwrap().into(), b"replacement\n", rename, None)
                .await
                .unwrap_err();
            assert!(
                error.message.starts_with("EIO: i/o error, fsync '"),
                "{:?}",
                error.message
            );
            assert_eq!(std::fs::read(&dest).unwrap(), b"previous\n");
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("fsync-failure.so");
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pi-coding-agent/tests/support/bash_spill_failure.c");
        let output = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .arg(fixture)
            .arg("-ldl")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let secret_dir = root.path().join("secrets");
        std::fs::create_dir(&secret_dir).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "bundled_extensions::ask_secret::gap_ask_secret_tests::secret_fsync_failure_prevents_rename_and_preserves_existing_file", "--nocapture"])
            .env(CHILD, &secret_dir).env("LD_PRELOAD", &library)
            .env("PI_BASH_SPILL_PATH", secret_dir.join(".secret."))
            .env_remove("PI_BASH_SPILL_EXACT").env("PI_BASH_SPILL_FAIL", "fsync")
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[tokio::test]
    async fn gap_ask_secret_file_permissions_cleanup_and_failed_rename() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("private");
        let file = parent.join("secret");
        let path = JsString::from(file.to_str().unwrap());
        write_secret_payload_atomically(&path, b"first\n", rename_secret(), None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
        assert_eq!(std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let fail: AskSecretRenameFile = Arc::new(|source, destination| {
            Box::pin(async move {
                assert_eq!(std::fs::read(encode_node_utf8(&source)).unwrap(), b"second\n");
                assert_eq!(std::fs::read(encode_node_utf8(&destination)).unwrap(), b"first\n");
                Err(HandlerError::new("fixture rename failed"))
            })
        });
        let error = write_secret_payload_atomically(&path, b"second\n", fail, None)
            .await
            .unwrap_err();
        assert_eq!(error.message, "fixture rename failed");
        assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        let link = parent.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let error = write_secret_payload_atomically(&link.to_str().unwrap().into(), b"third\n", rename_secret(), None)
            .await
            .unwrap_err();
        assert_eq!(error.message, "path must not reference a symbolic link");
        let error =
            write_secret_payload_atomically(&parent.to_str().unwrap().into(), b"third\n", rename_secret(), None)
                .await
                .unwrap_err();
        assert_eq!(error.message, "path must reference a regular file or not exist");
        assert_eq!(std::fs::read(&file).unwrap(), b"first\n");
    }
}
