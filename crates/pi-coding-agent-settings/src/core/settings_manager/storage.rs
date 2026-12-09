//! Settings document storage: the locked file-backed store and the in-memory store used by tests and SDK callers.

use super::*;

/// A storage backend addressed by settings scope.
pub trait SettingsStorage: Send {
    /// Runs `apply` under the scope's lock and writes the returned text when present.
    fn with_lock(
        &mut self,
        scope: SettingsScope,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), SettingsFailure>;
}

/// Global `<agentDir>/settings.json` and project `<cwd>/.pi/settings.json`.
#[derive(Debug, Clone)]
pub struct FileSettingsStorage {
    global_settings_path: pi_js_compat::js_json::JsString,
    project_settings_path: pi_js_compat::js_json::JsString,
}

impl FileSettingsStorage {
    pub fn new(
        cwd: &pi_js_compat::js_json::JsString,
        agent_dir: &pi_js_compat::js_json::JsString,
    ) -> Result<Self, SettingsFailure> {
        let process_cwd = pi_js_compat::process_cwd::cwd()
            .map_err(crate::config::ConfigError::from)
            .map_err(SettingsFailure::from)?;
        let resolved_cwd = resolve_path(cwd, &process_cwd, &PathInputOptions::default())
            .map_err(crate::config::ConfigError::from)
            .map_err(SettingsFailure::from)?;
        let resolved_agent_dir = resolve_path(agent_dir, &process_cwd, &PathInputOptions::default())
            .map_err(crate::config::ConfigError::from)
            .map_err(SettingsFailure::from)?;
        Ok(Self {
            global_settings_path: crate::utils::paths::node_join(&resolved_agent_dir, "settings.json"),
            project_settings_path: crate::utils::paths::node_join(
                crate::utils::paths::node_join(&resolved_cwd, &package_config().config_dir_name),
                "settings.json",
            ),
        })
    }

    fn acquire_lock_sync_with_retry(path: &Path) -> Result<crate::utils::lockfile::LockGuard, SettingsFailure> {
        let options = LockOptions {
            realpath: false,
            ..LockOptions::default()
        };
        let mut last_error = None;
        for attempt in 1..=SETTINGS_LOCK_ATTEMPTS {
            match acquire_sync(path, &options) {
                Ok(guard) => return Ok(guard),
                Err(error) => {
                    if error.code != LockErrorCode::Locked || attempt == SETTINGS_LOCK_ATTEMPTS {
                        return Err(SettingsFailure::new(error.message));
                    }
                    last_error = Some(error.message);
                    std::thread::sleep(SETTINGS_LOCK_DELAY);
                }
            }
        }
        Err(SettingsFailure::new(
            last_error.unwrap_or_else(|| "Failed to acquire settings lock".to_owned()),
        ))
    }

    fn read_settings_file(
        path: &Path,
        source_path: &pi_js_compat::js_json::JsString,
    ) -> Result<String, SettingsFailure> {
        // readFileSync(path, "utf-8"): invalid bytes become U+FFFD.
        fs::read(path)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_err(|error| SettingsFailure::new(pi_js_compat::node_fs::node_read_error(&error, source_path)))
    }

    fn persist_settings_update(
        path: &Path,
        dir: &Path,
        source_path: &pi_js_compat::js_json::JsString,
        release: &mut Option<crate::utils::lockfile::LockGuard>,
        mut next: Option<String>,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), SettingsFailure> {
        if next.is_none() {
            return Ok(());
        }
        // `mkdirSync(dirname(path), { recursive: true })` runs unconditionally: an existing
        // non-directory reports EEXIST here instead of failing later at the lock.
        fs::create_dir_all(dir).map_err(|error| {
            SettingsFailure::new(
                pi_js_compat::node_fs::node_fs_error(
                    &error,
                    "mkdir",
                    &pi_js_compat::node_fs::decode_node_path(dir.as_os_str()),
                )
                .to_utf8_lossy(),
            )
        })?;
        if release.is_none() {
            *release = Some(Self::acquire_lock_sync_with_retry(path)?);
            if path.exists() {
                let current = Self::read_settings_file(path, source_path)?;
                next = apply(Some(&current));
            }
        }
        if let Some(next) = next {
            crate::utils::atomic_file::replace_file_atomically(path, next.as_bytes(), None).map_err(|error| {
                SettingsFailure::new(pi_js_compat::node_fs::node_fs_error(&error, "open", source_path))
            })?;
        }
        Ok(())
    }
}

impl SettingsStorage for FileSettingsStorage {
    fn with_lock(
        &mut self,
        scope: SettingsScope,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), SettingsFailure> {
        let path = match scope {
            SettingsScope::Global => &self.global_settings_path,
            SettingsScope::Project => &self.project_settings_path,
        };
        let source_path = path;
        let encoded = pi_js_compat::js_json::encode_node_utf8(path);
        let path = Path::new(&encoded);
        let dir = path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);

        let file_exists = path.exists();
        let mut release = if file_exists {
            Some(Self::acquire_lock_sync_with_retry(path)?)
        } else {
            None
        };

        let current = if file_exists {
            Some(Self::read_settings_file(path, source_path)?)
        } else {
            None
        };
        let next = apply(current.as_deref());
        Self::persist_settings_update(path, &dir, source_path, &mut release, next, apply)?;
        drop(release);
        Ok(())
    }
}

/// A storage backend that keeps both scopes in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemorySettingsStorage {
    global: Option<String>,
    project: Option<String>,
}

impl InMemorySettingsStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, scope: SettingsScope, content: Option<String>) {
        match scope {
            SettingsScope::Global => self.global = content,
            SettingsScope::Project => self.project = content,
        }
    }

    pub fn get(&self, scope: SettingsScope) -> Option<&str> {
        match scope {
            SettingsScope::Global => self.global.as_deref(),
            SettingsScope::Project => self.project.as_deref(),
        }
    }
}

impl SettingsStorage for InMemorySettingsStorage {
    fn with_lock(
        &mut self,
        scope: SettingsScope,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), SettingsFailure> {
        let current = self.get(scope).map(str::to_owned);
        let next = apply(current.as_deref());
        if let Some(next) = next {
            self.set(scope, Some(next));
        }
        Ok(())
    }
}
