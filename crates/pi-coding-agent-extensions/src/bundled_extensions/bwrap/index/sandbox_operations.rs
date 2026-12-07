//! Read, write, edit, ls, find and grep operations backed by the sandbox worker.

use super::*;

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

async fn sandbox_path_exists(params: &SandboxParams, absolute_path: &JsString) -> std::io::Result<bool> {
    let value = run_sandbox_operation(params, "exists", path_payload(absolute_path), None)
        .await
        .map_err(crate::core::tools::node_fs::operation_error)?;
    Ok(value.get("exists").and_then(Value::as_bool).unwrap_or(false))
}

pub(super) struct SandboxLsOperations {
    pub(super) params: SandboxParams,
}

impl LsOperations for SandboxLsOperations {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(sandbox_path_exists(&self.params, absolute_path))
    }

    fn is_directory<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(async move {
            let value = run_sandbox_operation(&self.params, "stat", path_payload(absolute_path), None)
                .await
                .map_err(crate::core::tools::node_fs::operation_error)?;
            Ok(value.get("isDirectory").and_then(Value::as_bool).unwrap_or(false))
        })
    }

    fn readdir<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        Box::pin(async move {
            let value = run_sandbox_operation(&self.params, "readdir", path_payload(absolute_path), None)
                .await
                .map_err(crate::core::tools::node_fs::operation_error)?;
            Ok(value
                .get("entries")
                .and_then(Value::as_array)
                .map(|entries| entries.iter().filter_map(Value::as_string).cloned().collect())
                .unwrap_or_default())
        })
    }
}

pub(super) struct SandboxFindOperations {
    pub(super) params: SandboxParams,
}

impl FindOperations for SandboxFindOperations {
    fn exists<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(sandbox_path_exists(&self.params, absolute_path))
    }

    fn supports_glob(&self) -> bool {
        true
    }

    fn glob<'a>(
        &'a self,
        pattern: &'a JsString,
        cwd: &'a JsString,
        _ignore: &'a [JsString],
        limit: f64,
    ) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        Box::pin(async move {
            let mut payload = Map::new();
            payload.insert("cwd".into(), Value::String(cwd.into()));
            payload.insert("limit".into(), json!(limit));
            payload.insert("pattern".into(), Value::String(pattern.into()));
            let value = run_sandbox_operation(&self.params, "find", payload, None)
                .await
                .map_err(crate::core::tools::node_fs::operation_error)?;
            Ok(value
                .get("results")
                .and_then(Value::as_array)
                .map(|results| results.iter().filter_map(Value::as_string).cloned().collect())
                .unwrap_or_default())
        })
    }
}

pub(super) fn build_grep_notices(
    details: &Map,
    truncation: &crate::core::tools::truncate::TruncationResult,
) -> Vec<JsString> {
    let mut notices = Vec::new();
    if let Some(limit) = details
        .get("matchLimitReached")
        .filter(|value| value.as_f64().is_some_and(|limit| limit != 0.0))
    {
        notices.push(js_format!(
            "{} matches limit reached",
            js_json::stringify_lossless(limit)
        ));
    }
    if details.get("linesTruncated").and_then(Value::as_bool) == Some(true) {
        notices.push("long lines truncated".into());
    }
    if truncation.truncated {
        notices.push(js_format!(
            "{} limit reached",
            pi_agent_core::harness::utils::format_size(DEFAULT_MAX_BYTES as f64)
        ));
    }
    notices
}

pub(super) async fn execute_sandboxed_grep(
    params: &SandboxParams,
    input: &Value,
    signal: Option<AbortSignal>,
) -> Result<AgentToolResult, JsString> {
    let search_path = input
        .get("path")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_else(|| ".".into());
    let mut payload = Map::new();
    for key in ["context", "glob", "ignoreCase"] {
        if let Some(value) = input.get(key).filter(|value| !value.is_null()) {
            payload.insert(key.into(), value.clone());
        }
    }
    payload.insert(
        "limit".into(),
        input
            .get("limit")
            .cloned()
            .filter(|limit| !limit.is_null())
            .unwrap_or_else(|| json!(DEFAULT_GREP_LIMIT)),
    );
    if let Some(value) = input.get("literal").filter(|value| !value.is_null()) {
        payload.insert("literal".into(), value.clone());
    }
    payload.insert("path".into(), Value::String(search_path.to_owned()));
    if let Some(value) = input.get("pattern").filter(|value| !value.is_null()) {
        payload.insert("pattern".into(), value.clone());
    }
    let result = run_sandbox_operation(params, "grep", payload, signal).await?;
    let text = result
        .get("text")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let truncation = crate::core::tools::truncate::truncate_head(
        text,
        pi_agent_core::harness::utils::TruncationOptions {
            max_lines: usize::MAX as f64,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        },
    );
    let mut details = result
        .get("details")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if truncation.truncated {
        details.insert(
            "truncation".into(),
            js_json::to_value(&truncation).unwrap_or(Value::Null),
        );
    }
    let notices = build_grep_notices(&details, &truncation);
    let text = if notices.is_empty() {
        truncation.content
    } else {
        truncation.content + "\n\n[" + JsString::join(notices, ". ") + "]"
    };
    Ok(AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: (!details.is_empty()).then_some(Value::Object(details)),
        is_error: None,
        terminate: None,
    })
}
