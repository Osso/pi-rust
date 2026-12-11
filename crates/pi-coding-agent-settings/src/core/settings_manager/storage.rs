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

    /// Names the scope's settings document in messages.
    fn document_name(&self, scope: SettingsScope) -> pi_js_compat::js_json::JsString {
        pi_js_compat::js_format!("the {} settings document", scope.as_str())
    }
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
        pi_coding_agent_data::core::settings_file_lock::acquire_settings_file_lock(path)
            .map_err(|error| SettingsFailure::new(error.message))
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
        source_path: &pi_js_compat::js_json::JsString,
        release: &mut Option<crate::utils::lockfile::LockGuard>,
        mut next: Option<String>,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), SettingsFailure> {
        if next.is_none() {
            return Ok(());
        }
        Self::create_settings_directory(path)?;
        if release.is_none() {
            *release = Some(Self::acquire_lock_sync_with_retry(path)?);
            next = Self::refresh_settings_update(path, source_path, next, apply)?;
        }
        if let Some(next) = next {
            crate::utils::atomic_file::replace_file_atomically(path, next.as_bytes(), None).map_err(|error| {
                SettingsFailure::new(pi_js_compat::node_fs::node_fs_error(&error, "open", source_path))
            })?;
        }
        Ok(())
    }

    fn create_settings_directory(path: &Path) -> Result<(), SettingsFailure> {
        let dir = path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        // `mkdirSync(dirname(path), { recursive: true })` runs unconditionally: an existing
        // non-directory reports EEXIST here instead of failing later at the lock.
        fs::create_dir_all(&dir).map_err(|error| {
            SettingsFailure::new(
                pi_js_compat::node_fs::node_fs_error(
                    &error,
                    "mkdir",
                    &pi_js_compat::node_fs::decode_node_path(dir.as_os_str()),
                )
                .to_utf8_lossy(),
            )
        })
    }

    fn refresh_settings_update(
        path: &Path,
        source_path: &pi_js_compat::js_json::JsString,
        next: Option<String>,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<Option<String>, SettingsFailure> {
        // Another writer may have created the file before we acquired its lock.
        if !path.exists() {
            return Ok(next);
        }
        let current = Self::read_settings_file(path, source_path)?;
        Ok(apply(Some(&current)))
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
        let (mut release, current) = if path.exists() {
            let lock = Self::acquire_lock_sync_with_retry(path)?;
            let content = Self::read_settings_file(path, source_path)?;
            (Some(lock), Some(content))
        } else {
            (None, None)
        };
        let next = apply(current.as_deref());
        Self::persist_settings_update(path, source_path, &mut release, next, apply)?;
        drop(release);
        Ok(())
    }

    fn document_name(&self, scope: SettingsScope) -> pi_js_compat::js_json::JsString {
        match scope {
            SettingsScope::Global => self.global_settings_path.clone(),
            SettingsScope::Project => self.project_settings_path.clone(),
        }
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
