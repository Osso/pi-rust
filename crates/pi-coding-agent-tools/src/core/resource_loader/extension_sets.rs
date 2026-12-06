//! Extension-set loading, caching and conflict diagnostics for `DefaultResourceLoader`.

use super::*;

impl DefaultResourceLoader {
    pub(super) async fn load_current_extension_set(
        &self,
        include_inline_factories: bool,
    ) -> Result<LoadExtensionsResult, JsString> {
        let resolved_paths = self
            .package_manager
            .resolve(None)
            .await
            .map_err(|error| error.message().clone())?;
        let cli_extension_paths = self
            .package_manager
            .resolve_extension_sources(&self.additional_extension_paths, false, true)
            .await
            .map_err(|error| error.message().clone())?;
        let enabled_extensions = resolved_paths
            .extensions
            .iter()
            .filter(|resource| resource.enabled)
            .map(|resource| resource.path.clone())
            .collect::<Vec<_>>();
        let cli_enabled_extensions = cli_extension_paths
            .extensions
            .iter()
            .filter(|resource| resource.enabled)
            .map(|resource| resource.path.clone())
            .collect::<Vec<_>>();
        let extension_paths = self.filter_disabled_extension_paths(if self.no_extensions {
            cli_enabled_extensions
        } else {
            self.merge_paths(&cli_enabled_extensions, &enabled_extensions)?
        })?;
        let (extension_paths, bridge_source) = self.filter_bundled_bridge_package_paths(extension_paths)?;
        let mut extensions_result = self.load_extensions_cached(&extension_paths, None).await?;
        if !include_inline_factories {
            return Ok(extensions_result);
        }

        let (inline_extensions, inline_errors) = self
            .load_extension_factories(extensions_result.runtime.clone(), bridge_source.as_ref())
            .await;
        extensions_result.extensions.extend(inline_extensions);
        extensions_result.errors.extend(inline_errors);
        Ok(extensions_result)
    }

    async fn load_extensions_cached(
        &self,
        paths: &[JsString],
        runtime: Option<crate::core::extensions::extension_runtime::ExtensionRuntime>,
    ) -> Result<LoadExtensionsResult, JsString> {
        let event_bus: Arc<dyn EventBus> = self.event_bus.clone();
        self.extension_registry
            .load_extensions(paths, &self.cwd, Some(event_bus), runtime)
            .await
            .map_err(|error| error.message)
    }

    pub(super) async fn load_final_extension_set(
        &self,
        extension_paths: &[JsString],
        bridge_source: Option<&JsString>,
        pre_trust_extensions: Option<LoadExtensionsResult>,
    ) -> Result<LoadExtensionsResult, JsString> {
        let Some(pre_trust) = pre_trust_extensions else {
            let mut extensions_result = self.load_extensions_cached(extension_paths, None).await?;
            let (inline_extensions, inline_errors) = self
                .load_extension_factories(extensions_result.runtime.clone(), bridge_source)
                .await;
            extensions_result.extensions.extend(inline_extensions);
            extensions_result.errors.extend(inline_errors);
            Self::add_extension_conflict_diagnostics(&mut extensions_result);
            return Ok(extensions_result);
        };

        let mut preloaded_by_path: IndexMap<JsString, crate::core::extensions::types::Extension> = IndexMap::new();
        for extension in pre_trust
            .extensions
            .iter()
            .filter(|extension| !extension.read().path.starts_with('<'))
        {
            preloaded_by_path.insert(extension.read().resolved_path.clone(), extension.clone());
        }
        let failed_preload_paths: HashSet<JsString> = pre_trust
            .errors
            .iter()
            .map(|error| self.resolve_extension_load_path(&error.path))
            .collect::<Result<_, _>>()?;
        let mut remaining_paths = Vec::new();
        for path in extension_paths {
            let resolved = self.resolve_extension_load_path(path)?;
            if !preloaded_by_path.contains_key(&resolved) && !failed_preload_paths.contains(&resolved) {
                remaining_paths.push(path.clone());
            }
        }
        let remaining_extensions = self
            .load_extensions_cached(&remaining_paths, Some(pre_trust.runtime.clone()))
            .await?;
        let mut loaded_by_path = preloaded_by_path;
        for extension in &remaining_extensions.extensions {
            loaded_by_path.insert(extension.read().resolved_path.clone(), extension.clone());
        }

        let disabled = self.disabled_extension_names();
        let inline_extensions: Vec<crate::core::extensions::types::Extension> = pre_trust
            .extensions
            .iter()
            .filter(|extension| {
                let registration = extension.read();
                registration.path.starts_with('<')
                    && !Self::is_extension_factory_disabled_with(&disabled, &registration.path)
            })
            .cloned()
            .collect();
        let mut ordered_extensions = Vec::new();
        for path in extension_paths {
            if let Some(extension) = loaded_by_path.get(&self.resolve_extension_load_path(path)?) {
                ordered_extensions.push(extension.clone());
            }
        }
        ordered_extensions.extend(inline_extensions);
        crate::core::extensions::apply_flag_defaults_in_order(&ordered_extensions, &pre_trust.runtime);

        let mut errors = pre_trust.errors.clone();
        errors.extend(remaining_extensions.errors);
        let mut extensions_result = LoadExtensionsResult {
            extensions: ordered_extensions,
            errors,
            runtime: pre_trust.runtime.clone(),
        };
        Self::add_extension_conflict_diagnostics(&mut extensions_result);
        Ok(extensions_result)
    }

    fn add_extension_conflict_diagnostics(extensions_result: &mut LoadExtensionsResult) {
        let conflicts = detect_extension_conflicts(&extensions_result.extensions);
        for conflict in conflicts {
            extensions_result
                .errors
                .push(crate::core::extensions::types::ExtensionLoadError {
                    path: conflict.path,
                    error: conflict.message,
                });
        }
    }

    pub(super) fn normalize_extension_paths(
        &self,
        entries: &[ExtendedResourcePath],
    ) -> Result<Vec<ExtendedResourcePath>, JsString> {
        entries
            .iter()
            .map(|entry| {
                let metadata = match &entry.metadata.base_dir {
                    Some(base_dir) => PathMetadata {
                        base_dir: Some(self.resolve_resource_path(base_dir)?),
                        ..entry.metadata.clone()
                    },
                    None => entry.metadata.clone(),
                };
                Ok(ExtendedResourcePath {
                    path: self.resolve_resource_path(&entry.path)?,
                    metadata,
                })
            })
            .collect()
    }
}
