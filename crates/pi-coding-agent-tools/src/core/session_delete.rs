//! Batch trash, unlink remaining files, and clean removed control data.
use std::process::Stdio;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, node_utf8_len, stringify_lossless};
use pi_js_compat::node_fs::exists_sync;
use serde::{Serialize, Serializer};
use tokio::io::AsyncReadExt;

use super::session_control_db::remove_deleted_sessions_control_data;
use super::tools::node_fs::node_fs_error;

mod background_jobs;
mod session_tree;

pub use session_tree::MOVED_HISTORY_PREFIX;
pub use session_tree::attachment_directory;
use session_tree::{list_descendants, remove_artifact_directories};

#[derive(Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SessionDeleteResult {
    Success {
        ok: bool,
        method: &'static str,
    },
    Failure {
        ok: bool,
        #[serde(serialize_with = "serialize_error")]
        error: JsString,
    },
}

fn failure(error: JsString) -> SessionDeleteResult {
    SessionDeleteResult::Failure { ok: false, error }
}

fn serialize_error<S: Serializer>(error: &JsString, serializer: S) -> Result<S::Ok, S::Error> {
    let json = stringify_lossless(&JsValue::String(error.clone()));
    let raw = serde_json::value::RawValue::from_string(json).map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}

/// IDs of the running background jobs that deleting the session tree at `path` stops, read from
/// the same control rows as the deletion, root session first (QA r137 F3).
pub fn list_running_background_job_ids(db: &JsString, path: &JsString) -> Result<Vec<JsString>, JsString> {
    let descendants = list_descendants(db, path)
        .map_err(|error| js_format!("Cannot read background jobs of {}: {}", path, error.message()))?;
    let mut ids = Vec::new();
    for session in std::iter::once(path).chain(&descendants) {
        ids.extend(
            background_jobs::read_running_background_jobs(db, session)?
                .into_iter()
                .map(|job| job.id),
        );
    }
    Ok(ids)
}

pub async fn delete_session_tree(path: &JsString, db: Option<&JsString>) -> SessionDeleteResult {
    let db = db.filter(|db| !db.is_empty());
    let mut deleted = Vec::new();
    let mut result = delete_tree_files(path, db, &mut deleted).await;
    if let Err(error) = remove_artifact_directories(&deleted) {
        result = failure(error);
    }
    if let Some(db) = db.filter(|_| !deleted.is_empty())
        && let Err(error) = remove_deleted_sessions_control_data(db, &deleted)
    {
        result = failure(js_format!(
            "Cannot clean metadata for {} deleted transcripts under {}: Error: {}",
            deleted.len(),
            path,
            error.message()
        ));
    }
    result
}

async fn delete_tree_files(path: &JsString, db: Option<&JsString>, deleted: &mut Vec<JsString>) -> SessionDeleteResult {
    let mut paths = match db.map(|db| list_descendants(db, path)).transpose() {
        Ok(paths) => paths.unwrap_or_default(),
        Err(error) => {
            return failure(js_format!(
                "Cannot delete session tree {}: Error: {}",
                path,
                error.message()
            ));
        }
    };
    paths.push(path.clone());
    if let Some(db) = db {
        if let Err(error) = background_jobs::stop_background_jobs(db, &paths).await {
            return failure(error);
        }
        crate::core::session_grants::revoke_session_root_before_removal(db, path);
    }
    let mut method = "trash";
    for batch in chunk_session_paths(&paths) {
        match delete_session_batch(batch, deleted).await {
            result @ SessionDeleteResult::Failure { .. } => return result,
            SessionDeleteResult::Success { method: "unlink", .. } => method = "unlink",
            _ => {}
        }
    }
    SessionDeleteResult::Success { ok: true, method }
}

