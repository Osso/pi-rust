use super::*;

fn local_extension_enabled(
    path: &JsString,
    filter: Option<&PackageFilter>,
    base_dir: &JsString,
) -> Result<bool, PackageManagerError> {
    let Some(patterns) = filter.and_then(|filter| filter.extensions.as_ref()) else {
        return Ok(true);
    };
    let enabled = apply_patterns(std::slice::from_ref(path), patterns, base_dir)?;
    Ok(!patterns.is_empty() && enabled.contains(path))
}

impl DefaultPackageManager {
    pub(super) async fn resolve_package_sources(
        &self,
        sources: &[(PackageSource, SourceScope)],
        accumulator: &mut ResourceAccumulator,
        on_missing: Option<&MissingSourceHandler<'_>>,
    ) -> Result<(), PackageManagerError> {
        for (package, scope) in sources {
            let source_str = package.source().to_owned();
            let filter = package.filter();
            let parsed = self.parse_source(&source_str);
            let mut metadata = PathMetadata {
                source: source_str.clone(),
                scope: *scope,
                origin: MetadataOrigin::Package,
                base_dir: None,
            };

            if let ParsedSource::Local(local) = &parsed {
                let base_dir = self.get_base_dir_for_scope(*scope)?;
                Self::resolve_local_extension_source(local, accumulator, filter, &mut metadata, &base_dir)?;
                continue;
            }

            let Some(installed_path) = self.ensure_package_path(&parsed, &metadata, on_missing).await? else {
                continue;
            };
            metadata.base_dir = Some(installed_path.clone());
            Self::collect_package_resources(&installed_path, accumulator, filter, &metadata)?;
        }
        Ok(())
    }

    async fn install_missing_source(
        &self,
        parsed: &ParsedSource,
        metadata: &PathMetadata,
        on_missing: Option<&MissingSourceHandler<'_>>,
    ) -> Result<bool, PackageManagerError> {
        if is_offline_mode_enabled() {
            return Ok(false);
        }
        if let Some(handler) = on_missing {
            match handler(metadata.source.clone()).await? {
                MissingSourceAction::Skip => return Ok(false),
                MissingSourceAction::Error => {
                    return Err(PackageManagerError::new(js_format!(
                        "Missing source: {}",
                        metadata.source
                    )));
                }
                MissingSourceAction::Install => {}
            }
        }
        self.install_parsed_source(parsed, metadata.scope).await?;
        Ok(true)
    }

    async fn ensure_package_path(
        &self,
        parsed: &ParsedSource,
        metadata: &PathMetadata,
        on_missing: Option<&MissingSourceHandler<'_>>,
    ) -> Result<Option<JsString>, PackageManagerError> {
        let scope = metadata.scope;
        let (path, needs_install) = match parsed {
            ParsedSource::Npm(npm) => {
                let path = self.get_npm_install_path(npm, scope)?;
                let needs_install = !exists_sync(&path) || !Self::installed_npm_matches_configured_version(npm, &path);
                (path, needs_install)
            }
            ParsedSource::Git(git) => {
                let path = self.get_git_install_path(git, scope)?;
                let needs_install = !exists_sync(&path);
                (path, needs_install)
            }
            ParsedSource::Local(_) => return Ok(None),
        };
        if needs_install {
            if !self.install_missing_source(parsed, metadata, on_missing).await? {
                return Ok(None);
            }
            // npm can change its installation path after an install.
            if let ParsedSource::Npm(npm) = parsed {
                return self.get_npm_install_path(npm, scope).map(Some);
            }
        } else if let ParsedSource::Git(git) = parsed
            && scope == SourceScope::Temporary
            && !git.pinned
            && !is_offline_mode_enabled()
        {
            self.refresh_temporary_git_source(git, &metadata.source).await;
        }
        Ok(Some(path))
    }

    pub(super) fn resolve_local_extension_source(
        source: &LocalSource,
        accumulator: &mut ResourceAccumulator,
        filter: Option<&PackageFilter>,
        metadata: &mut PathMetadata,
        base_dir: &JsString,
    ) -> Result<(), PackageManagerError> {
        let resolved = resolve_input(&source.path, base_dir)?;
        let Ok(stat) = std::fs::metadata(encode_node_utf8(&resolved)) else {
            return Ok(());
        };
        let enabled = if stat.is_file() {
            let base_dir = node_dirname(&resolved);
            metadata.base_dir = Some(base_dir.clone());
            let Ok(enabled) = local_extension_enabled(&resolved, filter, &base_dir) else {
                // Discovery and filtering failures are handled per source.
                return Ok(());
            };
            enabled
        } else if stat.is_dir() {
            metadata.base_dir = Some(resolved.clone());
            // Only directories without a package layout are standalone extensions.
            if !matches!(
                Self::collect_package_resources(&resolved, accumulator, filter, metadata),
                Ok(false)
            ) {
                return Ok(());
            }
            true
        } else {
            return Ok(());
        };
        add_resource(
            accumulator.target(ResourceType::Extensions),
            &resolved,
            metadata.clone(),
            enabled,
        );
        Ok(())
    }

