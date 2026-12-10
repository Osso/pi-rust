use super::*;

impl DefaultPackageManager {
    pub async fn update(&self, source: Option<&JsString>) -> Result<(), PackageManagerError> {
        let global_settings = self.settings.global_settings();
        let project_settings = self.settings.project_settings();
        let identity = source
            .map(|source| self.get_package_identity(source, None))
            .transpose()?;
        let mut matched = false;
        let mut update_sources = Vec::new();

        for (packages, scope) in [
            (&global_settings.packages, InstalledScope::User),
            (&project_settings.packages, InstalledScope::Project),
        ] {
            for package in packages {
                let source_str = package.source().to_owned();
                if let Some(identity) = identity.as_ref()
                    && self.get_package_identity(&source_str, Some(scope.into()))? != *identity
                {
                    continue;
                }
                matched = true;
                update_sources.push(ConfiguredUpdateSource {
                    source: source_str,
                    scope,
                });
            }
        }

        if let Some(source) = source
            && !matched
        {
            let mut configured = global_settings.packages.clone();
            configured.extend(project_settings.packages.clone());
            return Err(PackageManagerError::new(
                self.build_no_matching_package_message(source, &configured),
            ));
        }

        self.update_configured_sources(update_sources).await
    }

    pub(super) async fn update_configured_sources(
        &self,
        sources: Vec<ConfiguredUpdateSource>,
    ) -> Result<(), PackageManagerError> {
        if is_offline_mode_enabled() || sources.is_empty() {
            return Ok(());
        }

        let (npm_candidates, git_candidates) = self.collect_update_candidates(sources);
        let (user_updates, project_updates) = self.check_npm_candidates(npm_candidates).await?;
        let mut tasks: Vec<PackageUpdateTask> = Vec::new();
        for (updates, scope) in [
            (user_updates, InstalledScope::User),
            (project_updates, InstalledScope::Project),
        ] {
            if updates.is_empty() {
                continue;
            }
            let manager = self.clone();
            tasks.push(Box::pin(async move { manager.update_npm_batch(updates, scope).await }));
        }
        if !git_candidates.is_empty() {
            let manager = self.clone();
            tasks.push(Box::pin(
                async move { manager.update_git_candidates(git_candidates).await },
            ));
        }

        let limit = tasks.len();
        let tasks = tasks.into_iter().map(|task| move || task).collect();
        run_with_concurrency(tasks, limit).await.map(|_| ())
    }

    fn collect_update_candidates(
        &self,
        sources: Vec<ConfiguredUpdateSource>,
    ) -> (Vec<NpmUpdateTarget>, Vec<GitUpdateTarget>) {
        let mut npm_candidates = Vec::new();
        let mut git_candidates = Vec::new();
        for entry in sources {
            match self.parse_source(&entry.source) {
                ParsedSource::Npm(parsed) if !parsed.pinned => npm_candidates.push(NpmUpdateTarget {
                    source: entry.source,
                    scope: entry.scope,
                    parsed,
                }),
                ParsedSource::Git(parsed) => git_candidates.push(GitUpdateTarget {
                    source: entry.source,
                    scope: entry.scope,
                    parsed,
                }),
                _ => {}
            }
        }
        (npm_candidates, git_candidates)
    }

    async fn check_npm_candidates(
        &self,
        npm_candidates: Vec<NpmUpdateTarget>,
    ) -> Result<(Vec<NpmUpdateTarget>, Vec<NpmUpdateTarget>), PackageManagerError> {
        let npm_checks = npm_candidates
            .into_iter()
            .map(|entry| {
                let manager = self.clone();
                move || async move {
                    let should_update = manager.should_update_npm_source(&entry.parsed, entry.scope).await?;
                    Ok::<_, PackageManagerError>((entry, should_update))
                }
            })
            .collect::<Vec<_>>();
        let npm_results = run_with_concurrency(npm_checks, UPDATE_CHECK_CONCURRENCY).await?;
        let updates = npm_results
            .into_iter()
            .filter_map(|(entry, should_update)| should_update.then_some(entry));
        Ok(updates.partition(|entry| entry.scope == InstalledScope::User))
    }

    async fn update_git_candidates(&self, candidates: Vec<GitUpdateTarget>) -> Result<(), PackageManagerError> {
        let tasks = candidates
            .into_iter()
            .map(|entry| {
                let manager = self.clone();
                move || async move {
                    let message = js_format!("Updating {}...", entry.source);
                    manager
                        .with_progress(ProgressAction::Update, &entry.source, message, async {
                            manager.update_git(&entry.parsed, entry.scope.into()).await
                        })
                        .await
                }
            })
            .collect();
        run_with_concurrency(tasks, GIT_UPDATE_CONCURRENCY).await.map(|_| ())
    }

