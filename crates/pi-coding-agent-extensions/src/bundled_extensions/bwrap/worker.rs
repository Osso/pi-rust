//! Filesystem worker for the bwrap extension. bwrap invokes the pi executable
//! with `--internal-bwrap-fs-worker` to perform filesystem operations.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use pi_ai::request::CallbackError;
use pi_ai::types::TextOrImageContent;
use pi_js_compat::minimatch::{MinimatchOptions, minimatch};
use pi_js_compat::node_fs::{decode_node_path, node_file_read_error_record};
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsString, JsValue as Value, encode_node_utf8},
};

use crate::core::tools::grep::grep_at_path;
use crate::utils::paths::node_resolve;

fn is_missing_path_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

fn is_inside_workspace(candidate: &Path, workspace: &Path) -> bool {
    let Ok(relative) = candidate.strip_prefix(workspace) else {
        return false;
    };
    if relative.as_os_str().is_empty() {
        return true;
    }
    !relative
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

fn is_designated_skill_file(path: &Path, read_only_skill: Option<&JsString>) -> bool {
    let Some(read_only_skill) = read_only_skill else {
        return false;
    };
    let skill_path = encode_node_utf8(read_only_skill);
    Path::new(&skill_path) == path
}

fn reject_named_pipe(path: &Path) -> Result<(), String> {
    match crate::core::tools::node_fs::named_pipe_error(path) {
        Some(message) => Err(message.to_utf8_lossy()),
        None => Ok(()),
    }
}

/// Node `fs.promises` error message for `syscall` on `path`, as reported by the worker.
fn fs_error<'a>(syscall: &'static str, path: &'a Path) -> impl FnOnce(std::io::Error) -> String + 'a {
    move |error| {
        pi_js_compat::node_fs::node_fs_error(
            &error,
            syscall,
            &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
        )
        .to_utf8_lossy()
    }
}

/// Node `fs.promises.readFile` error text (directory reads keep the path).
fn promises_read_error(path: &Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |error| {
        pi_js_compat::node_fs::node_promises_read_error(
            &error,
            &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
        )
        .to_utf8_lossy()
    }
}

/// Follows a chain of symlinks whose final target does not exist yet, so a write through a
/// dangling link is checked against where it would land rather than where the link sits.
fn follow_dangling_symlinks(path: &Path) -> Result<PathBuf, String> {
    const MAX_LINKS: usize = 40;
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = std::fs::read_link(&current).map_err(fs_error("readlink", &current))?;
                current = match current.parent() {
                    Some(parent) if link.is_relative() => parent.join(link),
                    _ => link,
                };
            }
            _ => return Ok(current),
        }
    }
    Err(format!(
        "ELOOP: too many symbolic links encountered, realpath '{}'",
        path.display()
    ))
}

fn read_nearest_existing_real_path(target: &Path) -> Result<PathBuf, String> {
    let mut current = target.parent().unwrap_or(target).to_path_buf();
    while current.parent().is_some() {
        match std::fs::canonicalize(&current) {
            Ok(real) => return Ok(real),
            Err(error) if is_missing_path_error(&error) => {
                let Some(parent) = current.parent() else {
                    break;
                };
                current = parent.to_path_buf();
            }
            Err(error) => return Err(fs_error("realpath", &current)(error)),
        }
    }
    std::fs::canonicalize(&current).map_err(fs_error("realpath", &current))
}