    pub(super) async fn install_parsed_source(
        &self,
        parsed: &ParsedSource,
        scope: SourceScope,
    ) -> Result<(), PackageManagerError> {
        match parsed {
            ParsedSource::Npm(npm) => self.install_npm(npm, scope, scope == SourceScope::Temporary).await,
            ParsedSource::Git(git) => self.install_git(git, scope).await,
            ParsedSource::Local(_) => Ok(()),
        }
    }

    pub(super) fn get_source_match_key_for_input(&self, source: &JsString) -> Result<JsString, PackageManagerError> {
        Ok(match self.parse_source(source) {
            ParsedSource::Npm(npm) => js_format!("npm:{}", npm.name),
            ParsedSource::Git(git) => js_format!("git:{}/{}", git.host, git.path),
            ParsedSource::Local(local) => js_format!("local:{}", self.resolve_path(&local.path)?),
        })
    }

    pub(super) fn get_source_match_key_for_settings(
        &self,
        source: &JsString,
        scope: SourceScope,
    ) -> Result<JsString, PackageManagerError> {
        Ok(match self.parse_source(source) {
            ParsedSource::Npm(npm) => js_format!("npm:{}", npm.name),
            ParsedSource::Git(git) => js_format!("git:{}/{}", git.host, git.path),
            ParsedSource::Local(local) => {
                let base_dir = self.get_base_dir_for_scope(scope)?;
                js_format!("local:{}", resolve_input(&local.path, &base_dir)?)
            }
        })
    }

    pub(super) fn build_no_matching_package_message(
        &self,
        source: &JsString,
        configured_packages: &[PackageSource],
    ) -> JsString {
        if let Some(suggestion) = self.find_suggested_configured_source(source, configured_packages) {
            js_format!("No matching package found for {}. Did you mean {}?", source, suggestion)
        } else {
            js_format!("No matching package found for {}", source)
        }
    }

    pub(super) fn find_suggested_configured_source(
        &self,
        source: &JsString,
        configured_packages: &[PackageSource],
    ) -> Option<JsString> {
        let trimmed_source = source.trim();
        let mut suggestions: Vec<JsString> = Vec::new();
        for package in configured_packages {
            let source_str = package.source().to_owned();
            match self.parse_source(&source_str) {
                ParsedSource::Npm(parsed) => {
                    if trimmed_source == parsed.name || trimmed_source == parsed.spec {
                        suggestions.push(source_str);
                    }
                }
                ParsedSource::Git(parsed) => {
                    let shorthand = js_format!("{}/{}", parsed.host, parsed.path);
                    let shorthand_with_ref = parsed
                        .reference
                        .as_ref()
                        .map(|reference| js_format!("{}@{}", shorthand, reference));
                    if trimmed_source == shorthand || shorthand_with_ref.is_some_and(|value| trimmed_source == value) {
                        suggestions.push(source_str);
                    }
                }
                ParsedSource::Local(_) => {}
            }
        }
        suggestions.into_iter().next()
    }

    pub(super) fn package_sources_match(
        &self,
        existing: &PackageSource,
        input_source: &JsString,
        scope: SourceScope,
    ) -> Result<bool, PackageManagerError> {
        let left = self.get_source_match_key_for_settings(existing.source(), scope)?;
        let right = self.get_source_match_key_for_input(input_source)?;
        Ok(left == right)
    }

    pub(super) fn normalize_package_source_for_settings(
        &self,
        source: &JsString,
        scope: SourceScope,
    ) -> Result<JsString, PackageManagerError> {
        let ParsedSource::Local(local) = self.parse_source(source) else {
            return Ok(source.to_owned());
        };
        let base_dir = self.get_base_dir_for_scope(scope)?;
        let resolved = self.resolve_path(&local.path)?;
        let rel = relative_path(&base_dir, &resolved).map_err(PackageManagerError::from)?;
        Ok(if rel.is_empty() { JsString::from(".") } else { rel })
    }

    pub fn parse_source(&self, source: &JsString) -> ParsedSource {
        if let Some(rest) = source.strip_prefix("npm:") {
            let spec = rest.trim();
            let (name, version) = parse_npm_spec(&spec);
            return ParsedSource::Npm(NpmSource {
                spec,
                name,
                range: node_version_range(version.as_ref()),
                pinned: is_exact_npm_version(version.as_ref()),
                version,
            });
        }
        if is_local_path(source) {
            return ParsedSource::Local(LocalSource {
                path: source.to_owned(),
            });
        }
        if let Some(git) = parse_git_url(source) {
            return ParsedSource::Git(git);
        }
        ParsedSource::Local(LocalSource {
            path: source.to_owned(),
        })
    }
}
