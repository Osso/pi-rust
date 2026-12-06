use super::*;

impl DefaultPackageManager {
    pub(super) fn get_npm_command(&self) -> Result<NpmCommand, PackageManagerError> {
        let Some(configured) = self.settings.get_npm_command() else {
            return Ok(NpmCommand {
                command: JsString::from("npm"),
                args: Vec::new(),
            });
        };
        if configured.is_empty() {
            return Ok(NpmCommand {
                command: JsString::from("npm"),
                args: Vec::new(),
            });
        }
        let command = configured[0].clone();
        if command.is_empty() {
            return Err(PackageManagerError::new(
                "Invalid npmCommand: first array entry must be a non-empty command",
            ));
        }
        Ok(NpmCommand {
            command,
            args: configured[1..].to_vec(),
        })
    }

    pub(super) fn get_package_manager_name(&self) -> Result<JsString, PackageManagerError> {
        let npm = self.get_npm_command()?;
        let mut command_parts = vec![npm.command];
        command_parts.extend(npm.args);
        let package_manager_command = command_parts.iter().rposition(|part| part == "--").map_or_else(
            || command_parts[0].clone(),
            |index| command_parts.get(index + 1).cloned().unwrap_or_default(),
        );
        Ok(package_manager_basename(&package_manager_command))
    }

    pub(super) async fn run_npm_command(
        &self,
        args: &[JsString],
        cwd: Option<&JsString>,
    ) -> Result<(), PackageManagerError> {
        let npm = self.get_npm_command()?;
        let mut full_args = npm.args;
        full_args.extend(args.iter().cloned());
        self.run_command(&npm.command, &full_args, cwd).await
    }

    pub(super) fn get_git_dependency_install_args(&self) -> Vec<JsString> {
        let configured = self.settings.get_npm_command();
        if configured.is_some_and(|command| !command.is_empty()) {
            return vec![JsString::from("install")];
        }
        vec![JsString::from("install"), JsString::from("--omit=dev")]
    }

    pub(super) fn run_npm_command_sync(&self, args: &[JsString]) -> Result<JsString, PackageManagerError> {
        let npm = self.get_npm_command()?;
        let mut full_args = npm.args;
        full_args.extend(args.iter().cloned());
        self.run_command_sync(&npm.command, &full_args)
    }

    pub(super) fn get_npm_install_args(&self, specs: &[JsString], install_root: &JsString) -> Vec<JsString> {
        let Ok(package_manager_name) = self.get_package_manager_name() else {
            return Vec::new();
        };
        if package_manager_name == "bun" {
            let mut args = vec![JsString::from("install")];
            args.extend(specs.iter().cloned());
            args.extend([
                JsString::from("--cwd"),
                install_root.to_owned(),
                JsString::from("--omit=peer"),
            ]);
            return args;
        }
        if package_manager_name == "pnpm" {
            let mut args = vec![JsString::from("install")];
            args.extend(specs.iter().cloned());
            args.extend([
                JsString::from("--prefix"),
                install_root.to_owned(),
                JsString::from("--config.auto-install-peers=false"),
                JsString::from("--config.strict-peer-dependencies=false"),
                JsString::from("--config.strict-dep-builds=false"),
            ]);
            return args;
        }
        let mut args = vec![JsString::from("install")];
        args.extend(specs.iter().cloned());
        args.extend([
            JsString::from("--prefix"),
            install_root.to_owned(),
            JsString::from("--legacy-peer-deps"),
        ]);
        args
    }

    pub(super) async fn install_npm(
        &self,
        source: &NpmSource,
        scope: SourceScope,
        temporary: bool,
    ) -> Result<(), PackageManagerError> {
        let install_root = self.get_npm_install_root(scope, temporary)?;
        self.ensure_npm_project(&install_root)?;
        let args = self.get_npm_install_args(std::slice::from_ref(&source.spec), &install_root);
        self.run_npm_command(&args, None).await
    }

