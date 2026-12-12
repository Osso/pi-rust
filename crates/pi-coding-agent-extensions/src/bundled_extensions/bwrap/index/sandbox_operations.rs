//! Read, write and edit operations, and the ls, find and grep tools, backed by the sandbox worker.

use super::*;
use crate::core::tools::path_utils::expand_path;

pub(super) fn path_payload(path: &JsString) -> Map {
    let mut payload = Map::new();
    payload.insert("path".into(), Value::String(path.into()));
    payload
}

pub(super) struct SandboxReadOperations {
    pub(super) params: SandboxParams,
    pub(super) external_skill: Option<ExternalUserSkill>,
}

impl ReadOperations for SandboxReadOperations {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async move {
            let value = run_sandbox_operation(
                &self.params,
                "readFile",
                sandbox_read_path_payload(absolute_path, self.external_skill.as_ref()),
                None,
            )
            .await
            .map_err(crate::core::tools::node_fs::operation_error)?;
            Ok(pi_js_compat::base64::buffer_from_base64(
                value
                    .get("data")
                    .and_then(Value::as_string)
                    .cloned()
                    .unwrap_or_default(),
            ))
        })
    }

    fn read_range(&self) -> Option<ReadRange<'_>> {
        Some(Box::new(move |absolute_path, start, end| {
            Box::pin(async move {
                let mut payload = Map::new();
                payload.insert("end".into(), json!(end));
                payload.insert(
                    "path".into(),
                    Value::String(path_for_registered_skill(absolute_path, self.external_skill.as_ref())),
                );
                payload.insert("start".into(), json!(start));
                if let Some(skill) = &self.external_skill {
                    payload.insert("readOnlySkill".into(), Value::String(skill.real_path.clone()));
                }
                let value = run_sandbox_operation(&self.params, "readRange", payload, None)
                    .await
                    .map_err(crate::core::tools::node_fs::operation_error)?;
                Ok(pi_js_compat::base64::buffer_from_base64(
                    value
                        .get("data")
                        .and_then(Value::as_string)
                        .cloned()
                        .unwrap_or_default(),
                ))
            })
        }))
    }

    fn stat<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Option<f64>>> {
        Box::pin(async move {
            let value = run_sandbox_operation(
                &self.params,
                "stat",
                sandbox_read_path_payload(absolute_path, self.external_skill.as_ref()),
                None,
            )
            .await
            .map_err(crate::core::tools::node_fs::operation_error)?;
            Ok(value.get("size").and_then(Value::as_f64))
        })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async move {
            run_sandbox_operation(
                &self.params,
                "access",
                sandbox_read_path_payload(absolute_path, self.external_skill.as_ref()),
                None,
            )
            .await
            .map(|_| ())
            .map_err(crate::core::tools::node_fs::operation_error)
        })
    }

    fn detect_image_mime_type<'a>(
        &'a self,
        absolute_path: &'a JsString,
    ) -> BoxFuture<'a, std::io::Result<Option<String>>> {
        Box::pin(async move { Ok(mime_type_for_path(absolute_path)) })
    }
}

pub(super) fn mime_type_for_path(path: &JsString) -> Option<String> {
    let extension = crate::utils::paths::node_extname(path).to_lowercase();
    let mime_type = if extension == ".png" {
        "image/png"
    } else if extension == ".jpg" || extension == ".jpeg" {
        "image/jpeg"
    } else if extension == ".gif" {
        "image/gif"
    } else if extension == ".webp" {
        "image/webp"
    } else {
        return None;
    };
    Some(mime_type.to_owned())
}

pub(super) struct SandboxWriteOperations {
    pub(super) params: SandboxParams,
}

impl WriteOperations for SandboxWriteOperations {
    fn write_file<'a>(
        &'a self,
        absolute_path: &'a JsString,
        content: &'a JsString,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async move {
            let mut payload = Map::new();
            payload.insert("content".into(), Value::String(content.into()));
            payload.insert("path".into(), Value::String(absolute_path.into()));
            run_sandbox_operation(&self.params, "writeFile", payload, None)
                .await
                .map(|_| ())
                .map_err(crate::core::tools::node_fs::operation_error)
        })
    }

    fn mkdir<'a>(&'a self, directory: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async move {
            run_sandbox_operation(&self.params, "mkdir", path_payload(directory), None)
                .await
                .map(|_| ())
                .map_err(crate::core::tools::node_fs::operation_error)
        })
    }
}

pub(super) struct SandboxEditOperations {
    pub(super) read: SandboxReadOperations,
    pub(super) write: SandboxWriteOperations,
}

impl EditOperations for SandboxEditOperations {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        self.read.read_file(absolute_path)
    }

    fn write_file<'a>(
        &'a self,
        absolute_path: &'a JsString,
        content: &'a JsString,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        self.write.write_file(absolute_path, content)
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        self.read.access(absolute_path)
    }
}

/// Runs `operation` (grep, ls or find) once in the sandbox worker, which applies the workspace
/// checks and then the local tool, and returns the local tool's result. Only `parameters` are
/// forwarded from the model's input.
pub(super) async fn execute_sandboxed_tool(
    params: &SandboxParams,
    operation: &str,
    parameters: &[&str],
    input: &Value,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, JsString> {
    let mut payload = Map::new();
    for key in parameters {
        if let Some(value) = input.get(key) {
            payload.insert((*key).into(), value.clone());
        }
    }
    // Expand before entering the worker: its HOME is not the session's HOME.
    if let Some(path) = payload.get("path").and_then(Value::as_string) {
        let expanded = expand_path(path).map_err(|error| error.message().clone())?;
        payload.insert("path".into(), Value::String(expanded));
    }
    let result = run_sandbox_operation(params, operation, payload, signal).await?;
    let text = result
        .get("text")
        .and_then(Value::as_string)
        .ok_or_else(|| js_format!("missing {} worker text", operation))?;
    Ok(AgentToolResult {
        details: result.get("details").cloned(),
        ..AgentToolResult::text_without_details(text.clone())
    })
}