fn resolve_workspace_path(
    value: Option<&JsString>,
    workspace: &Path,
    allow_missing: bool,
    read_only_skill: Option<&JsString>,
) -> Result<PathBuf, String> {
    let resolved = match value.filter(|value| !value.is_empty()) {
        Some(value) => {
            let base = decode_node_path(workspace.as_os_str());
            let path = node_resolve(base, value).map_err(|error| error.to_string())?;
            PathBuf::from(encode_node_utf8(&path))
        }
        None => workspace.to_path_buf(),
    };
    let display = value.map(encode_node_utf8).unwrap_or_default();
    if is_designated_skill_file(&resolved, read_only_skill) {
        let metadata = std::fs::symlink_metadata(&resolved).map_err(fs_error("lstat", &resolved))?;
        if metadata.is_file() {
            return Ok(resolved);
        }
    }
    if !is_inside_workspace(&resolved, workspace) {
        return Err(format!("sandbox path escapes workspace: {display}"));
    }
    let real_workspace = std::fs::canonicalize(workspace).map_err(fs_error("realpath", workspace))?;
    match std::fs::canonicalize(&resolved) {
        Ok(real_target) => {
            if is_inside_workspace(&real_target, &real_workspace) {
                Ok(resolved)
            } else {
                Err(format!("sandbox path symlink escapes workspace: {display}"))
            }
        }
        Err(error) => {
            if !allow_missing || !is_missing_path_error(&error) {
                return Err(fs_error("realpath", &resolved)(error));
            }
            resolve_missing_workspace_path(resolved, &real_workspace, &display)
        }
    }
}

fn resolve_missing_workspace_path(resolved: PathBuf, real_workspace: &Path, display: &str) -> Result<PathBuf, String> {
    let target = follow_dangling_symlinks(&resolved)?;
    let real_parent = read_nearest_existing_real_path(&target)?;
    if !is_inside_workspace(&real_parent, real_workspace) {
        let kind = if target == resolved { "parent" } else { "symlink" };
        return Err(format!("sandbox path {kind} escapes workspace: {display}"));
    }
    Ok(resolved)
}

fn symlink_stays_in_workspace(link_path: &Path, workspace: &Path) -> bool {
    let Ok(real_link_path) = std::fs::canonicalize(link_path) else {
        return false;
    };
    let Ok(real_workspace) = std::fs::canonicalize(workspace) else {
        return false;
    };
    is_inside_workspace(&real_link_path, &real_workspace)
}

