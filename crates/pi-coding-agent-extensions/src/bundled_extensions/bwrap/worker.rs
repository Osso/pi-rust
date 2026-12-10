//! Filesystem worker for the bwrap extension. bwrap invokes the pi executable
//! with `--internal-bwrap-fs-worker` to perform filesystem operations.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use pi_ai::request::CallbackError;
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::minimatch::{MinimatchOptions, minimatch};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::node_fs::{decode_node_path, node_file_read_error_record};
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsString, JsValue as Value, encode_node_utf8},
};

use crate::utils::child_process::node_error_code;
use crate::utils::paths::node_resolve;

const EXPECTED_GREP_READ_ERROR_CODES: [&str; 5] = ["EACCES", "EISDIR", "ENOENT", "ENOTDIR", "EPERM"];

fn is_missing_path_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

fn is_expected_grep_read_error(error: &std::io::Error) -> bool {
    EXPECTED_GREP_READ_ERROR_CODES.contains(&node_error_code(error).as_str())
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

fn truncate_line(line: &str) -> (String, bool) {
    if pi_js_compat::string::utf16_len(line) <= 500 {
        return (line.to_owned(), false);
    }
    let mut length = 0;
    let mut truncated = String::new();
    for character in line.chars() {
        length += character.len_utf16();
        if length > 500 {
            break;
        }
        truncated.push(character);
    }
    (truncated, true)
}

fn normalize_grep_lines(content: &str) -> Vec<String> {
    let mut lines: Vec<_> = content
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::to_owned)
        .collect();
    if lines.len() > 1 && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

struct GrepOptions {
    context: usize,
    glob: Option<JsString>,
    ignore_case: bool,
    limit: usize,
    literal: bool,
    pattern: JsString,
    root_is_directory: bool,
    root_path: PathBuf,
}

enum LineMatcher {
    Literal { needle: JsString, ignore_case: bool },
    Regex(JsRegex),
}

impl LineMatcher {
    fn is_match(&self, line: impl Into<JsString>) -> bool {
        let line = line.into();
        match self {
            Self::Literal { needle, ignore_case } => {
                if *ignore_case {
                    line.to_lowercase().contains(needle.to_lowercase())
                } else {
                    line.contains(needle)
                }
            }
            Self::Regex(regex) => regex.is_match(line),
        }
    }
}

fn compile_matcher(options: &GrepOptions) -> Result<LineMatcher, JsString> {
    if options.literal {
        return Ok(LineMatcher::Literal {
            needle: options.pattern.clone(),
            ignore_case: options.ignore_case,
        });
    }
    let flags = if options.ignore_case { "i" } else { "" };
    JsRegex::with_flags(&options.pattern, flags)
        .map(LineMatcher::Regex)
        .map_err(|error| error.message().clone())
}

struct GrepFileResult {
    count: usize,
    lines_truncated: bool,
    text: String,
}

fn relative_grep_path(file_path: &Path, options: &GrepOptions) -> String {
    if !options.root_is_directory {
        return file_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    file_path.strip_prefix(&options.root_path).map_or_else(
        |_| file_path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"),
        |path| path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"),
    )
}

fn collect_shown_line_indexes(line_count: usize, match_indexes: &[usize], context: usize) -> BTreeSet<usize> {
    let mut shown_indexes = BTreeSet::new();
    for match_index in match_indexes {
        let start = match_index.saturating_sub(context);
        let end = match_index.saturating_add(context).min(line_count.saturating_sub(1));
        shown_indexes.extend(start..=end);
    }
    shown_indexes
}

fn format_grep_matches(
    relative_path: &str,
    lines: &[String],
    match_indexes: &[usize],
    context: usize,
) -> (String, bool) {
    let shown_indexes = collect_shown_line_indexes(lines.len(), match_indexes, context);
    let rendered_lines: Vec<_> = shown_indexes
        .into_iter()
        .map(|current| {
            let (text, truncated) = truncate_line(lines.get(current).map_or("", String::as_str));
            let separator = if match_indexes.binary_search(&current).is_ok() {
                ":"
            } else {
                "-"
            };
            (
                format!("{relative_path}{separator}{}{separator} {text}", current + 1),
                truncated,
            )
        })
        .collect();
    let truncated_any = rendered_lines.iter().any(|(_, truncated)| *truncated);
    let text = rendered_lines
        .into_iter()
        .map(|(line, _)| line)
        .collect::<Vec<_>>()
        .join("\n");
    (text, truncated_any)
}

fn format_grep_file(
    file_path: &Path,
    lines: &[String],
    options: &GrepOptions,
    matcher: &LineMatcher,
    limit: usize,
) -> GrepFileResult {
    let relative_path = relative_grep_path(file_path, options);
    let mut match_indexes = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if match_indexes.len() >= limit {
            break;
        }
        if matcher.is_match(line) {
            match_indexes.push(index);
        }
    }
    let (text, lines_truncated) = format_grep_matches(&relative_path, lines, &match_indexes, options.context);
    GrepFileResult {
        count: match_indexes.len(),
        lines_truncated,
        text,
    }
}

fn read_grep_lines(file_path: &Path) -> Result<Option<Vec<String>>, String> {
    // readFile(filePath, "utf8")
    match std::fs::read(file_path) {
        Ok(content) => Ok(Some(normalize_grep_lines(&String::from_utf8_lossy(&content)))),
        Err(error) if is_expected_grep_read_error(&error) => Ok(None),
        Err(error) => Err(promises_read_error(file_path)(error)),
    }
}

/// Collect grep results from files in order until the match limit.
fn collect_grep_results(
    files: &[PathBuf],
    options: &GrepOptions,
    matcher: &LineMatcher,
) -> Result<(usize, bool, Vec<String>), JsString> {
    let mut match_count = 0;
    let mut lines_truncated = false;
    let mut text_parts = Vec::new();
    for file_path in files {
        if match_count >= options.limit {
            break;
        }
        if let Some(glob) = &options.glob
            && !matches_glob(relative_grep_path(file_path, options), glob)?
        {
            continue;
        }
        let Some(lines) = read_grep_lines(file_path)? else {
            continue;
        };
        let file_result = format_grep_file(file_path, &lines, options, matcher, options.limit - match_count);
        match_count += file_result.count;
        lines_truncated |= file_result.lines_truncated;
        if !file_result.text.is_empty() {
            text_parts.push(file_result.text);
        }
    }
    Ok((match_count, lines_truncated, text_parts))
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

/// Executes one worker operation; exposed for the Node-vs-Rust differential.
pub fn run_operation_json(operation: &str, payload: &Value) -> Result<Value, CallbackError> {
    let workspace = match payload_string(payload, "workspace").filter(|workspace| !workspace.is_empty()) {
        Some(workspace) => node_resolve(JsString::default(), workspace).map_err(CallbackError::from)?,
        None => {
            pi_js_compat::process_cwd::cwd().map_err(|error| CallbackError::from_error(error.message.clone(), error))?
        }
    };
    run_worker_operation(operation, payload, &PathBuf::from(encode_node_utf8(&workspace)))
}

fn run_worker_operation(operation: &str, payload: &Value, workspace: &Path) -> Result<Value, CallbackError> {
    let path_value = payload_string(payload, "path");
    let read_only_skill = payload_string(payload, "readOnlySkill");
    match operation {
        "access" => {
            resolve_workspace_path(path_value.as_ref(), workspace, false, read_only_skill.as_ref())?;
            Ok(json!({"ok": true}))
        }
        "exists" => {
            let exists = resolve_workspace_path(path_value.as_ref(), workspace, false, read_only_skill.as_ref())
                .ok()
                .is_some_and(|path| path.exists());
            Ok(json!({"exists": exists}))
        }
        "readFile" => read_worker_file(path_value.as_ref(), workspace, read_only_skill.as_ref()),
        "readRange" => read_worker_range(path_value.as_ref(), workspace, read_only_skill.as_ref(), payload),
        "writeFile" => write_worker_file(path_value.as_ref(), workspace, read_only_skill.as_ref(), payload),
        "mkdir" => {
            let path = resolve_workspace_path(path_value.as_ref(), workspace, true, read_only_skill.as_ref())?;
            std::fs::create_dir_all(&path).map_err(fs_error("mkdir", &path))?;
            Ok(json!({"ok": true}))
        }
        "stat" => {
            let path = resolve_workspace_path(path_value.as_ref(), workspace, false, read_only_skill.as_ref())?;
            let metadata = std::fs::metadata(&path).map_err(fs_error("stat", &path))?;
            Ok(json!({"isDirectory": metadata.is_dir(), "size": metadata.len()}))
        }
        "readdir" => read_worker_directory(path_value.as_ref(), workspace, read_only_skill.as_ref()),
        "find" => run_worker_find(payload, workspace, read_only_skill.as_ref()).map_err(CallbackError::from),
        "grep" => run_worker_grep(payload, workspace, path_value.as_ref(), read_only_skill.as_ref()),
        "readText" => read_worker_text(path_value.as_ref(), workspace, read_only_skill.as_ref()),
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

fn run_worker_grep(
    payload: &Value,
    workspace: &Path,
    path_value: Option<&JsString>,
    read_only_skill: Option<&JsString>,
) -> Result<Value, CallbackError> {
    let root_path = resolve_workspace_path(path_value, workspace, false, read_only_skill)?;
    let root_is_directory = std::fs::metadata(&root_path)
        .map_err(fs_error("stat", &root_path))?
        .is_dir();
    let files = grep_candidate_files(&root_path, root_is_directory, workspace)?;
    let options = grep_options(payload, root_is_directory, root_path);
    let matcher = compile_matcher(&options)
        .map_err(|message| NativeNodeError::from_constructor(NativeErrorClass::SyntaxError, message))?;
    let (count, lines_truncated, text_parts) = collect_grep_results(&files, &options, &matcher)?;
    if count == 0 {
        return Ok(json!({"text": "No matches found"}));
    }
    let mut details = pi_js_compat::js_json::JsObject::new();
    if count >= options.limit {
        details.insert("matchLimitReached".into(), json!(options.limit));
    }
    if lines_truncated {
        details.insert("linesTruncated".into(), json!(true));
    }
    let text = text_parts.join("\n");
    Ok(json!({"text": text, "details": Value::Object(details)}))
}

fn grep_candidate_files(
    root_path: &Path,
    root_is_directory: bool,
    workspace: &Path,
) -> Result<Vec<PathBuf>, CallbackError> {
    if !root_is_directory {
        reject_named_pipe(root_path)?;
        return Ok(vec![root_path.to_path_buf()]);
    }
    // Like ripgrep, skip named pipes inside a directory: reading one blocks for a peer.
    Ok(read_files_recursively(root_path, workspace)?
        .into_iter()
        .filter(|file| crate::core::tools::node_fs::named_pipe_error(file).is_none())
        .collect())
}

fn grep_options(payload: &Value, root_is_directory: bool, root_path: PathBuf) -> GrepOptions {
    let context = payload.get("context").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as usize;
    let limit = payload
        .get("limit")
        .and_then(Value::as_f64)
        .filter(|limit| *limit != 0.0)
        .map_or(100, |limit| limit.max(1.0) as usize);
    GrepOptions {
        context,
        glob: payload_string(payload, "glob").filter(|glob| !glob.is_empty()),
        ignore_case: payload.get("ignoreCase").and_then(Value::as_bool).unwrap_or(false),
        limit,
        literal: payload.get("literal").and_then(Value::as_bool).unwrap_or(false),
        pattern: payload_string(payload, "pattern").unwrap_or_default(),
        root_is_directory,
        root_path,
    }
}

/// `main()` of the worker. Returns the process exit code.
pub fn run_bwrap_fs_worker(args: &[String]) -> i32 {
    let operation = args.first().map(String::as_str).unwrap_or_default();
    let payload: Value = args.get(1).map_or_else(
        || json!({}),
        |payload| js_json::parse_lossless(payload).unwrap_or_else(|_| json!({})),
    );
    match run_operation_json(operation, &payload) {
        Ok(value) => {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(serde_json::to_string(&value).unwrap_or_default().as_bytes());
            0
        }
        Err(error) => {
            eprint!("{}", encode_node_utf8(&crate::utils::uncaught::format_uncaught(&error)));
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

    #[test]
    fn grep_lines_replace_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, b"before\xe2\x82after\xff\nkept\n").unwrap();
        assert_eq!(
            read_grep_lines(&path).unwrap(),
            Some(vec!["before\u{fffd}after\u{fffd}".into(), "kept".into()])
        );
    }

    #[test]
    fn read_text_replaces_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"before\xe2\x82after\xff end").unwrap();
        let payload = json!({"workspace": dir.path().display().to_string(), "path":"notes.txt"});
        assert_eq!(
            run_operation_json("readText", &payload).unwrap(),
            json!({"text":"before\u{fffd}after\u{fffd} end"})
        );
    }
}
