//! Filesystem helpers for `NodeExecutionEnv`: directory creation and removal, temporary directories, abort checks, file info and Node-style error mapping, and path resolution.

use super::*;

pub(super) async fn create_parent_dir(resolved: &JsString) -> Result<(), FileError> {
    let parent = resolve_absolute_path(resolved, &"..".into());
    tokio::fs::create_dir_all(encode_node_utf8(&parent))
        .await
        .map_err(|error| {
            let mut error = file_error(&error, "mkdir", &parent);
            error.path = Some(resolved.clone());
            error
        })
}

pub(super) async fn remove_path(resolved: &JsString, options: RemoveOptions) -> Result<(), FileError> {
    let metadata = match tokio::fs::symlink_metadata(encode_node_utf8(resolved)).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound && options.force.unwrap_or(false) => return Ok(()),
        Err(error) => return Err(file_error(&error, "lstat", resolved)),
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        if !options.recursive.unwrap_or(false) {
            return Err(FileError::new(
                FileErrorCode::Unknown,
                js_format!("Path is a directory: rm returned EISDIR (is a directory) {}", resolved),
                Some(resolved.to_owned()),
                None,
            ));
        }
        tokio::fs::remove_dir_all(encode_node_utf8(resolved))
            .await
            .map_err(|error| file_error(&error, "rmdir", resolved))
    } else {
        tokio::fs::remove_file(encode_node_utf8(resolved))
            .await
            .map_err(|error| file_error(&error, "unlink", resolved))
    }
}

pub(super) async fn create_temp_dir(prefix: &JsString) -> Result<JsString, FileError> {
    let base = pi_js_compat::node_os::tmpdir();
    let prefix = join_paths(&[base, prefix.clone()]);
    if prefix.contains('\0') {
        let cause = NativeNodeError::invalid_argument_value(
            "prefix",
            "must be a string, Uint8Array, or URL without null bytes",
            &prefix,
        );
        return Err(FileError::new(
            FileErrorCode::Unknown,
            cause.message.clone(),
            None,
            Some(Box::new(cause)),
        ));
    }
    for _ in 0..100 {
        let candidate = prefix.clone() + random_name_suffix();
        match tokio::fs::create_dir(encode_node_utf8(&candidate)).await {
            Ok(()) => return Ok(JsString::from(encode_node_utf8(&candidate))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                let mut error = file_error(&error, "mkdtemp", &candidate);
                error.path = None;
                return Err(error);
            }
        }
    }
    Err(FileError::new(
        FileErrorCode::Unknown,
        "Could not create a unique temporary directory",
        None,
        None,
    ))
}

fn random_name_suffix() -> String {
    let counter = TEMP_NAME_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:06x}", (nanos as u64 ^ counter) & 0xff_ffff)
}

pub(super) fn aborted_io_error(path: &JsString, reason: &AbortReason) -> FileError {
    let cause = NativeNodeError::new("AbortError", "The operation was aborted")
        .with_property("code", JsValue::String("ABORT_ERR".into()))
        .with_property("cause", reason.value());
    FileError::new(
        FileErrorCode::Aborted,
        cause.message.clone(),
        Some(path.clone()),
        Some(Box::new(cause)),
    )
}

pub(super) fn io_abort_result(abort: Option<&AbortSignal>, path: &JsString) -> Result<(), FileError> {
    if let Some(reason) = abort.and_then(AbortSignal::reason) {
        return Err(aborted_io_error(path, &reason));
    }
    Ok(())
}

pub(super) fn abort_result(abort: Option<&AbortSignal>, path: &JsString) -> Option<FileError> {
    abort
        .filter(|token| token.aborted())
        .map(|_| FileError::new(FileErrorCode::Aborted, "aborted", Some(path.to_owned()), None))
}

fn file_basename(path: &JsString) -> JsString {
    #[cfg(windows)]
    let path = path.replace("\\", "/");
    let end = path
        .units()
        .iter()
        .rposition(|unit| *unit != u16::from(b'/'))
        .map_or(0, |index| index + 1);
    path.slice(0, end).split('/').last().unwrap_or_default()
}