    pub(super) async fn should_update_npm_source(
        &self,
        source: &NpmSource,
        scope: InstalledScope,
    ) -> Result<bool, PackageManagerError> {
        let installed_path = self.get_managed_npm_install_path(source, scope.into())?;
        let installed_version = exists_sync(&installed_path)
            .then(|| Self::get_installed_npm_version(&installed_path))
            .flatten();
        let Some(installed_version) = installed_version else {
            return Ok(true);
        };
        let spec = if source.version.is_some() {
            &source.spec
        } else {
            &source.name
        };
        Ok(match self.get_latest_npm_version(spec, source.range.as_ref()).await {
            Ok(target) => version_is_greater(&target, &installed_version).unwrap_or(true),
            Err(_) => true,
        })
    }

    pub(super) async fn update_npm_batch(
        &self,
        sources: Vec<NpmUpdateTarget>,
        scope: InstalledScope,
    ) -> Result<(), PackageManagerError> {
        if sources.is_empty() {
            return Ok(());
        }
        let scope_name = match scope {
            InstalledScope::User => "user",
            InstalledScope::Project => "project",
        };
        let source_label = if sources.len() == 1 {
            sources[0].source.clone()
        } else {
            js_format!("{} npm packages", scope_name)
        };
        let message = if sources.len() == 1 {
            js_format!("Updating {}...", sources[0].source)
        } else {
            js_format!("Updating {} npm packages...", scope_name)
        };
        let specs: Vec<JsString> = sources
            .iter()
            .map(|entry| {
                if entry.parsed.version.is_some() {
                    entry.parsed.spec.clone()
                } else {
                    js_format!("{}@latest", entry.parsed.name)
                }
            })
            .collect();
        self.with_progress(ProgressAction::Update, &source_label, message, async {
            self.install_npm_batch(&specs, scope).await
        })
        .await
    }

    pub(super) async fn install_npm_batch(
        &self,
        specs: &[JsString],
        scope: InstalledScope,
    ) -> Result<(), PackageManagerError> {
        let install_root = self.get_npm_install_root(scope.into(), false)?;
        Self::ensure_npm_project(&install_root)?;
        let args = self.get_npm_install_args(specs, &install_root);
        self.run_npm_command(&args, None).await
    }

    pub async fn check_for_available_updates(&self) -> Result<Vec<PackageUpdate>, PackageManagerError> {
        if is_offline_mode_enabled() {
            return Ok(Vec::new());
        }
        let global_settings = self.settings.global_settings();
        let project_settings = self.settings.project_settings();
        let mut all_packages = Vec::new();
        for package in project_settings.packages {
            all_packages.push((package, SourceScope::Project));
        }
        for package in global_settings.packages {
            all_packages.push((package, SourceScope::User));
        }
        let package_sources = self.dedupe_packages(all_packages)?;

        let checks = package_sources
            .into_iter()
            .filter_map(|(package, scope)| scope.installed().map(|scope| (package, scope)))
            .map(|(package, scope)| {
                let manager = self.clone();
                move || async move { manager.check_package_update(&package, scope).await }
            })
            .collect::<Vec<_>>();
        let results = run_with_concurrency(checks, UPDATE_CHECK_CONCURRENCY).await?;
        Ok(results.into_iter().flatten().collect())
    }

    pub(super) async fn check_package_update(
        &self,
        package: &PackageSource,
        scope: InstalledScope,
    ) -> Result<Option<PackageUpdate>, PackageManagerError> {
        let source = package.source().to_owned();
        Ok(match self.parse_source(&source) {
            ParsedSource::Local(_) => None,
            ParsedSource::Npm(parsed) => {
                if parsed.pinned {
                    return Ok(None);
                }
                let installed_path = self.get_npm_install_path(&parsed, scope.into())?;
                if !exists_sync(&installed_path) {
                    return Ok(None);
                }
                self.npm_has_available_update(&parsed, &installed_path)
                    .await
                    .then_some(PackageUpdate {
                        source,
                        display_name: parsed.name,
                        update_type: PackageUpdateType::Npm,
                        scope,
                    })
            }
            ParsedSource::Git(parsed) => {
                if parsed.pinned {
                    return Ok(None);
                }
                let installed_path = self.get_git_install_path(&parsed, scope.into())?;
                if !exists_sync(&installed_path) {
                    return Ok(None);
                }
                self.git_has_available_update(&installed_path)
                    .await
                    .then_some(PackageUpdate {
                        source,
                        display_name: js_format!("{}/{}", parsed.host, parsed.path),
                        update_type: PackageUpdateType::Git,
                        scope,
                    })
            }
        })
    }
}
