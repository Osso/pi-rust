use super::*;

impl SettingsManager {
    pub fn reload(&mut self) {
        self.flush();
        self.reload_scope(SettingsScope::Global);
        self.clear_modified_scope(SettingsScope::Global);
        self.clear_modified_scope(SettingsScope::Project);
        self.reload_scope(SettingsScope::Project);
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
    }

    fn reload_scope(&mut self, scope: SettingsScope) {
        let load = Self::try_load_from_storage(self.storage.as_mut(), scope, self.project_trusted);
        self.record_unreported_errors(load_errors_for_scope(scope, &load));
        let (settings, error) = match scope {
            SettingsScope::Global => (&mut self.global_settings, &mut self.global_settings_load_error),
            SettingsScope::Project => (&mut self.project_settings, &mut self.project_settings_load_error),
        };
        if load.error.is_none() {
            *settings = load.settings;
        }
        *error = load.error;
    }

    pub fn apply_overrides(&mut self, overrides: &Settings) {
        self.overrides = deep_merge_settings(&self.overrides, overrides);
        self.settings = deep_merge_settings(&self.settings, overrides);
    }

    pub(super) fn mark_modified(&mut self, field: &str, nested_key: Option<&str>) {
        push_unique(&mut self.modified_fields, field);
        if let Some(nested_key) = nested_key {
            push_nested(&mut self.modified_nested_fields, field, nested_key);
        }
    }

    pub(super) fn mark_project_modified(&mut self, field: &str, nested_key: Option<&str>) {
        push_unique(&mut self.modified_project_fields, field);
        if let Some(nested_key) = nested_key {
            push_nested(&mut self.modified_project_nested_fields, field, nested_key);
        }
    }

    pub(super) fn assert_project_trusted_for_write(&self) -> Result<(), SettingsFailure> {
        if !self.project_trusted {
            return Err(SettingsFailure::new(
                "Project is not trusted; refusing to write project settings",
            ));
        }
        Ok(())
    }

    /// A reload before the pending errors are drained finds the same broken file again; keep one
    /// copy so each error is reported once.
    fn record_unreported_errors(&mut self, errors: Vec<SettingsError>) {
        let mut recorded: std::collections::HashSet<SettingsError> = self.errors.iter().cloned().collect();
        let unreported = errors.into_iter().filter(|error| recorded.insert(error.clone()));
        self.errors.extend(unreported);
    }

    pub(super) fn record_error(&mut self, scope: SettingsScope, error: impl Into<JsString>) {
        self.errors.push(SettingsError {
            scope,
            message: error.into(),
        });
    }

    pub(super) fn clear_modified_scope(&mut self, scope: SettingsScope) {
        match scope {
            SettingsScope::Global => {
                self.modified_fields.clear();
                self.modified_nested_fields.clear();
            }
            SettingsScope::Project => {
                self.modified_project_fields.clear();
                self.modified_project_nested_fields.clear();
            }
        }
    }

    pub(super) fn persist_scoped_settings(
        &mut self,
        scope: SettingsScope,
        snapshot_settings: &Settings,
        modified_fields: &[String],
        modified_nested_fields: &[(String, Vec<String>)],
    ) -> Result<(), SettingsFailure> {
        let mut current_parse_error = None;
        let result = self.storage.with_lock(scope, &mut |current| {
            let current = match parse_migrated_settings(current) {
                Ok(settings) => settings,
                Err(error) => {
                    current_parse_error = Some(error.message().clone());
                    return None;
                }
            };
            let merged = merge_modified_fields(&current, snapshot_settings, modified_fields, modified_nested_fields);
            Some(js_json::stringify_lossless_pretty(&Value::Object(merged)))
        });
        if let Some(error) = current_parse_error {
            return Err(SettingsFailure::new(error));
        }
        result.map_err(|error| SettingsFailure::new(error.message().clone()))
    }

