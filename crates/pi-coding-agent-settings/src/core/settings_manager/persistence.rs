use super::*;

impl SettingsManager {
    pub fn reload(&mut self) {
        self.flush();
        let global_load = Self::try_load_from_storage(self.storage.as_mut(), SettingsScope::Global, true);
        self.record_unreported_errors(load_errors_for_scope(SettingsScope::Global, &global_load));
        if let Some(error) = global_load.error {
            self.global_settings_load_error = Some(error)
        } else {
            self.global_settings = global_load.settings;
            self.global_settings_load_error = None;
        }

        self.modified_fields.clear();
        self.modified_nested_fields.clear();
        self.modified_project_fields.clear();
        self.modified_project_nested_fields.clear();

        let project_load =
            Self::try_load_from_storage(self.storage.as_mut(), SettingsScope::Project, self.project_trusted);
        self.record_unreported_errors(load_errors_for_scope(SettingsScope::Project, &project_load));
        if let Some(error) = project_load.error {
            self.project_settings_load_error = Some(error)
        } else {
            self.project_settings = project_load.settings;
            self.project_settings_load_error = None;
        }

        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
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
        for error in errors {
            if !self.errors.contains(&error) {
                self.errors.push(error);
            }
        }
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
        let mut storage_error = None;
        let mut current_parse_error = None;
        let result = self.storage.with_lock(scope, &mut |current| {
            let current_file_settings = match current {
                Some(content) => match parse_settings(content) {
                    Ok(mut settings) => {
                        migrate_settings(&mut settings);
                        settings
                    }
                    Err(error) => {
                        current_parse_error = Some(error.message().clone());
                        return None;
                    }
                },
                None => Settings::new(),
            };
            let mut merged = current_file_settings.clone();
            for field in modified_fields {
                let Some(value) = snapshot_settings.get(field) else {
                    merged.shift_remove(field);
                    continue;
                };
                let nested_modified = modified_nested_fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, nested)| nested);
                if let Some(nested_modified) = nested_modified.filter(|_| value.is_object()) {
                    let mut merged_nested = current_file_settings
                        .get(field)
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let in_memory_nested = value.as_object().expect("checked object");
                    for nested_key in nested_modified {
                        match in_memory_nested.get(nested_key) {
                            Some(value) => {
                                merged_nested.insert(nested_key.as_str().into(), value.clone());
                            }
                            None => {
                                merged_nested.shift_remove(nested_key);
                            }
                        }
                    }
                    merged.insert(field.as_str().into(), Value::Object(merged_nested));
                } else {
                    merged.insert(field.as_str().into(), value.clone());
                }
            }
            Some(js_json::stringify_lossless_pretty(&Value::Object(merged)))
        });
        if let Err(error) = result {
            storage_error = Some(error.message().clone());
        }
        if let Some(error) = current_parse_error {
            return Err(SettingsFailure::new(error));
        }
        if let Some(error) = storage_error {
            return Err(SettingsFailure::new(error));
        }
        Ok(())
    }

    pub(super) fn save(&mut self) {
        self.settings = merge_settings_layers(&self.global_settings, &self.project_settings, &self.overrides);
        if self.global_settings_load_error.is_some() {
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
