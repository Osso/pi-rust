//! Resource toggles: writes enable/disable patterns to top-level settings paths or package filters.

use super::*;

impl ResourceList {
    pub(super) fn toggle_resource(&self, item: &ResourceItem, enabled: bool) {
        if item.metadata.origin == MetadataOrigin::TopLevel {
            self.toggle_top_level_resource(item, enabled);
        } else {
            self.toggle_package_resource(item, enabled);
        }
    }

    fn toggle_top_level_resource(&self, item: &ResourceItem, enabled: bool) {
        let scope = item.metadata.scope;
        let array_key = item.resource_type.as_str();
        let current = self.settings_array(scope, array_key);
        let pattern = self.get_resource_pattern(item);
        let updated = Self::update_patterns(&current, &pattern, enabled);
        self.set_top_level_paths(scope, item.resource_type, &updated);
    }

    fn update_patterns(current: &[JsString], pattern: &JsString, enabled: bool) -> Vec<JsString> {
        let mut updated: Vec<JsString> = current
            .iter()
            .filter(|entry| {
                let stripped = entry
                    .strip_prefix('!')
                    .or_else(|| entry.strip_prefix('+'))
                    .or_else(|| entry.strip_prefix('-'))
                    .unwrap_or_else(|| (*entry).clone());
                stripped != *pattern
            })
            .cloned()
            .collect();
        updated.push(js_format!("{}{}", if enabled { "+" } else { "-" }, pattern));
        updated
    }

    fn toggle_package_resource(&self, item: &ResourceItem, enabled: bool) {
        let scope = item.metadata.scope;
        let mut packages = self.get_packages(scope);
        let Some(package_index) = packages
            .iter()
            .position(|package| package.source() == &item.metadata.source)
        else {
            return;
        };
        let pattern = Self::get_package_resource_pattern(item);
        let package = &mut packages[package_index];
        let filter = Self::ensure_filter(package);
        let current = Self::filter_array_ref(filter, item.resource_type).unwrap_or_default();
        let updated = Self::update_patterns(current, &pattern, enabled);
        Self::set_filter_array(filter, item.resource_type, updated);
        if ResourceType::ALL
            .iter()
            .all(|resource_type| Self::filter_array_ref(filter, *resource_type).is_none())
        {
            packages[package_index] = PackageSource::Name(filter.source.clone());
        }
        self.set_packages(scope, packages);
    }

    fn ensure_filter(package: &mut PackageSource) -> &mut PackageFilter {
        if matches!(package, PackageSource::Name(_)) {
            let source = package.source().clone();
            *package = PackageSource::Filter(Box::new(PackageFilter {
                source,
                ..Default::default()
            }));
        }
        match package {
            PackageSource::Filter(filter) => filter.as_mut(),
            PackageSource::Name(_) => unreachable!("converted above"),
        }
    }

    fn filter_array_ref(filter: &PackageFilter, resource_type: ResourceType) -> Option<&[JsString]> {
        match resource_type {
            ResourceType::Extensions => filter.extensions.as_deref(),
            ResourceType::Skills => filter.skills.as_deref(),
            ResourceType::Prompts => filter.prompts.as_deref(),
            ResourceType::Themes => filter.themes.as_deref(),
        }
    }

    fn set_filter_array(filter: &mut PackageFilter, resource_type: ResourceType, values: Vec<JsString>) {
        let value = if values.is_empty() { None } else { Some(values) };
        match resource_type {
            ResourceType::Extensions => filter.extensions = value,
            ResourceType::Skills => filter.skills = value,
            ResourceType::Prompts => filter.prompts = value,
            ResourceType::Themes => filter.themes = value,
        }
    }

    fn settings_array(&self, scope: SourceScope, key: &str) -> Vec<JsString> {
        let settings = if scope == SourceScope::Project {
            self.settings_manager.borrow().get_project_settings()
        } else {
            self.settings_manager.borrow().get_global_settings()
        };
        settings
            .get(key)
            .and_then(|value| value.as_array())
            .map(|values| {
                values
                    .iter()
                    .map(|value| {
                        value.as_string().cloned().unwrap_or_else(|| {
                            crate::utils::uncaught::throw_uncaught("TypeError", "Expected resource path string")
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn set_top_level_paths(&self, scope: SourceScope, resource_type: ResourceType, paths: &[JsString]) {
        let mut settings = self.settings_manager.borrow_mut();
        let project = scope == SourceScope::Project;
        match (project, resource_type) {
            (false, ResourceType::Extensions) => settings.set_extension_paths(paths),
            (false, ResourceType::Skills) => settings.set_skill_paths(paths),
            (false, ResourceType::Prompts) => settings.set_prompt_template_paths(paths),
            (false, ResourceType::Themes) => settings.set_theme_paths(paths),
            (true, ResourceType::Extensions) => {
                let _ = settings.set_project_extension_paths(paths);
            }
            (true, ResourceType::Skills) => {
                let _ = settings.set_project_skill_paths(paths);
            }
            (true, ResourceType::Prompts) => {
                let _ = settings.set_project_prompt_template_paths(paths);
            }
            (true, ResourceType::Themes) => {
                let _ = settings.set_project_theme_paths(paths);
            }
        }
    }

    fn get_packages(&self, scope: SourceScope) -> Vec<PackageSource> {
        let settings = if scope == SourceScope::Project {
            self.settings_manager.borrow().get_project_settings()
        } else {
            self.settings_manager.borrow().get_global_settings()
        };
        settings
            .get("packages")
            .map(|value| {
                pi_js_compat::js_json::from_value(value)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught("Error", error.to_string()))
            })
            .unwrap_or_default()
    }

    fn set_packages(&self, scope: SourceScope, packages: Vec<PackageSource>) {
        let mut settings = self.settings_manager.borrow_mut();
        if scope == SourceScope::Project {
            let _ = settings.set_project_packages(packages);
        } else {
            settings.set_packages(packages);
        }
    }

    fn get_top_level_base_dir(&self, scope: SourceScope) -> JsString {
        match scope {
            SourceScope::Project => node_join(&self.cwd, &package_config().config_dir_name),
            _ => self.agent_dir.clone(),
        }
    }

    fn get_resource_pattern(&self, item: &ResourceItem) -> JsString {
        let base_dir = item
            .metadata
            .base_dir
            .clone()
            .unwrap_or_else(|| self.get_top_level_base_dir(item.metadata.scope));
        relative_path(&base_dir, &item.path)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught("Error", error.message().clone()))
    }

    fn get_package_resource_pattern(item: &ResourceItem) -> JsString {
        let base_dir = item
            .metadata
            .base_dir
            .clone()
            .unwrap_or_else(|| node_dirname(&item.path));
        relative_path(&base_dir, &item.path)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught("Error", error.message().clone()))
    }
}