    pub(super) fn save(&mut self) {
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
        if self.global_settings_load_error.is_some() {
            self.record_skipped_save(SettingsScope::Global);
            return;
        }

        self.pending_writes.push(PendingSettingsWrite {
            scope: SettingsScope::Global,
            settings: self.global_settings.clone(),
            modified_fields: self.modified_fields.clone(),
            modified_nested_fields: self.modified_nested_fields.clone(),
        });
    }

    pub(super) fn save_project_settings(&mut self, settings: Settings) -> Result<(), SettingsFailure> {
        self.assert_project_trusted_for_write()?;
        self.project_settings = settings;
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
        if self.project_settings_load_error.is_some() {
            self.record_skipped_save(SettingsScope::Project);
            return Ok(());
        }

        self.pending_writes.push(PendingSettingsWrite {
            scope: SettingsScope::Project,
            settings: self.project_settings.clone(),
            modified_fields: self.modified_project_fields.clone(),
            modified_nested_fields: self.modified_project_nested_fields.clone(),
        });
        Ok(())
    }

    /// A scope whose file failed to load is never written, so the invalid file stays as it is and
    /// the change applies only in memory. The skip is reported like a failed save, once until drained.
    fn record_skipped_save(&mut self, scope: SettingsScope) {
        let message = pi_js_compat::js_format!(
            "Settings not saved: {} is invalid; the change applies only to this run",
            self.storage.document_name(scope)
        );
        self.record_unreported_errors(vec![SettingsError { scope, message }]);
    }

    pub(super) fn update_project_settings(
        &mut self,
        field: &str,
        update: &mut dyn FnMut(&mut Settings),
    ) -> Result<(), SettingsFailure> {
        self.assert_project_trusted_for_write()?;
        let mut project_settings = self.project_settings.clone();
        update(&mut project_settings);
        self.mark_project_modified(field, None);
        self.save_project_settings(project_settings)
    }

    pub(super) fn persist_pending_settings(&mut self, pending: &PendingSettingsWrite) -> Result<(), SettingsFailure> {
        if pending.scope == SettingsScope::Project {
            self.assert_project_trusted_for_write()?;
        }
        self.persist_scoped_settings(
            pending.scope,
            &pending.settings,
            &pending.modified_fields,
            &pending.modified_nested_fields,
        )?;
        self.clear_modified_scope(pending.scope);
        Ok(())
    }

    /// Settles all earlier write snapshots in source order, recording task errors without throwing.
    pub fn flush(&mut self) {
        for pending in std::mem::take(&mut self.pending_writes) {
            // Like the source task catch, failure need not roll back storage to continue later snapshots.
            if let Err(error) = self.persist_pending_settings(&pending) {
                self.record_error(pending.scope, error.message());
            }
        }
    }

    pub fn drain_errors(&mut self) -> Vec<SettingsError> {
        std::mem::take(&mut self.errors)
    }
}

fn merge_modified_fields(
    current: &Settings,
    snapshot: &Settings,
    modified_fields: &[String],
    modified_nested_fields: &[(String, Vec<String>)],
) -> Settings {
    let mut merged = current.clone();
    for field in modified_fields {
        let Some(value) = snapshot.get(field) else {
            merged.shift_remove(field);
            continue;
        };
        let nested = modified_nested_fields.iter().find(|(name, _)| name == field);
        let value = match (nested, value.as_object()) {
            (Some((_, keys)), Some(snapshot_nested)) => {
                merge_modified_nested(current.get(field), snapshot_nested, keys)
            }
            _ => value.clone(),
        };
        merged.insert(field.as_str().into(), value);
    }
    merged
}

fn merge_modified_nested(current: Option<&Value>, snapshot: &Settings, keys: &[String]) -> Value {
    let mut merged = current.and_then(Value::as_object).cloned().unwrap_or_default();
    for key in keys {
        match snapshot.get(key) {
            Some(value) => {
                merged.insert(key.as_str().into(), value.clone());
            }
            None => {
                merged.shift_remove(key);
            }
        }
    }
    Value::Object(merged)
}