fn read_visible_entries(root: &Path) -> Result<Vec<(PathBuf, std::fs::FileType)>, String> {
    let entries = std::fs::read_dir(root).map_err(fs_error("scandir", root))?;
    let mut visible = entries
        .map(|entry| -> Result<Option<(PathBuf, std::fs::FileType)>, String> {
            let entry = entry.map_err(fs_error("scandir", root))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".git" || name == "node_modules" {
                return Ok(None);
            }
            let file_type = entry.file_type().map_err(fs_error("scandir", root))?;
            Ok(Some((entry.path(), file_type)))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    visible.sort_by(|(left, _), (right, _)| left.cmp(right));
    Ok(visible)
}

fn read_files_recursively(root: &Path, workspace: &Path) -> Result<Vec<PathBuf>, String> {
    let files = read_visible_entries(root)?
        .into_iter()
        .map(|(path, file_type)| {
            if file_type.is_symlink() {
                return Ok(if symlink_stays_in_workspace(&path, workspace) {
                    vec![path]
                } else {
                    Vec::new()
                });
            }
            if file_type.is_dir() {
                return read_files_recursively(&path, workspace);
            }
            Ok(vec![path])
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(files.into_iter().flatten().collect())
}

fn matches_glob(file_path: impl Into<JsString>, pattern: &JsString) -> Result<bool, JsString> {
    if pattern.len() > 64 * 1024 {
        return Err(JsString::from("TypeError: pattern is too long"));
    }
    // Node's POSIX glob matcher treats backslashes in the pattern as separators,
    // not backslashes in the path.
    let normalized = file_path.into();
    let base = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .last()
        .unwrap_or_default();
    let pattern = pattern.replace("\\", "/");
    let options = MinimatchOptions {
        nonegate: true,
        nocomment: true,
        nocase_magic_only: true,
        optimization_level: 2,
        ..Default::default()
    };
    Ok(minimatch(&normalized, &pattern, &options) || minimatch(&base, &pattern, &options))
}

fn payload_string(payload: &Value, key: &str) -> Option<JsString> {
    payload.get(key).and_then(Value::as_string).cloned()
}

fn payload_usize(payload: &Value, key: &str) -> Option<usize> {
    payload
        .get(key)
        .and_then(Value::as_f64)
        .map(|value| value.max(0.0) as usize)
}

fn read_file_range(path: &Path, start: usize, length: usize) -> Result<Vec<u8>, JsString> {
    let file = File::open(path).map_err(fs_error("open", path))?;
    let mut content = vec![0; length];
    if length != 0 {
        let bytes_read = file
            .read_at(&mut content, start as u64)
            .map_err(|error| node_file_read_error_record(&error).message)?;
        content.truncate(bytes_read);
    }
    Ok(content)
}

/// Executes one worker operation.
pub async fn run_operation_json(operation: &str, payload: &Value) -> Result<Value, CallbackError> {
    let workspace = match payload_string(payload, "workspace").filter(|workspace| !workspace.is_empty()) {
        Some(workspace) => node_resolve(JsString::default(), workspace).map_err(CallbackError::from)?,
        None => {
            pi_js_compat::process_cwd::cwd().map_err(|error| CallbackError::from_error(error.message.clone(), error))?
        }
    };
    run_worker_operation(operation, payload, &PathBuf::from(encode_node_utf8(&workspace))).await
}

async fn run_worker_operation(operation: &str, payload: &Value, workspace: &Path) -> Result<Value, CallbackError> {
    let path_value = payload.get("path").and_then(Value::as_string);
    let read_only_skill = payload.get("readOnlySkill").and_then(Value::as_string);
    let resolve = |allow_missing| resolve_workspace_path(path_value, workspace, allow_missing, read_only_skill);
    match operation {
        "access" => {
            resolve(false)?;
            Ok(json!({"ok": true}))
        }
        "exists" => Ok(json!({"exists": resolve(false).is_ok_and(|path| path.exists())})),
        "readFile" => read_worker_file(path_value, workspace, read_only_skill),
        "readRange" => read_worker_range(path_value, workspace, read_only_skill, payload),
        "writeFile" => write_worker_file(path_value, workspace, read_only_skill, payload),
        "mkdir" => {
            let path = resolve(true)?;
            std::fs::create_dir_all(&path).map_err(fs_error("mkdir", &path))?;
            Ok(json!({"ok": true}))
        }
        "stat" => {
            let path = resolve(false)?;
            let metadata = std::fs::metadata(&path).map_err(fs_error("stat", &path))?;
            Ok(json!({"isDirectory": metadata.is_dir(), "size": metadata.len()}))
        }
        "readdir" => read_worker_directory(path_value, workspace, read_only_skill),
        "find" => run_worker_find(payload, workspace, read_only_skill).map_err(CallbackError::from),
        "grep" => run_worker_grep(payload, workspace, &resolve(false)?).await,
        "readText" => read_worker_text(path_value, workspace, read_only_skill),
        other => Err(format!("unknown op: {other}").into()),
    }
}

fn read_worker_file(
    path_value: Option<&JsString>,
    workspace: &Path,
    read_only_skill: Option<&JsString>,
) -> Result<Value, CallbackError> {
    let path = resolve_workspace_path(path_value, workspace, false, read_only_skill)?;
    reject_named_pipe(&path)?;
    let content = std::fs::read(&path).map_err(promises_read_error(&path))?;
    Ok(json!({"data": pi_js_compat::base64::buffer_to_base64(&content)}))
}

fn read_worker_range(
    path_value: Option<&JsString>,
    workspace: &Path,
    read_only_skill: Option<&JsString>,
    payload: &Value,
) -> Result<Value, CallbackError> {
    let path = resolve_workspace_path(path_value, workspace, false, read_only_skill)?;
    reject_named_pipe(&path)?;
    let start = payload_usize(payload, "start").unwrap_or(0);
    let end = payload_usize(payload, "end").unwrap_or(0);
    let content = read_file_range(&path, start, end.saturating_sub(start))?;
    Ok(json!({"data": pi_js_compat::base64::buffer_to_base64(&content)}))
}

fn write_worker_file(
    path_value: Option<&JsString>,
    workspace: &Path,
    read_only_skill: Option<&JsString>,
    payload: &Value,
) -> Result<Value, CallbackError> {
    let path = resolve_workspace_path(path_value, workspace, true, read_only_skill)?;
    reject_named_pipe(&path)?;
    let content = payload_string(payload, "content").unwrap_or_default();
    std::fs::write(&path, encode_node_utf8(&content)).map_err(fs_error("open", &path))?;
    Ok(json!({"ok": true}))
}

fn read_worker_directory(
    path_value: Option<&JsString>,
    workspace: &Path,
    read_only_skill: Option<&JsString>,
) -> Result<Value, CallbackError> {
    let path = resolve_workspace_path(path_value, workspace, false, read_only_skill)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(fs_error("scandir", &path))? {
        entries.push(
            entry
                .map_err(fs_error("scandir", &path))?
                .file_name()
                .to_string_lossy()
                .into_owned(),
        );
    }
    entries.sort();
    Ok(json!({"entries": entries}))
}

fn read_worker_text(
    path_value: Option<&JsString>,
    workspace: &Path,
    read_only_skill: Option<&JsString>,
) -> Result<Value, CallbackError> {
    let path = resolve_workspace_path(path_value, workspace, false, read_only_skill)?;
    reject_named_pipe(&path)?;
    // readFile(filePath, "utf8")
    let bytes = std::fs::read(&path).map_err(promises_read_error(&path))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(json!({"text": text.as_ref()}))
}

fn run_worker_find(payload: &Value, workspace: &Path, read_only_skill: Option<&JsString>) -> Result<Value, JsString> {
    let cwd = resolve_workspace_path(
        payload_string(payload, "cwd").as_ref(),
        workspace,
        false,
        read_only_skill,
    )?;
    let pattern = payload_string(payload, "pattern").unwrap_or_default();
    let limit = payload_usize(payload, "limit");
    let mut results = Vec::new();
    for file_path in read_files_recursively(&cwd, workspace)? {
        let relative = file_path.strip_prefix(&cwd).map_or_else(
            |_| file_path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"),
            |path| path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"),
        );
        if matches_glob(&relative, &pattern)? {
            results.push(relative);
        }
    }
    if let Some(limit) = limit {
        results.truncate(limit);
    }
    Ok(json!({"results": results}))
}

async fn run_worker_grep(payload: &Value, workspace: &Path, root: &Path) -> Result<Value, CallbackError> {
    let cwd = decode_node_path(workspace.as_os_str());
    let result = grep_at_path(&cwd, decode_node_path(root.as_os_str()), payload)
        .await
        .map_err(|error| CallbackError::new(error.message))?;
    let [TextOrImageContent::Text(text)] = result.content.as_slice() else {
        return Err("expected one grep text result".into());
    };
    Ok(match result.details {
        Some(details) => json!({"text": text.text, "details": details}),
        None => json!({"text": text.text}),
    })
}

/// `main()` of the worker. Returns the process exit code.
pub async fn run_bwrap_fs_worker(args: &[String]) -> i32 {
    let operation = args.first().map(String::as_str).unwrap_or_default();
    let payload: Value = args.get(1).map_or_else(
        || json!({}),
        |payload| js_json::parse_lossless(payload).unwrap_or_else(|_| json!({})),
    );
    match run_operation_json(operation, &payload).await {
        Ok(value) => {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(serde_json::to_string(&value).unwrap_or_default().as_bytes());
            0
        }
        Err(error) => {
            let message = if operation == "grep" {
                error.message
            } else {
                crate::utils::uncaught::format_uncaught(&error)
            };
            eprint!("{}", encode_node_utf8(&message));
            1
        }
    }
}

#[cfg(test)]
#[path = "worker_matching_tests.rs"]
mod matching_tests;

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[tokio::test]
    async fn read_text_replaces_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"before\xe2\x82after\xff end").unwrap();
        let payload = json!({"workspace": dir.path().display().to_string(), "path":"notes.txt"});
        assert_eq!(
            run_operation_json("readText", &payload).await.unwrap(),
            json!({"text":"before\u{fffd}after\u{fffd} end"})
        );
    }
}