/// Budgets use `Buffer.byteLength`, which counts an unpaired unit as the 3-byte U+FFFD.
fn chunk_session_paths(paths: &[JsString]) -> Vec<&[JsString]> {
    const BYTE_BUDGET: usize = 64 * 1024;
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (index, path) in paths.iter().enumerate() {
        let path_bytes = node_utf8_len(path.units()) + 1 + 8;
        if index > start && bytes + path_bytes > BYTE_BUDGET {
            chunks.push(&paths[start..index]);
            start = index;
            bytes = 0;
        }
        bytes += path_bytes;
    }
    if start < paths.len() {
        chunks.push(&paths[start..]);
    }
    chunks
}

async fn delete_session_batch(paths: &[JsString], deleted: &mut Vec<JsString>) -> SessionDeleteResult {
    let _copies = match lock_search_copies(paths).await {
        Ok(guards) => guards,
        Err(error) => return failure(error),
    };
    let trash_error = trash_session_files(paths).await;
    let (remaining, removed): (Vec<&JsString>, Vec<&JsString>) = paths.iter().partition(|path| exists_sync(path));
    deleted.extend(removed.into_iter().cloned());
    // Report trash only when trash itself succeeded; an already missing file was not trashed.
    let method = if trash_error.is_none() && remaining.is_empty() {
        "trash"
    } else {
        "unlink"
    };
    for path in remaining {
        if let Err(error) = tokio::fs::remove_file(encode_node_utf8(path)).await {
            let error = node_fs_error(&error, "unlink", path);
            return failure(match trash_error {
                Some(trash) => js_format!("{} (trash: {})", error, trash),
                None => error,
            });
        }
        deleted.push(path.clone());
    }
    SessionDeleteResult::Success { ok: true, method }
}

async fn lock_search_copies(paths: &[JsString]) -> Result<Vec<std::fs::File>, JsString> {
    let mut paths = paths.to_vec();
    paths.sort_unstable();
    paths.dedup();
    tokio::task::spawn_blocking(move || {
        let mut guards = Vec::new();
        for path in paths {
            let encoded = encode_node_utf8(&path);
            let guard = crate::core::session_history::lock_and_remove_search_copy(std::path::Path::new(&encoded))
                .map_err(|error| node_fs_error(&error, "unlink", &path))?;
            guards.extend(guard);
        }
        Ok(guards)
    })
    .await
    .map_err(|error| js_format!("Cannot remove history search copies: {}", error.to_string().as_str()))?
}

fn spawn_trash(paths: &[JsString]) -> std::io::Result<tokio::process::Child> {
    let arguments: Vec<String> = paths.iter().map(encode_node_utf8).collect();
    let result = spawn_trash_command(
        &mut tokio::process::Command::from(pi_js_compat::node_child_process::node_command("trash")),
        &arguments,
    );
    retry_trash_script(result, &arguments)
}

fn spawn_trash_command(
    command: &mut tokio::process::Command,
    arguments: &[String],
) -> std::io::Result<tokio::process::Child> {
    command
        .arg("--")
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

/// Node/libuv uses execvp: an executable text file without a shebang runs under /bin/sh.
/// Only ENOEXEC selects this path; positional arguments never become shell source.
#[cfg(unix)]
fn retry_trash_script(
    result: std::io::Result<tokio::process::Child>,
    arguments: &[String],
) -> std::io::Result<tokio::process::Child> {
    match result {
        Err(error) if error.raw_os_error() == Some(rustix::io::Errno::NOEXEC.raw_os_error()) => spawn_trash_command(
            tokio::process::Command::from(pi_js_compat::node_child_process::node_command("/bin/sh")).args([
                "-c",
                "exec trash \"$@\"",
                "trash",
            ]),
            arguments,
        ),
        other => other,
    }
}

/// Windows has no ENOEXEC script fallback: CreateProcess runs only executable images.
#[cfg(windows)]
fn retry_trash_script(
    result: std::io::Result<tokio::process::Child>,
    _arguments: &[String],
) -> std::io::Result<tokio::process::Child> {
    result
}

async fn trash_session_files(paths: &[JsString]) -> Option<JsString> {
    let child = spawn_trash(paths);
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            let diagnostic = node_fs_error(&error, "spawn", &JsString::from("trash"));
            let code = diagnostic.split(':').next().unwrap_or_default();
            return Some(js_format!("spawn trash {}", code));
        }
    };
    let stderr = child.stderr.take().expect("trash stderr is piped");
    let (status, stderr) = tokio::join!(child.wait(), read_stderr_prefix(stderr));
    match (status, stderr) {
        (Ok(status), _) if status.success() => None,
        (Ok(status), Ok(stderr)) => Some(format_trash_error(status, &stderr)),
        (Err(error), _) | (_, Err(error)) => Some(JsString::from(error.to_string())),
    }
}

