//! The `<settings file>.lock` claim shared by every writer of a settings file.

use std::path::Path;
use std::time::Duration;

use crate::utils::lockfile::{LockError, LockErrorCode, LockGuard, LockOptions, acquire_sync};

const SETTINGS_LOCK_ATTEMPTS: usize = 10;
const SETTINGS_LOCK_DELAY: Duration = Duration::from_millis(20);

/// Acquires the settings-file lock, retrying ten times twenty milliseconds apart while it is held.
pub fn acquire_settings_file_lock(path: &Path) -> Result<LockGuard, LockError> {
    let options = LockOptions {
        realpath: false,
        ..LockOptions::default()
    };
    let mut attempt = 1;
    loop {
        match acquire_sync(path, &options) {
            Err(error) if error.code == LockErrorCode::Locked && attempt < SETTINGS_LOCK_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(SETTINGS_LOCK_DELAY);
            }
            result => return result,
        }
    }
}