    pub(super) async fn uninstall_npm(
        &self,
        source: &NpmSource,
        scope: SourceScope,
    ) -> Result<(), PackageManagerError> {
        let install_root = self.get_npm_install_root(scope, false)?;
        if !exists_sync(&install_root) {
            return Ok(());
        }
        let package_manager_name = self.get_package_manager_name()?;
        if package_manager_name == "bun" {
            return self
                .run_npm_command(
                    &[
                        JsString::from("uninstall"),
                        source.name.clone(),
                        JsString::from("--cwd"),
                        install_root,
                    ],
                    None,
                )
                .await;
        }
        let args = vec![
            JsString::from("uninstall"),
            source.name.clone(),
            JsString::from("--prefix"),
            install_root,
        ];
        self.run_npm_command(&args, None).await
    }

    pub(super) async fn install_git(&self, source: &GitSource, scope: SourceScope) -> Result<(), PackageManagerError> {
        let target_dir = self.get_git_install_path(source, scope)?;
        if exists_sync(&target_dir) {
            if let Some(reference) = &source.reference {
                return self
                    .ensure_git_ref(
                        &target_dir,
                        &[JsString::from("fetch"), JsString::from("origin"), reference.clone()],
                        &"FETCH_HEAD".into(),
                    )
                    .await;
            }
            let target = self.get_local_git_update_target(&target_dir).await?;
            return self
                .ensure_git_ref(&target_dir, &target.fetch_args, &target.reference)
                .await;
        }
        if let Some(git_root) = self.get_git_install_root(scope)? {
            self.ensure_git_ignore(&git_root)?;
        }
        std::fs::create_dir_all(encode_node_utf8(&node_dirname(&target_dir)))?;

        self.run_command(
            &"git".into(),
            &[JsString::from("clone"), source.repo.clone(), target_dir.clone()],
            None,
        )
        .await?;
        if let Some(reference) = &source.reference {
            self.run_command(
                &"git".into(),
                &[JsString::from("checkout"), reference.clone()],
                Some(&target_dir),
            )
            .await?;
        }
        let package_json_path = node_join(&target_dir, "package.json");
        if exists_sync(&package_json_path) {
            let args = self.get_git_dependency_install_args();
            self.run_npm_command(&args, Some(&target_dir)).await?;
        }
        Ok(())
    }

    pub(super) async fn update_git(&self, source: &GitSource, scope: SourceScope) -> Result<(), PackageManagerError> {
        let target_dir = self.get_git_install_path(source, scope)?;
        if !exists_sync(&target_dir) {
            return self.install_git(source, scope).await;
        }
        if let Some(reference) = &source.reference {
            return self
                .ensure_git_ref(
                    &target_dir,
                    &[JsString::from("fetch"), JsString::from("origin"), reference.clone()],
                    &"FETCH_HEAD".into(),
                )
                .await;
        }
        let target = self.get_local_git_update_target(&target_dir).await?;
        self.ensure_git_ref(&target_dir, &target.fetch_args, &target.reference)
            .await
    }