async fn read_stderr_prefix(mut stderr: tokio::process::ChildStderr) -> std::io::Result<Vec<u8>> {
    // Four UTF-8 bytes per retained UTF-16 unit is sufficient for the source's 200-unit prefix.
    const PREFIX_BYTES: usize = 200 * 4;
    let mut prefix = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = stderr.read(&mut buffer).await?;
        if count == 0 {
            return Ok(prefix);
        }
        let remaining = PREFIX_BYTES.saturating_sub(prefix.len());
        prefix.extend_from_slice(&buffer[..count.min(remaining)]);
    }
}

fn format_trash_error(status: std::process::ExitStatus, stderr: &[u8]) -> JsString {
    let prefix = String::from_utf8_lossy(stderr)
        .encode_utf16()
        .take(200)
        .collect::<Vec<_>>();
    let first_line = pi_js_compat::string::trim_js_units(&prefix)
        .split(|unit| *unit == u16::from(b'\n'))
        .next()
        .unwrap_or_default();
    if first_line.is_empty() {
        JsString::from(format!("trash exited with {}", exit_status_text(status)).as_str())
    } else {
        JsString::from_utf16(first_line.to_vec())
    }
}

fn exit_status_text(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return rustix::process::Signal::from_named_raw(signal).map_or_else(
            || signal.to_string(),
            |signal| {
                let debug = format!("{signal:?}");
                let name = debug.trim_matches('"').trim_start_matches("Signal::");
                let name = match name {
                    "ABORT" => "ABRT",
                    "ALARM" => "ALRM",
                    other => other,
                };
                format!("SIG{name}")
            },
        );
    }
    status.code().map_or_else(|| "null".to_owned(), |code| code.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_session_paths_accepts_exact_byte_budget_and_splits_one_byte_over() {
        // Each path occupies 32,759 UTF-8 bytes plus 9 bytes of argument overhead.
        let ascii = format!("/{}", "a".repeat(32_758));
        let mut multibyte = format!("/{}", "é".repeat(16_379));
        let exact = [JsString::from(ascii.as_str()), JsString::from(multibyte.as_str())];
        assert_eq!(chunk_session_paths(&exact), vec![&exact[..]]);

        multibyte.push('x');
        let over = [exact[0].clone(), JsString::from(multibyte.as_str())];
        assert_eq!(chunk_session_paths(&over), vec![&over[..1], &over[1..]]);
    }

    #[tokio::test]
    async fn deleting_a_transcript_also_removes_its_history_search_copy() {
        let directory = tempfile::tempdir().unwrap();
        let transcript = directory.path().join("session.jsonl");
        let copy = directory.path().join("session.jsonl.history-search");
        std::fs::write(&transcript, "conversation\n").unwrap();
        std::fs::write(&copy, "copied conversation").unwrap();
        let path = JsString::from(transcript.to_str().unwrap());
        assert!(matches!(
            delete_session_tree(&path, None).await,
            SessionDeleteResult::Success { ok: true, .. }
        ));
        assert!(!transcript.exists());
        assert!(!copy.exists());
    }

    /// QA r145 EED F1: a transcript that is already gone is not reported as moved to trash.
    #[tokio::test]
    async fn deleting_an_already_missing_transcript_is_not_reported_as_trashed() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("gone.jsonl");
        let path = JsString::from(missing.to_str().unwrap());
        assert_eq!(
            delete_session_tree(&path, None).await,
            SessionDeleteResult::Success {
                ok: true,
                method: "unlink"
            }
        );
    }
}
