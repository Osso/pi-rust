//! Storage backends for `auth.json`: the locked file backend (0600 mode, `<auth.json>.lock`
//! protocol with retry) and the in-memory backend.

use super::*;

/// The backend writes `next` (when `Some`) after the operation returns.
pub type LockOperation<'a> = Box<dyn FnOnce(Option<&str>) -> Result<Option<String>, StorageError> + Send + 'a>;

/// Async variant of [`LockOperation`]; receives the current file content.
pub type AsyncLockOperation =
    Box<dyn FnOnce(Option<String>) -> BoxFuture<'static, Result<Option<String>, StorageError>> + Send>;

/// Credential storage backend (`AuthStorageBackend`).
pub trait AuthStorageBackend: Send + Sync {
    /// Runs `operation` while holding the file lock.
    fn with_lock(&self, operation: LockOperation<'_>) -> Result<(), StorageError>;

    /// Runs `operation` while holding the file lock.
    fn with_lock_async(&self, operation: AsyncLockOperation) -> BoxFuture<'_, Result<(), StorageError>>;
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `FileAuthStorageBackend`: JSON file plus `proper-lockfile`.
pub struct FileAuthStorageBackend {
    auth_path: JsString,
}

impl FileAuthStorageBackend {
    pub fn new(auth_path: &JsString) -> Result<Self, crate::config::ConfigError> {
        Ok(Self {
            auth_path: normalize_path(auth_path, &Default::default())?,
        })
    }

    pub fn auth_path(&self) -> &JsString {
        &self.auth_path
    }

    fn ensure_parent_dir(&self) -> Result<(), StorageError> {
        let encoded = js_json::encode_node_utf8(&self.auth_path);
        let Some(directory) = Path::new(&encoded).parent() else {
            return Ok(());
        };
        if directory.exists() {
            return Ok(());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory).map_err(|error| {
            StorageError::filesystem(pi_js_compat::node_fs::node_fs_error(
                &error,
                "mkdir",
                &node_dirname(self.auth_path.clone()),
            ))
        })
    }

    fn ensure_file_exists(&self) -> Result<(), StorageError> {
        if exists_sync(&self.auth_path) {
            return Ok(());
        }
        write_auth_file(&self.auth_path, "{}")?;
        Ok(())
    }

    fn read_current(&self) -> Result<Option<String>, StorageError> {
        if !exists_sync(&self.auth_path) {
            return Ok(None);
        }
        std::fs::read(js_json::encode_node_utf8(&self.auth_path))
            .map(|bytes| Some(String::from_utf8_lossy(&bytes).into_owned()))
            .map_err(|error| StorageError::filesystem(pi_js_compat::node_fs::node_read_error(&error, &self.auth_path)))
    }

    /// Saves atomically: a reader or a process killed mid-save sees the old or the new file.
    fn write_next(&self, next: Option<String>) -> Result<(), StorageError> {
        let Some(content) = next else {
            return Ok(());
        };
        let encoded = js_json::encode_node_utf8(&self.auth_path);
        crate::utils::atomic_file::replace_file_atomically(
            Path::new(&encoded),
            content.as_bytes(),
            Some(AUTH_FILE_MODE),
        )
        .map_err(|error| {
            StorageError::filesystem(pi_js_compat::node_fs::node_fs_error(&error, "open", &self.auth_path))
        })
    }

    fn acquire_sync_with_retry(&self) -> Result<crate::utils::lockfile::LockGuard, StorageError> {
        let options = LockOptions {
            realpath: true,
            stale_ms: AUTH_LOCK_STALE_MS,
            ..LockOptions::default()
        };
        let mut last_error = None;
        for attempt in 1..=SYNC_LOCK_ATTEMPTS {
            match acquire_sync(Path::new(&js_json::encode_node_utf8(&self.auth_path)), &options) {
                Ok(guard) => return Ok(guard),
                Err(error) if error.code == LockErrorCode::Locked && attempt < SYNC_LOCK_ATTEMPTS => {
                    last_error = Some(error);
                    std::thread::sleep(SYNC_LOCK_DELAY);
                }
                Err(error) => return Err(StorageError::new(error.to_string())),
            }
        }
        Err(StorageError::new(last_error.map_or_else(
            || "Failed to acquire auth storage lock".to_owned(),
            |error| error.to_string(),
        )))
    }

    /// `proper-lockfile` options: ten retries, randomized 100ms–10s exponential delays.
    async fn acquire_async(
        &self,
    ) -> Result<(crate::utils::lockfile::LockGuard, Arc<Mutex<Option<String>>>), StorageError> {
        let compromised: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let options = LockOptions {
            realpath: true,
            retries: 0,
            stale_ms: AUTH_LOCK_STALE_MS,
            on_compromised: Some({
                let compromised = Arc::clone(&compromised);
                Arc::new(move |error| {
                    *compromised.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error.to_string());
                })
            }),
            ..LockOptions::default()
        };
        let mut retry = 0u32;
        loop {
            match acquire(Path::new(&js_json::encode_node_utf8(&self.auth_path)), &options).await {
                Ok(guard) => {
                    if let Some(message) = compromised.lock().unwrap().clone() {
                        return Err(StorageError::new(message));
                    }
                    return Ok((guard, compromised));
                }
                Err(error) if error.code == LockErrorCode::Locked && retry < 10 => {
                    let base_delay = 100u64.saturating_mul(1u64 << retry);
                    retry += 1;
                    let delay = jittered_delay(base_delay).min(10_000);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                Err(error) => {
                    if let Some(message) = compromised.lock().unwrap().clone() {
                        return Err(StorageError::new(message));
                    }
                    return Err(StorageError::new(error.to_string()));
                }
            }
        }
    }
}

/// `Math.round(baseDelay * (1 + Math.random()))`; caller applies the retry cap.
fn jittered_delay(base_ms: u64) -> u64 {
    let entropy = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos() as u64);
    (base_ms as f64 * (1.0 + (entropy % 1_000_000) as f64 / 1_000_000.0)).round() as u64
}

impl AuthStorageBackend for FileAuthStorageBackend {
    fn with_lock(&self, operation: LockOperation<'_>) -> Result<(), StorageError> {
        self.ensure_parent_dir()?;
        self.ensure_file_exists()?;
        let guard = self.acquire_sync_with_retry()?;
        let current = self.read_current()?;
        let next = operation(current.as_deref())?;
        self.write_next(next)?;
        guard.release().map_err(|error| StorageError::new(error.to_string()))
    }

