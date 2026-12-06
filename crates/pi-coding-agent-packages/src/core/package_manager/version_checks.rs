use super::*;

impl DefaultPackageManager {
    pub(super) fn installed_npm_matches_configured_version(
        &self,
        source: &NpmSource,
        installed_path: &JsString,
    ) -> bool {
        let Some(installed_version) = self.get_installed_npm_version(installed_path) else {
            return false;
        };
        match source.range.as_ref() {
            Some(range) => installed_version_satisfies(&installed_version, range),
            None => true,
        }
    }

    pub(super) async fn npm_has_available_update(&self, source: &NpmSource, installed_path: &JsString) -> bool {
        if is_offline_mode_enabled() {
            return false;
        }
        let Some(installed_version) = self.get_installed_npm_version(installed_path) else {
            return false;
        };
        let spec = if source.version.is_some() {
            &source.spec
        } else {
            &source.name
        };
        match self.get_latest_npm_version(spec, source.range.as_ref()).await {
            Ok(target) => version_is_greater(&target, &installed_version).unwrap_or(false),
            Err(_) => false,
        }
    }

    pub(super) fn get_installed_npm_version(&self, installed_path: &JsString) -> Option<JsString> {
        let package_json_path = node_join(installed_path, "package.json");
        if !exists_sync(&package_json_path) {
            return None;
        }
        let content = std::fs::read(encode_node_utf8(&package_json_path)).ok()?;
        let parsed: JsValue = js_json::parse_lossless(String::from_utf8_lossy(&content).as_ref()).ok()?;
        parsed.get("version").and_then(JsValue::as_string).cloned()
    }

    pub(super) async fn get_latest_npm_version(
        &self,
        package_spec: &JsString,
        range: Option<&JsString>,
    ) -> Result<JsString, PackageManagerError> {
        let npm = self.get_npm_command()?;
        let mut args = npm.args.clone();
        args.extend([
            JsString::from("view"),
            package_spec.to_owned(),
            JsString::from("version"),
            JsString::from("--json"),
        ]);
        let stdout = self
            .run_command_capture(&npm.command, &args, Some(&self.cwd), Some(NETWORK_TIMEOUT_MS), &[])
            .await?;
        let raw = stdout.trim();
        if raw.is_empty() {
            return Err(PackageManagerError::new("Empty response from npm view"));
        }
        let parsed: JsValue = js_json::parse_lossless(raw).map_err(|error| {
            PackageManagerError::new(js_format!("Invalid JSON response from npm view: {}", error.message()))
        })?;
        if let Some(version) = parsed.as_string() {
            return Ok(version.to_owned());
        }
        if let Some(entries) = parsed.as_array() {
            let versions: Vec<JsString> = entries
                .iter()
                .filter_map(JsValue::as_string)
                .filter(|version| !version.is_empty())
                .cloned()
                .collect();
            let latest = match range {
                Some(range) => max_satisfying(&versions, range),
                None => highest_version(&versions)?,
            };
            if let Some(latest) = latest {
                return Ok(latest);
            }
        }
        Err(PackageManagerError::new("Unexpected response from npm view"))
    }

