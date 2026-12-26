//! Durable artifact IO: JSON hashing, atomic JSON writes with fsync, append-only JSON-lines records and offset reads.

use super::*;

/// `hashJson`.
pub fn hash_json(value: &pi_js_compat::js_json::JsValue) -> String {
    let serialized = pi_js_compat::js_json::stringify_lossless(value);
    crate::core::detached_job_runner::sha256_hex(serialized.as_bytes())
}

/// `fsyncDirectory`.
pub fn fsync_directory(path: &JsString) -> Result<(), DetachedBashRunnerError> {
    fsync_artifact_path(path)
}

pub(super) fn write_atomic_json(path: &JsString, value: &JsValue) -> Result<(), DetachedBashRunnerError> {
    let temporary_path = js_format!("{}.tmp", path);
    write_temporary_json(&temporary_path, value)?;
    fsync_artifact_path(&temporary_path)?;
    std::fs::rename(encode_node_utf8(&temporary_path), encode_node_utf8(path)).map_err(|error| {
        DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_dest_error(
            &error,
            "rename",
            &temporary_path,
            path,
        ))
    })?;
    fsync_directory(&node_dirname(path))
}

fn validate_artifact_path(path: &JsString) -> Result<(), DetachedBashRunnerError> {
    match pi_js_compat::node_fs::node_path_argument_error(path) {
        Some(error) => Err(DetachedBashRunnerError::new(error.message)),
        None => Ok(()),
    }
}

fn write_temporary_json(path: &JsString, value: &JsValue) -> Result<(), DetachedBashRunnerError> {
    validate_artifact_path(path)?;
    let mut file = private_file_options()
        .create(true)
        .write(true)
        .truncate(true)
        .open(encode_node_utf8(path))
        .map_err(|error| DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(&error, "open", path)))?;
    let line = format!("{}\n", js_json::stringify_lossless(value));
    let written = file.write_all(line.as_bytes()).map_err(|error| {
        DetachedBashRunnerError::new(pi_js_compat::node_fs::node_file_write_error_record(&error).message)
    });
    // writeFileSync closes in finally: close errors override failed writes.
    close_artifact_descriptor(file)?;
    written
}

fn fsync_artifact_path(path: &JsString) -> Result<(), DetachedBashRunnerError> {
    validate_artifact_path(path)?;
    let file = std::fs::File::open(encode_node_utf8(path))
        .map_err(|error| DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(&error, "open", path)))?;
    let synced = file.sync_all().map_err(|error| {
        DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(
            &error,
            "fsync",
            &JsString::default(),
        ))
    });
    // Source fsyncFile/fsyncDirectory both close in finally after fsync.
    close_artifact_descriptor(file)?;
    synced
}

/// Windows handles close in `Drop`, which does not report close errors.
#[cfg(windows)]
fn close_artifact_descriptor(file: std::fs::File) -> Result<(), DetachedBashRunnerError> {
    drop(file);
    Ok(())
}

#[cfg(unix)]
fn close_artifact_descriptor(file: std::fs::File) -> Result<(), DetachedBashRunnerError> {
    nix::unistd::close(file).map_err(|error| {
        DetachedBashRunnerError::new(pi_js_compat::node_fs::node_fs_error(
            &std::io::Error::from(error),
            "close",
            &JsString::default(),
        ))
    })
}

/// Appends one JSON line (`appendArtifactRecord`).
pub fn append_artifact_record(path: &JsString, record: &pi_js_compat::js_json::JsValue) -> Result<(), std::io::Error> {
    write_record_line(private_file_options().create(true).append(true), path, record)
}

/// Appends one JSON line, or does nothing when the file no longer exists.
pub fn append_record_to_existing_artifact(path: &JsString, record: &JsValue) -> Result<(), std::io::Error> {
    match write_record_line(private_file_options().append(true), path, record) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        written => written,
    }
}

fn write_record_line(options: &std::fs::OpenOptions, path: &JsString, record: &JsValue) -> Result<(), std::io::Error> {
    let mut file = options.open(encode_node_utf8(path))?;
    let line = format!("{}\n", js_json::stringify_lossless(record));
    file.write_all(line.as_bytes())
}

/// One `readJsonLines` chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonLinesChunk {
    pub offset: u64,
    pub values: Vec<pi_js_compat::js_json::JsValue>,
}

/// Reads newline-delimited JSON records after `offset` (`readJsonLines`).
pub fn read_json_lines(path: &JsString, offset: u64) -> Result<JsonLinesChunk, std::io::Error> {
    if !exists_sync(path) {
        return Ok(JsonLinesChunk {
            offset,
            values: Vec::new(),
        });
    }
    let data = std::fs::read(encode_node_utf8(path))?;
    if data.len() as u64 <= offset {
        return Ok(JsonLinesChunk {
            offset,
            values: Vec::new(),
        });
    }
    let text = String::from_utf8_lossy(&data[offset as usize..]);
    let mut values = Vec::new();
    for line in text.split('\n').filter(|line| !line.is_empty()) {
        values.push(pi_js_compat::js_json::parse_lossless(line).map_err(|error| {
            std::io::Error::other(crate::core::extensions::types::HandlerError::new(error.into_message()))
        })?);
    }
    Ok(JsonLinesChunk {
        offset: data.len() as u64,
        values,
    })
}