pub(super) fn file_info_from_metadata(path: &JsString, metadata: &std::fs::Metadata) -> Result<FileInfo, FileError> {
    let file_type = metadata.file_type();
    let kind = if file_type.is_file() {
        FileKind::File
    } else if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_symlink() {
        FileKind::Symlink
    } else {
        return Err(FileError::new(
            FileErrorCode::Invalid,
            "Unsupported file type",
            Some(path.to_owned()),
            None,
        ));
    };
    Ok(FileInfo {
        name: file_basename(path),
        path: path.to_owned(),
        kind,
        size: metadata.len() as f64,
        mtime_ms: modification_time_ms(metadata).map_err(|error| file_error(&error, "stat", path))?,
    })
}

fn modification_time_ms(metadata: &std::fs::Metadata) -> io::Result<f64> {
    let modified = metadata.modified()?;
    Ok(match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs_f64() * 1000.0,
        Err(before_epoch) => -before_epoch.duration().as_secs_f64() * 1000.0,
    })
}

pub(super) fn read_file_error(error: &io::Error, path: &JsString) -> FileError {
    let syscall = if error.kind() == io::ErrorKind::IsADirectory {
        "read"
    } else {
        "open"
    };
    file_error(error, syscall, path)
}

pub(super) fn file_error(error: &io::Error, syscall: &str, path: &JsString) -> FileError {
    if let Some(invalid) = pi_js_compat::node_fs::node_path_argument_error(path) {
        let cause = NativeNodeError::from(invalid);
        return FileError::new(
            FileErrorCode::Unknown,
            cause.message.clone(),
            Some(path.clone()),
            Some(Box::new(cause)),
        );
    }
    let record = if syscall == "read" {
        pi_js_compat::node_fs::node_read_error_record(error, path, pi_js_compat::node_fs::NodeReadApi::PromisesReadFile)
    } else {
        pi_js_compat::node_fs::node_fs_error_record(error, syscall, path)
    };
    let code = match record.code.as_str() {
        "ABORT_ERR" => FileErrorCode::Aborted,
        "ENOENT" => FileErrorCode::NotFound,
        "EACCES" | "EPERM" => FileErrorCode::PermissionDenied,
        "ENOTDIR" => FileErrorCode::NotDirectory,
        "EISDIR" => FileErrorCode::IsDirectory,
        "EINVAL" => FileErrorCode::Invalid,
        _ => FileErrorCode::Unknown,
    };
    let cause = NativeNodeError::from(record);
    FileError::new(code, cause.message.clone(), Some(path.clone()), Some(Box::new(cause)))
}

pub(super) async fn read_sorted_directory(path: &JsString) -> Result<Vec<tokio::fs::DirEntry>, FileError> {
    let mut directory = tokio::fs::read_dir(encode_node_utf8(path))
        .await
        .map_err(|error| file_error(&error, "scandir", path))?;
    let mut entries = Vec::new();
    while let Some(entry) = directory
        .next_entry()
        .await
        .map_err(|error| file_error(&error, "scandir", path))?
    {
        entries.push(entry);
    }
    // Node's libuv scandir orders native names before decoding and lstat.
    entries.sort_by_key(tokio::fs::DirEntry::file_name);
    Ok(entries)
}

pub(super) fn resolve_path(cwd: &JsString, path: &JsString) -> Result<JsString, NodeRejection> {
    if path.starts_with('/') {
        return Ok(path.clone());
    }
    let base = if cwd.starts_with('/') {
        cwd.clone()
    } else {
        let current = pi_js_compat::process_cwd::cwd().map_err(|error| NodeRejection { error })?;
        current + "/" + cwd
    };
    Ok(resolve_absolute_path(&base, path))
}

fn resolve_absolute_path(base: &JsString, path: &JsString) -> JsString {
    let normalized = node_normalize(&(base.clone() + "/" + path));
    if normalized != "/" {
        normalized.strip_suffix("/").unwrap_or(normalized)
    } else {
        normalized
    }
}

pub(super) fn join_paths(parts: &[JsString]) -> JsString {
    let joined = JsString::join(parts.iter().filter(|part| !part.is_empty()), "/");
    if joined.is_empty() {
        ".".into()
    } else {
        node_normalize(&joined)
    }
}

fn node_normalize(path: &JsString) -> JsString {
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut components: Vec<JsString> = Vec::new();
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component != ".." {
            components.push(component);
        } else if components.last().is_some_and(|last| last != "..") {
            components.pop();
        } else if !absolute {
            components.push("..".into());
        }
    }
    let joined = JsString::join(components, "/");
    let joined = if trailing && !joined.is_empty() {
        joined + "/"
    } else {
        joined
    };
    if absolute {
        JsString::from("/") + joined
    } else if joined.is_empty() {
        ".".into()
    } else {
        joined
    }
}