    pub(super) fn has_missing_git_dependencies(&self, target_dir: &JsString) -> Result<bool, PackageManagerError> {
        let package_json_path = node_join(target_dir, "package.json");
        if !exists_sync(&package_json_path) {
            return Ok(false);
        }
        let Ok(content) = std::fs::read(encode_node_utf8(&package_json_path)) else {
            return Ok(false);
        };
        let Ok(manifest) = js_json::parse_lossless(String::from_utf8_lossy(&content).as_ref()) else {
            return Ok(false);
        };
        let Some(JsValue::Object(dependencies)) = manifest.get("dependencies") else {
            return Ok(false);
        };
        let node_modules_dir = node_resolve(target_dir, "node_modules")?;
        let node_modules_prefix = js_format!("{}/", node_modules_dir.clone());
        for name in dependencies.keys() {
            let dependency_path = node_resolve(&node_modules_dir, name)?;
            if !dependency_path.starts_with(&node_modules_prefix) {
                continue;
            }
            if !exists_sync(&dependency_path) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn ensure_git_ref(
        &self,
        target_dir: &JsString,
        fetch_args: &[JsString],
        reference: &JsString,
    ) -> Result<(), PackageManagerError> {
        self.run_command(&"git".into(), fetch_args, Some(target_dir)).await?;

        let local_head = self
            .run_command_capture(
                &"git".into(),
                &[JsString::from("rev-parse"), JsString::from("HEAD")],
                Some(target_dir),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await?;
        let commit_ref = reference.clone() + "^{commit}";
        let target_head = self
            .run_command_capture(
                &"git".into(),
                &[JsString::from("rev-parse"), commit_ref.clone()],
                Some(target_dir),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await?;
        let current = local_head.trim() == target_head.trim();
        if current && !self.has_missing_git_dependencies(target_dir)? {
            return Ok(());
        }
        if !current {
            self.run_command(
                &"git".into(),
                &[JsString::from("reset"), JsString::from("--hard"), commit_ref],
                Some(target_dir),
            )
            .await?;
            // Clean untracked files (extensions should be pristine)
            self.run_command(
                &"git".into(),
                &[JsString::from("clean"), JsString::from("-fdx")],
                Some(target_dir),
            )
            .await?;
        }
        if exists_sync(&node_join(target_dir, "package.json")) {
            let args = self.get_git_dependency_install_args();
            self.run_npm_command(&args, Some(target_dir)).await?;
        }
        Ok(())
    }

    pub(super) async fn refresh_temporary_git_source(&self, source: &GitSource, source_str: &JsString) {
        if is_offline_mode_enabled() {
            return;
        }
        let message = js_format!("Refreshing {}...", source_str);
        let _ = self
            .with_progress(ProgressAction::Pull, source_str, message, async {
                self.update_git(source, SourceScope::Temporary).await
            })
            .await;
    }

    /// `removeGit`: a checkout that cannot be deleted fails the removal (`rmSync` with `force` ignores only absence).
    pub(super) fn remove_git(&self, source: &GitSource, scope: SourceScope) -> Result<(), PackageManagerError> {
        let target_dir = self.get_git_install_path(source, scope)?;
        if !exists_sync(&target_dir) {
            return Ok(());
        }
        std::fs::remove_dir_all(encode_node_utf8(&target_dir)).map_err(|error| {
            PackageManagerError::from(pi_js_compat::node_error::NativeNodeError::from(
                pi_js_compat::node_fs::node_rm_recursive_error_record(&error, &target_dir),
            ))
        })?;
        let git_root = self.get_git_install_root(scope)?;
        self.prune_empty_git_parents(&target_dir, git_root.as_ref());
        Ok(())
    }

    pub(super) fn prune_empty_git_parents(&self, target_dir: &JsString, install_root: Option<&JsString>) {
        let Some(install_root) = install_root else {
            return;
        };
        let resolved_root = resolve_input(install_root, install_root).unwrap_or_else(|_| install_root.to_owned());
        let mut current = node_dirname(target_dir);
        while current.starts_with(&resolved_root) && current != resolved_root {
            if !exists_sync(&current) {
                current = node_dirname(&current);
                continue;
            }
            let empty = std::fs::read_dir(encode_node_utf8(&current))
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            if !empty {
                break;
            }
            if std::fs::remove_dir_all(encode_node_utf8(&current)).is_err() {
                break;
            }
            current = node_dirname(&current);
        }
    }

    pub(super) fn ensure_npm_project(&self, install_root: &JsString) -> Result<(), PackageManagerError> {
        if !exists_sync(install_root) {
            std::fs::create_dir_all(encode_node_utf8(install_root))?;
        }
        mark_path_ignored_by_cloud_sync(install_root).map_err(|error| PackageManagerError::from(*error))?;
        self.ensure_git_ignore(install_root)?;
        let package_json_path = node_join(install_root, "package.json");
        if !exists_sync(&package_json_path) {
            let package_json = pi_js_compat::js_json!({"name": "pi-extensions", "private": true});
            std::fs::write(
                encode_node_utf8(&package_json_path),
                js_json::stringify_lossless_pretty(&package_json),
            )
            .map_err(|error| NativeNodeError::from(node_fs_error_record(&error, "open", &package_json_path)))?;
        }
        Ok(())
    }

    pub(super) fn ensure_git_ignore(&self, dir: &JsString) -> Result<(), PackageManagerError> {
        if !exists_sync(dir) {
            std::fs::create_dir_all(encode_node_utf8(dir))?;
        }
        let ignore_path = node_join(dir, ".gitignore");
        if !exists_sync(&ignore_path) {
            std::fs::write(encode_node_utf8(&ignore_path), "*\n!.gitignore\n")
                .map_err(|error| NativeNodeError::from(node_fs_error_record(&error, "open", &ignore_path)))?;
        }
        Ok(())
    }

    pub(super) fn get_npm_install_root(
        &self,
        scope: SourceScope,
        temporary: bool,
    ) -> Result<JsString, PackageManagerError> {
        if temporary {
            return self.get_temporary_dir(&"npm".into(), None, None);
        }
        if scope == SourceScope::Project {
            self.assert_project_trusted_for_scope(scope)?;
            return Ok(node_join(node_join(&self.cwd, &config::package_config().config_dir_name), "npm").clone());
        }
        Ok(node_join(&self.agent_dir, "npm"))
    }

    pub(super) fn get_global_npm_root(&self) -> Result<JsString, PackageManagerError> {
        let npm = self.get_npm_command()?;
        let mut command_parts = vec![npm.command.clone()];
        command_parts.extend(npm.args.clone());
        let command_key = JsString::join(command_parts, "\u{0}");
        {
            let cached = self.global_npm_root.lock().unwrap();
            if let Some((cached_key, root)) = cached.as_ref()
                && *cached_key == command_key
            {
                return Ok(root.clone());
            }
        }
        let root = if self.get_package_manager_name()? == "bun" {
            let bin_dir =
                self.run_npm_command_sync(&[JsString::from("pm"), JsString::from("bin"), JsString::from("-g")])?;
            node_join(node_dirname(bin_dir.trim()), "install/global/node_modules")
        } else {
            self.run_npm_command_sync(&[JsString::from("root"), JsString::from("-g")])?
                .trim()
                .to_owned()
        };
        *self.global_npm_root.lock().unwrap() = Some((command_key, root.clone()));
        Ok(root)
    }

    pub(super) fn get_pnpm_global_package_path(
        &self,
        package_name: &JsString,
    ) -> Result<Option<JsString>, PackageManagerError> {
        if self.get_package_manager_name()? != "pnpm" {
            return Ok(None);
        }
        let output = self.run_npm_command_sync(&[
            JsString::from("list"),
            JsString::from("-g"),
            JsString::from("--depth"),
            JsString::from("0"),
            JsString::from("--json"),
        ])?;
        let Ok(JsValue::Array(ref entries)) = js_json::parse_lossless(&output) else {
            return Ok(None);
        };
        for entry in entries {
            let path = entry
                .get("dependencies")
                .and_then(JsValue::as_object)
                .and_then(|dependencies| dependencies.get(package_name))
                .and_then(|dependency| dependency.get("path"))
                .and_then(JsValue::as_string);
            if let Some(path) = path {
                return Ok(Some(path.to_owned()));
            }
        }
        Ok(None)
    }

    pub(super) fn get_managed_npm_install_path(
        &self,
        source: &NpmSource,
        scope: SourceScope,
    ) -> Result<JsString, PackageManagerError> {
        if scope == SourceScope::Temporary {
            let root = self.get_temporary_dir(&"npm".into(), None, None)?;
            return Ok(node_join(node_join(&root, "node_modules"), &source.name).clone());
        }
        if scope == SourceScope::Project {
            self.assert_project_trusted_for_scope(scope)?;
            return Ok(node_join(
                node_join(
                    node_join(&self.cwd, &config::package_config().config_dir_name),
                    "npm/node_modules",
                ),
                &source.name,
            )
            .clone());
        }
        Ok(node_join(node_join(&self.agent_dir, "npm/node_modules"), &source.name).clone())
    }

    pub(super) fn get_legacy_global_npm_install_path(&self, source: &NpmSource) -> Option<JsString> {
        let pnpm_path = self.get_pnpm_global_package_path(&source.name).ok()?;
        pnpm_path.or_else(|| {
            self.get_global_npm_root()
                .ok()
                .map(|root| node_join(&root, &source.name))
        })
    }

    pub(super) fn get_npm_install_path(
        &self,
        source: &NpmSource,
        scope: SourceScope,
    ) -> Result<JsString, PackageManagerError> {
        let managed_path = self.get_managed_npm_install_path(source, scope)?;
        if scope != SourceScope::User || exists_sync(&managed_path) {
            return Ok(managed_path);
        }
        Ok(match self.get_legacy_global_npm_install_path(source) {
            Some(legacy) if exists_sync(&legacy) => legacy,
            _ => managed_path,
        })
    }

    pub(super) fn get_git_install_path(
        &self,
        source: &GitSource,
        scope: SourceScope,
    ) -> Result<JsString, PackageManagerError> {
        if scope == SourceScope::Temporary {
            return self.get_temporary_dir(
                &js_format!("git-{}", source.host),
                Some(&source.path),
                source.reference.as_ref(),
            );
        }
        let install_root = self
            .get_git_install_root(scope)?
            .ok_or_else(|| PackageManagerError::new("Missing git install root"))?;
        self.resolve_managed_path(&install_root, &[&source.host, &source.path])
    }

    pub(super) fn get_git_install_root(&self, scope: SourceScope) -> Result<Option<JsString>, PackageManagerError> {
        if scope == SourceScope::Temporary {
            return Ok(None);
        }
        if scope == SourceScope::Project {
            self.assert_project_trusted_for_scope(scope)?;
            return Ok(Some(
                node_join(node_join(&self.cwd, &config::package_config().config_dir_name), "git").clone(),
            ));
        }
        Ok(Some(node_join(&self.agent_dir, "git")))
    }

    pub(super) fn get_temporary_dir(
        &self,
        prefix: &JsString,
        suffix: Option<&JsString>,
        reference: Option<&JsString>,
    ) -> Result<JsString, PackageManagerError> {
        let temp_folder = get_extension_temp_folder(&self.agent_dir)?;
        let root = self.resolve_managed_path(&temp_folder, &[prefix])?;
        let suffix = suffix.cloned().unwrap_or_default();
        let reference = reference.filter(|reference| !reference.is_empty());
        let hash_input = match reference {
            Some(reference) => js_format!("{}-{}@{}", prefix, suffix, reference),
            None => js_format!("{}-{}", prefix, suffix),
        };
        let mut hasher = Sha256::new();
        hasher.update(encode_node_utf8(&hash_input).as_bytes());
        let hash = JsString::from(format!("{:x}", hasher.finalize()));
        let hash = hash.slice(0, 8);
        self.resolve_managed_path(&root, &[&hash, &suffix])
    }

    pub(super) fn resolve_managed_path(
        &self,
        root: &JsString,
        parts: &[&JsString],
    ) -> Result<JsString, PackageManagerError> {
        let resolved_root = resolve_input(root, root)?;
        let resolved_path = parts
            .iter()
            .fold(resolved_root.clone(), |path, part| node_join(path, *part));
        let resolved_path = resolve_input(&resolved_path, &resolved_root)?;
        if resolved_path != resolved_root
            && !resolved_path.starts_with(&js_format!("{}{}", resolved_root, std::path::MAIN_SEPARATOR))
        {
            return Err(PackageManagerError::new(js_format!(
                "Refusing to use path outside package install root: {}",
                resolved_path
            )));
        }
        Ok(resolved_path)
    }

    pub(super) fn get_base_dir_for_scope(&self, scope: SourceScope) -> Result<JsString, PackageManagerError> {
        if scope == SourceScope::Project {
            self.assert_project_trusted_for_scope(scope)?;
            return Ok(node_join(&self.cwd, &config::package_config().config_dir_name).clone());
        }
        if scope == SourceScope::User {
            return Ok(self.agent_dir.clone());
        }
        Ok(self.cwd.clone())
    }

    pub(super) fn resolve_path(&self, input: &JsString) -> Result<JsString, PackageManagerError> {
        resolve_input(input, &self.cwd)
    }
}
