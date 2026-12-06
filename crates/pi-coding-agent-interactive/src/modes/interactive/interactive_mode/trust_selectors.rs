use super::*;

impl InteractiveMode {
    pub(super) fn show_trust_selector(&self) {
        let session = self.session();
        let cwd = session.cwd().to_owned();
        let trust_store = ProjectTrustStore::new(session.agent_dir())
            .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
        let saved_decision = match trust_store.get_entry(&cwd) {
            Ok(decision) => decision,
            Err(error) => {
                self.show_error(error.message());
                return;
            }
        };
        let mode_id = self.ui_id.get();
        let options = TrustSelectorOptions {
            cwd,
            saved_decision,
            project_trusted: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::is_project_trusted),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let trust_store = ProjectTrustStore::new(mode.session().agent_dir())
                        .unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone()));
                    if let Err(error) = trust_store.set_many(&selection.updates) {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.restore_editor();
                    mode.show_status(&js_format!(
                        "Saved trust decision: {}. Restart pi for this to take effect.",
                        if selection.trusted { "trusted" } else { "untrusted" }
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(
            TrustSelectorComponent::new(options).unwrap_or_else(|error| throw_uncaught(ERROR, error.message().clone())),
        ));
    }

    pub(super) fn show_approval_selector(&self) {
        let mode_id = self.ui_id.get();
        let options = ApprovalSelectorOptions {
            current_preset: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_approval_preset),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let scope = match selection.scope {
                        crate::modes::interactive::components::approval_selector::ApprovalScope::Global => {
                            crate::core::settings_manager::SettingsScope::Global
                        }
                        crate::modes::interactive::components::approval_selector::ApprovalScope::Project => {
                            crate::core::settings_manager::SettingsScope::Project
                        }
                    };
                    mode.restore_editor();
                    if let Err(error) =
                        mode.settings_mut(|settings| settings.set_approval_preset(selection.preset, scope))
                    {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.show_status(&js_format!(
                        "Saved approval preset to {} settings. Restart pi for this to take effect.",
                        selection.scope.as_str()
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(ApprovalSelectorComponent::new(options)));
    }

    pub(super) fn update_bwrap_status_for_sandbox_profile(&self) {
        let profile =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_explicit_sandbox_profile);
        let profile = profile.filter(|profile| *profile != SandboxProfileName::FullAccess);
        let Some(profile) = profile else {
            self.set_extension_status(
                &JsString::from("bwrap"),
                Some(ExtensionStatus::Text(with_theme(|theme| {
                    theme.fg(ThemeColor::Muted, "bwrap: full access")
                }))),
            );
            return;
        };
        let bwrap_available = pi_js_compat::node_child_process::node_command("bwrap")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let text = if bwrap_available {
            with_theme(|theme| theme.fg(ThemeColor::Accent, &js_format!("bwrap: {}", profile.as_str())))
        } else {
            with_theme(|theme| theme.fg(ThemeColor::Error, "bwrap unavailable"))
        };
        self.set_extension_status(&JsString::from("bwrap"), Some(ExtensionStatus::Text(text)));
    }

    pub(super) fn show_sandbox_selector(&self) {
        let mode_id = self.ui_id.get();
        let options = SandboxSelectorOptions {
            current_profile: self.settings(
                pi_coding_agent_core::core::settings_manager::SettingsManager::get_configured_sandbox_profile,
            ),
            session_profile: self
                .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_session_sandbox_profile),
            on_select: Rc::new(move |selection| {
                with_mode(mode_id, |mode| {
                    let (profile, scope) = match selection {
                        SandboxSelectorSelection::Saved { profile, scope } => (
                            Some(profile),
                            match scope {
                                SandboxScope::Global => SandboxProfileScope::Global,
                                SandboxScope::Project => SandboxProfileScope::Project,
                                SandboxScope::Session => SandboxProfileScope::Session,
                            },
                        ),
                        SandboxSelectorSelection::Session { profile } => (profile, SandboxProfileScope::Session),
                    };
                    mode.restore_editor();
                    if let Err(error) = mode.session().set_sandbox_profile(profile, scope) {
                        mode.show_error(error.message());
                        return;
                    }
                    mode.update_bwrap_status_for_sandbox_profile();
                    mode.show_status(&js_format!(
                        "Saved sandbox profile {} to {} scope.",
                        profile.map_or("inherit", SandboxProfileName::as_str),
                        scope.as_str()
                    ));
                });
            }),
            on_cancel: cancel_restores_editor(mode_id),
        };
        self.show_selector(component(SandboxSelectorComponent::new(options)));
    }
}
