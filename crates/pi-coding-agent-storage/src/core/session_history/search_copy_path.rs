//! The disposable search copy follows the plain transcript's lifecycle.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

const COPY_SUFFIX: &str = ".history-search";

pub fn is_search_copy_path(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(COPY_SUFFIX.as_bytes())
}

pub(super) fn copy_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(COPY_SUFFIX);
    name.into()
}

/// Keep the returned guard until the transcript has been removed or rewritten.
pub fn lock_and_remove_search_copy(path: &Path) -> io::Result<Option<File>> {
    if path.as_os_str().as_encoded_bytes().ends_with(b".jsonl.zst") {
        return Ok(None);
    }
    let canonical = match fs::canonicalize(path) {
        Ok(path) => Some(path),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => None,
        Err(cause) => return Err(cause),
    };
    let guard = lock_source(canonical.as_deref())?;
    match fs::remove_file(copy_path(canonical.as_deref().unwrap_or(path))) {
        Ok(()) => Ok(guard),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(guard),
        Err(cause) => Err(cause),
    }
}

#[cfg(unix)]
fn lock_source(path: Option<&Path>) -> io::Result<Option<File>> {
    let Some(path) = path else { return Ok(None) };
    let file = File::open(path)?;
    file.lock()?;
    super::search_copy::require_current(path, &file)?;
    Ok(Some(file))
}

#[cfg(not(unix))]
fn lock_source(_: Option<&Path>) -> io::Result<Option<File>> {
    Ok(None)
}
