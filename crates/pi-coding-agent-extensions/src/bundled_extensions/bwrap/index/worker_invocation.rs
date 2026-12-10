//! Runs filesystem operations in the sandbox worker: builds the bwrap invocation and exchanges one JSON request and response.

use super::*;

fn worker_path() -> Result<JsString, JsString> {
    crate::core::self_restart::startup_executable_path()
        .map(|path| path.to_string_lossy().into_owned().into())
        .map_err(|error| error.to_string().into())
}

pub(super) fn build_sandbox_worker_invocation(
    params: &SandboxParams,
    operation: &str,
    payload: &Map,
) -> Result<crate::bundled_extensions::bwrap::backend::BwrapInvocation, JsString> {
    let mut worker_payload = Map::new();
    for (key, value) in payload {
        if key != "readOnlySkill" {
            worker_payload.insert(key.clone(), value.clone());
        }
    }
    worker_payload.insert("workspace".into(), Value::String(params.cwd.clone()));
    if let Some(read_only_skill) = payload.get("readOnlySkill") {
        worker_payload.insert("readOnlySkill".into(), read_only_skill.clone());
    }
    let worker = worker_path()?;
    let command = vec![
        worker.clone(),
        BWRAP_FS_WORKER_MODE.into(),
        operation.into(),
        js_json::stringify_lossless(&Value::Object(worker_payload)).into(),
    ];
    let mut extra_read_only_paths = vec![node_dirname(&worker)];
    if let Some(read_only_skill) = payload.get("readOnlySkill").and_then(Value::as_string) {
        extra_read_only_paths.push(read_only_skill.clone());
    }
    build_bwrap_invocation(&BwrapInvocationOptions {
        bwrap_command: params.bwrap_command.clone(),
        command,
        cwd: params.cwd.clone(),
        env: None,
        extra_read_only_paths: Some(extra_read_only_paths),
        home_dir: None,
        profile: params.profile,
    })
}

pub(super) async fn run_json_in_sandbox(
    params: &SandboxParams,
    operation: &str,
    payload: Map,
    signal: Option<AbortSignal>,
) -> Result<Value, JsString> {
    run_bwrap_availability_check(&params.bwrap_command)?;
    let invocation = build_sandbox_worker_invocation(params, operation, &payload)?;
    let mut command = Command::new(encode_node_utf8(&invocation.command));
    command
        .args(invocation.argv.iter().map(encode_node_utf8))
        .env_clear()
        .envs(
            invocation
                .env
                .iter()
                .map(|(key, value)| (encode_node_utf8(key), encode_node_utf8(value))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| node_spawn_error_message("spawn", &invocation.command, &error))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "sandbox stdout unavailable".to_owned())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "sandbox stderr unavailable".to_owned())?;
    let stdout_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await?;
        Ok::<_, std::io::Error>(bytes)
    });
    let stderr_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).await?;
        Ok::<_, std::io::Error>(bytes)
    });
    let signal_for_wait = signal.clone();
    let status = tokio::select! {
        status = child.wait() => status.map_err(|error| error.to_string())?,
        _ = async {
            match signal_for_wait {
                Some(signal) => { signal.wait().await; },
                None => std::future::pending::<()>().await,
            }
        } => {
            let _ = child.kill().await;
            return Err("Operation aborted".into());
        }
    };
    let stdout_bytes = join_worker_capture(stdout_task).await?;
    let stderr_bytes = join_worker_capture(stderr_task).await?;
    if signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Err("Operation aborted".into());
    }
    decode_worker_response(status, &stdout_bytes, &stderr_bytes)
}

async fn join_worker_capture(task: tokio::task::JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>, JsString> {
    task.await
        .map_err(|error| JsString::from(error.to_string()))?
        .map_err(|error| JsString::from(error.to_string()))
}

fn decode_worker_response(
    status: std::process::ExitStatus,
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
) -> Result<Value, JsString> {
    let stdout_text = JsString::from(String::from_utf8_lossy(stdout_bytes).into_owned());
    let stderr_text = JsString::from(String::from_utf8_lossy(stderr_bytes).into_owned());
    if status.code() != Some(0) {
        let trimmed = stderr_text.trim();
        return Err(if trimmed.is_empty() {
            js_format!(
                "sandbox operation failed with exit code {}",
                status.code().map_or_else(|| "null".to_owned(), |code| code.to_string())
            )
        } else {
            trimmed
        });
    }
    js_json::parse_lossless(&stdout_text).map_err(pi_js_compat::js_json::JsonParseError::into_message)
}

pub(super) fn run_sandbox_operation<'a>(
    params: &'a SandboxParams,
    operation: &'a str,
    payload: Map,
    signal: Option<AbortSignal>,
) -> BoxFuture<'a, Result<Value, JsString>> {
    Box::pin(async move { run_json_in_sandbox(params, operation, payload, signal).await })
}