    pub(super) async fn git_has_available_update(&self, installed_path: &JsString) -> bool {
        if is_offline_mode_enabled() {
            return false;
        }
        let local_head = self
            .run_command_capture(
                &"git".into(),
                &[JsString::from("rev-parse"), JsString::from("HEAD")],
                Some(installed_path),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await;
        let remote_head = self.get_remote_git_head(installed_path).await;
        match (local_head, remote_head) {
            (Ok(local), Ok(remote)) => local.trim() != remote.trim(),
            _ => false,
        }
    }

    pub(super) async fn get_remote_git_head(&self, installed_path: &JsString) -> Result<JsString, PackageManagerError> {
        if let Some(upstream_ref) = self.get_git_upstream_ref(installed_path).await {
            let remote_head = self
                .run_git_remote_command(
                    installed_path,
                    &[JsString::from("ls-remote"), JsString::from("origin"), upstream_ref],
                )
                .await?;
            if let Some(commit) = first_remote_commit(&remote_head) {
                return Ok(commit);
            }
        }
        let remote_head = self
            .run_git_remote_command(
                installed_path,
                &[
                    JsString::from("ls-remote"),
                    JsString::from("origin"),
                    JsString::from("HEAD"),
                ],
            )
            .await?;
        first_remote_head(&remote_head).ok_or_else(|| PackageManagerError::new("Failed to determine remote HEAD"))
    }

    pub(super) async fn get_local_git_update_target(
        &self,
        installed_path: &JsString,
    ) -> Result<GitUpdateTargetSpec, PackageManagerError> {
        let upstream = self
            .run_command_capture(
                &"git".into(),
                &[
                    JsString::from("rev-parse"),
                    JsString::from("--abbrev-ref"),
                    JsString::from("@{upstream}"),
                ],
                Some(installed_path),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await;
        if let Ok(upstream) = upstream {
            let trimmed_upstream = upstream.trim();
            if let Some(branch) = trimmed_upstream.strip_prefix("origin/") {
                if branch.is_empty() {
                    return Err(PackageManagerError::new("Missing upstream branch name"));
                }
                let head = self
                    .run_command_capture(
                        &"git".into(),
                        &[JsString::from("rev-parse"), JsString::from("@{upstream}")],
                        Some(installed_path),
                        Some(NETWORK_TIMEOUT_MS),
                        &[],
                    )
                    .await?;
                let _ = head;
                return Ok(GitUpdateTargetSpec {
                    reference: JsString::from("@{upstream}"),
                    fetch_args: vec![
                        JsString::from("fetch"),
                        JsString::from("--prune"),
                        JsString::from("--no-tags"),
                        JsString::from("origin"),
                        js_format!("+refs/heads/{}:refs/remotes/origin/{}", branch, branch),
                    ],
                });
            }
        }

        self.get_origin_head_update_target(installed_path).await
    }

    pub(super) async fn get_origin_head_update_target(
        &self,
        installed_path: &JsString,
    ) -> Result<GitUpdateTargetSpec, PackageManagerError> {
        let _ = self
            .run_command(
                &"git".into(),
                &[
                    JsString::from("remote"),
                    JsString::from("set-head"),
                    JsString::from("origin"),
                    JsString::from("-a"),
                ],
                Some(installed_path),
            )
            .await;
        let head = self
            .run_command_capture(
                &"git".into(),
                &[JsString::from("rev-parse"), JsString::from("origin/HEAD")],
                Some(installed_path),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await?;
        let origin_head_ref = self
            .run_command_capture(
                &"git".into(),
                &[
                    JsString::from("symbolic-ref"),
                    JsString::from("refs/remotes/origin/HEAD"),
                ],
                Some(installed_path),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await
            .unwrap_or_default();
        let branch = origin_head_ref
            .trim()
            .strip_prefix("refs/remotes/origin/")
            .unwrap_or_default()
            .to_owned();
        if branch.is_empty() {
            let _ = head;
            return Ok(GitUpdateTargetSpec {
                reference: JsString::from("origin/HEAD"),
                fetch_args: vec![
                    JsString::from("fetch"),
                    JsString::from("--prune"),
                    JsString::from("--no-tags"),
                    JsString::from("origin"),
                    JsString::from("+HEAD:refs/remotes/origin/HEAD"),
                ],
            });
        }
        let _ = head;
        Ok(GitUpdateTargetSpec {
            reference: JsString::from("origin/HEAD"),
            fetch_args: vec![
                JsString::from("fetch"),
                JsString::from("--prune"),
                JsString::from("--no-tags"),
                JsString::from("origin"),
                js_format!("+refs/heads/{}:refs/remotes/origin/{}", branch, branch),
            ],
        })
    }

    pub(super) async fn get_git_upstream_ref(&self, installed_path: &JsString) -> Option<JsString> {
        let upstream = self
            .run_command_capture(
                &"git".into(),
                &[
                    JsString::from("rev-parse"),
                    JsString::from("--abbrev-ref"),
                    JsString::from("@{upstream}"),
                ],
                Some(installed_path),
                Some(NETWORK_TIMEOUT_MS),
                &[],
            )
            .await
            .ok()?;
        let branch = upstream.trim().strip_prefix("origin/")?;
        (!branch.is_empty()).then(|| js_format!("refs/heads/{}", branch))
    }

    pub(super) async fn run_git_remote_command(
        &self,
        installed_path: &JsString,
        args: &[JsString],
    ) -> Result<JsString, PackageManagerError> {
        self.run_command_capture(
            &"git".into(),
            args,
            Some(installed_path),
            Some(NETWORK_TIMEOUT_MS),
            &[(String::from("GIT_TERMINAL_PROMPT"), JsString::from("0"))],
        )
        .await
    }
}