    fn with_lock_async(&self, operation: AsyncLockOperation) -> BoxFuture<'_, Result<(), StorageError>> {
        Box::pin(async move {
            self.ensure_parent_dir()?;
            self.ensure_file_exists()?;
            let (guard, compromised) = self.acquire_async().await?;
            let check_compromised = || match lock(&compromised).clone() {
                Some(message) => Err(StorageError::new(message)),
                None => Ok(()),
            };
            let outcome = async {
                check_compromised()?;
                let current = self.read_current()?;
                let next = operation(current).await?;
                check_compromised()?;

                self.write_next(next)?;
                check_compromised()
            }
            .await;
            let _ = guard.release();
            outcome
        })
    }
}

fn write_auth_file(raw_path: &JsString, content: &str) -> Result<(), StorageError> {
    let encoded = js_json::encode_node_utf8(raw_path);
    let path = encoded.as_str();
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(AUTH_FILE_MODE);
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(content.as_bytes()))
        .map_err(|error| StorageError::filesystem(pi_js_compat::node_fs::node_fs_error(&error, "open", raw_path)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(AUTH_FILE_MODE)).map_err(|error| {
            StorageError::filesystem(pi_js_compat::node_fs::node_fs_error(&error, "chmod", raw_path))
        })?;
    }
    Ok(())
}

/// `InMemoryAuthStorageBackend`: callbacks independently snapshot one JSON string.
#[derive(Default)]
pub struct InMemoryAuthStorageBackend {
    value: Mutex<Option<String>>,
}

impl InMemoryAuthStorageBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_value(&self, value: Option<String>) {
        *self.value.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    }
}

impl AuthStorageBackend for InMemoryAuthStorageBackend {
    fn with_lock(&self, operation: LockOperation<'_>) -> Result<(), StorageError> {
        let current = self
            .value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let next = operation(current.as_deref())?;
        if let Some(next) = next {
            self.set_value(Some(next));
        }
        Ok(())
    }

    fn with_lock_async(&self, operation: AsyncLockOperation) -> BoxFuture<'_, Result<(), StorageError>> {
        Box::pin(async move {
            let current = self
                .value
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let next = operation(current).await?;

            if let Some(next) = next {
                self.set_value(Some(next));
            }
            Ok(())
        })
    }
}
