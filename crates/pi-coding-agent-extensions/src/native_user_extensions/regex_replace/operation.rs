//! Serialized planning and file-queue-protected apply.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, JsValue};
use regex_replace_mcp::{ReplaceLimits, ReplaceRequest, ReplaceResult, replace};

use crate::core::extensions::{BoxFuture, HandlerError};
use crate::core::tools::file_mutation_queue::with_file_mutation_queue;

static OPERATION_MUTEX: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

pub(super) async fn run_regex_replace(
    params: &JsValue,
    cwd: JsString,
    signal: Option<AbortSignal>,
) -> Result<ReplaceResult, HandlerError> {
    let _operation = OPERATION_MUTEX.lock().await;
    let mut request = build_plan_request(params, &cwd)?;
    let plan = run_plan(request.clone(), signal.unwrap_or_default()).await?;
    if params.get("dryRun").and_then(JsValue::as_bool).unwrap_or(false) {
        return Ok(plan);
    }
    let targets = sorted_targets(&plan);
    if targets.is_empty() {
        return Err(HandlerError::new("apply requests require at least one target"));
    }
    request.dry_run = false;
    request.expected_plan_hash = Some(plan.plan_hash);
    request.target_files = Some(targets.iter().map(PathBuf::from).collect());
    let queue_paths: Vec<JsString> = targets.into_iter().map(JsString::from).collect();
    apply_with_file_queues(request, &queue_paths).await
}

fn build_plan_request(params: &JsValue, cwd: &JsString) -> Result<ReplaceRequest, HandlerError> {
    let files = read_string(params, "files")?;
    let expected_matches = read_usize(params, "expectedMatches", None)?;
    if expected_matches == 0 {
        return Err(HandlerError::new("expectedMatches must be greater than zero"));
    }
    let defaults = ReplaceLimits::default();
    Ok(ReplaceRequest {
        cwd: PathBuf::from(cwd.to_utf8().map_err(|error| HandlerError::new(error.to_string()))?),
        files: files.strip_prefix('@').unwrap_or(&files).to_owned(),
        pattern: read_string(params, "pattern")?,
        replacement: read_string(params, "replacement")?,
        dry_run: true,
        expected_matches: Some(expected_matches),
        expected_plan_hash: None,
        target_files: None,
        limits: ReplaceLimits {
            max_files: read_usize(params, "maxFiles", Some(defaults.max_files))?,
            max_total_bytes: read_u64(params, "maxTotalBytes", Some(defaults.max_total_bytes))?,
            max_matches: read_usize(params, "maxMatches", Some(defaults.max_matches))?,
        },
    })
}

fn read_string(params: &JsValue, key: &str) -> Result<String, HandlerError> {
    let text = params[key]
        .as_string()
        .ok_or_else(|| HandlerError::new(format!("{key} must be a string")))?;
    text.to_utf8()
        .map_err(|error| HandlerError::new(format!("{key}: {error}")))
}

fn read_usize(params: &JsValue, key: &str, default: Option<usize>) -> Result<usize, HandlerError> {
    let value = read_u64(params, key, default.map(|value| value as u64))?;
    usize::try_from(value).map_err(|_| HandlerError::new(format!("{key} is out of range")))
}

fn read_u64(params: &JsValue, key: &str, default: Option<u64>) -> Result<u64, HandlerError> {
    let value = &params[key];
    if value.is_null()
        && let Some(default) = default
    {
        return Ok(default);
    }
    value
        .as_u64()
        .ok_or_else(|| HandlerError::new(format!("{key} must be a nonnegative integer")))
}

fn sorted_targets(plan: &ReplaceResult) -> Vec<String> {
    // Sort in JavaScript UTF-16 order, not Rust UTF-8 byte order.
    let mut targets: Vec<String> = plan.changes.iter().map(|change| change.absolute_path.clone()).collect();
    targets.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    targets.dedup();
    targets
}

fn execute_replacement(request: ReplaceRequest) -> Result<ReplaceResult, HandlerError> {
    // Match the old CLI's complete, trimmed anyhow error chain.
    replace(request).map_err(|error| HandlerError::new(format!("{error:#}").trim()))
}

async fn run_plan(request: ReplaceRequest, signal: AbortSignal) -> Result<ReplaceResult, HandlerError> {
    if signal.aborted() {
        return Err(HandlerError::new("Regex replacement cancelled during planning"));
    }
    let mut worker = tokio::task::spawn_blocking(move || execute_replacement(request));
    tokio::select! {
        biased;
        _ = signal.wait() => {
            worker.abort();
            Err(HandlerError::new("Regex replacement cancelled during planning"))
        }
        result = &mut worker => result.map_err(|error| HandlerError::new(error.to_string()))?,
    }
}

fn apply_with_file_queues(
    request: ReplaceRequest,
    targets: &[JsString],
) -> BoxFuture<'_, Result<ReplaceResult, HandlerError>> {
    Box::pin(async move {
        let Some((first, rest)) = targets.split_first() else {
            return run_apply(request).await;
        };
        with_file_mutation_queue(first, || apply_with_file_queues(request, rest))
            .await
            .map_err(|error| HandlerError::new(error.to_string()))?
    })
}

async fn run_apply(request: ReplaceRequest) -> Result<ReplaceResult, HandlerError> {
    let scope = ApplyScope::default();
    let cancelled = scope.cancelled.clone();
    tokio::task::spawn_blocking(move || {
        let cancelled = cancelled.lock().unwrap_or_else(PoisonError::into_inner);
        if *cancelled {
            return Err(HandlerError::new("Regex replacement cancelled before apply"));
        }
        let result = execute_replacement(request);
        drop(cancelled);
        result
    })
    .await
    .map_err(|error| HandlerError::new(error.to_string()))?
}

/// Dropping the caller prevents a queued worker from writing or waits for an active worker to
/// finish. The write scope must end before the enclosing file queues are released.
#[derive(Default)]
struct ApplyScope {
    cancelled: Arc<Mutex<bool>>,
}

impl Drop for ApplyScope {
    fn drop(&mut self) {
        *self.cancelled.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn dropping_queued_apply_never_writes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("target.txt");
        fs::write(&path, "old\n").unwrap();
        let params = js_json!({"files":"target.txt", "pattern":"old", "replacement":"new", "expectedMatches":1});
        let cwd = JsString::from(directory.path().to_str().unwrap());
        let mut request = build_plan_request(&params, &cwd).unwrap();
        let plan = replace(request.clone()).unwrap();
        request.dry_run = false;
        request.expected_plan_hash = Some(plan.plan_hash);
        request.target_files = Some(vec![path.clone()]);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, blocked) = mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(10)).unwrap();
            });
            ready.await.unwrap();
            let mut apply = Box::pin(run_apply(request));
            assert!(futures_util::poll!(&mut apply).is_pending());
            drop(apply);
            assert_eq!(fs::read(&path).unwrap(), b"old\n");
            release.send(()).unwrap();
            blocker.await.unwrap();
            // Drain the scheduled apply on the only blocking thread before checking bytes.
            tokio::task::spawn_blocking(|| {}).await.unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"old\n");
        });
    }
}
