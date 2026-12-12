//! Crash-safe replacement of small config files (`auth.json`, `settings.json`).
//!
//! The new content goes to a temp file beside the real file and is renamed over it, so a
//! reader or a process killed mid-save sees either the complete old or the complete new file.
//! There is no fsync: saves stay as fast as the in-place writes they replace, so lock hold
//! times do not grow; power-loss durability is out of scope.

#[cfg(windows)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Linux `MAXSYMLINKS`.
const MAX_SYMLINK_HOPS: usize = 40;
#[cfg(unix)]
const DEFAULT_CREATE_MODE: u32 = 0o666;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replaces the file at `path` with `content`.
///
/// Temp files that killed writers left beside the target are removed. A symlinked `path` keeps its link and the link target is replaced. `mode` forces
/// the final permissions; `None` keeps the existing file's permissions (or the umask default for
/// a new file). A file the caller may not write still fails with the `open` error it gave before.
pub fn replace_file_atomically(path: &Path, content: &[u8], mode: Option<u32>) -> io::Result<()> {
    let target = resolve_symlink_target(path)?;
    #[cfg(unix)]
    remove_abandoned_temps(&target)?;
    let existing_mode = match fs::metadata(&target) {
        Ok(metadata) => {
            OpenOptions::new().write(true).open(&target)?;
            existing_mode(&metadata)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let temp = temp_path_beside(&target);
    let result = write_and_rename(&temp, &target, content, mode.or(existing_mode));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn existing_mode(metadata: &fs::Metadata) -> Option<u32> {
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(windows)]
fn existing_mode(_: &fs::Metadata) -> Option<u32> {
    None
}

#[cfg(windows)]
fn write_and_rename(temp: &Path, target: &Path, content: &[u8], _mode: Option<u32>) -> io::Result<()> {
    let mut file = File::create_new(temp)?;
    file.write_all(content)?;
    drop(file);
    fs::rename(temp, target)
}

#[cfg(unix)]
fn write_and_rename(temp: &Path, target: &Path, content: &[u8], mode: Option<u32>) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode.unwrap_or(DEFAULT_CREATE_MODE))
        .open(temp)?;
    if let Some(mode) = mode {
        fs::set_permissions(temp, fs::Permissions::from_mode(mode))?;
    }
    file.write_all(content)?;
    fs::rename(temp, target)
}

fn temp_prefix(target: &Path) -> String {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    format!(".{name}.tmp-")
}

fn temp_path_beside(target: &Path) -> PathBuf {
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!("{}{}-{unique}", temp_prefix(target), std::process::id()))
}

/// Removes sibling temp files whose writer process (the pid in the name) no longer exists.
#[cfg(unix)]
fn remove_abandoned_temps(target: &Path) -> io::Result<()> {
    let Some(parent) = target.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return Ok(());
    };
    let prefix = temp_prefix(target);
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(writer) = name.to_string_lossy().strip_prefix(&prefix).and_then(temp_writer_pid) else {
            continue;
        };
        if is_process_present(writer) {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(unix)]
fn temp_writer_pid(suffix: &str) -> Option<i32> {
    suffix.split_once('-')?.0.parse().ok()
}

#[cfg(unix)]
fn is_process_present(pid: i32) -> bool {
    let Some(pid) = rustix::process::Pid::from_raw(pid) else {
        return false;
    };
    !matches!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH))
}

/// Follows `path` through symlinks to the file a write would land on (which may not exist yet).
fn resolve_symlink_target(path: &Path) -> io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    // Linux follows up to `MAX_SYMLINK_HOPS` links, so one more lookup checks the last target.
    for _ in 0..=MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = fs::read_link(&target)?;
                target = match target.parent() {
                    Some(parent) => parent.join(link),
                    None => link,
                };
            }
            Ok(_) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(target),
            Err(error) => return Err(error),
        }
    }
    #[cfg(unix)]
    return Err(io::Error::from(rustix::io::Errno::LOOP));
    #[cfg(windows)]
    Err(io::Error::other("Too many symbolic links"))
}

#[cfg(test)]
#[path = "atomic_file_tests.rs"]
mod tests;
