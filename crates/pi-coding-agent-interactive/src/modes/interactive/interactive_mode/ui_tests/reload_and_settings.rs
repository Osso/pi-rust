use super::*;

mod reload_fixture {
    use crate::core::extensions::types::LoadExtensionsResult;
    use crate::core::resource_loader::*;
    use pi_ai::request::BoxFuture;
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;
    use tokio::sync::Notify;

    pub(super) struct HeldReloadLoader {
        pub entered: Notify,
        pub release: Notify,
        error: Option<JsString>,
        inner: StaticResourceLoader,
    }

    impl HeldReloadLoader {
        pub(super) fn new(error: Option<JsString>) -> Arc<Self> {
            Arc::new(Self {
                entered: Notify::new(),
                release: Notify::new(),
                error,
                inner: StaticResourceLoader::default(),
            })
        }
    }

    impl ResourceLoader for HeldReloadLoader {
        fn get_extensions(&self) -> LoadExtensionsResult {
            self.inner.get_extensions()
        }
        fn get_skills(&self) -> LoadedSkills {
            self.inner.get_skills()
        }
        fn get_prompts(&self) -> LoadedPrompts {
            self.inner.get_prompts()
        }
        fn get_themes(&self) -> LoadedThemes {
            self.inner.get_themes()
        }
        fn get_agents_files(&self) -> LoadedAgentsFiles {
            self.inner.get_agents_files()
        }
        fn get_agents_files_for_cwd(&self, cwd: &JsString) -> Result<LoadedAgentsFiles, JsString> {
            self.inner.get_agents_files_for_cwd(cwd)
        }
        fn get_rules_files(&self) -> LoadedRulesFiles {
            self.inner.get_rules_files()
        }
        fn get_rules_content(&self) -> Option<JsString> {
            self.inner.get_rules_content()
        }
        fn get_system_prompt(&self) -> Option<JsString> {
            self.inner.get_system_prompt()
        }
        fn get_append_system_prompt(&self) -> Vec<JsString> {
            self.inner.get_append_system_prompt()
        }
        fn extend_resources(&self, paths: ResourceExtensionPaths) -> Result<(), JsString> {
            self.inner.extend_resources(paths)
        }
        fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
            Box::pin(async {
                self.entered.notify_one();
                self.release.notified().await;
                self.error.clone().map_or(Ok(()), Err)
            })
        }
        fn reload_with_options(&self, _: Option<ResolveProjectTrust>) -> BoxFuture<'_, Result<(), JsString>> {
            self.reload()
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_reload_body_renders_success_and_preserves_raw_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let raw_failure = JsString::from_utf16(vec![102, 97, 105, 108, 32, 0xd800]);
            for error in [None, Some(raw_failure)] {
                let loader = reload_fixture::HeldReloadLoader::new(error.clone());
                let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader.clone(), None).await;
                mode.bind_extensions().await.unwrap();
                mode.default_editor.borrow_mut().set_padding_x(1);
                mode.default_editor.borrow_mut().set_autocomplete_max_visible(5);
                mode.ui.set_show_hardware_cursor(false);
                mode.ui.set_clear_on_shrink(false);
                mode.editor().borrow_mut().set_text(&"unfinished draft".into()).unwrap();
                mode.settings_mut(|settings| {
                    settings.set_editor_padding_x(7.0);
                    settings.set_autocomplete_max_visible(9.0);
                    settings.set_show_hardware_cursor(true);
                    settings.set_clear_on_shrink(true);
                });
                let reload = tokio::task::spawn_local({
                    let mode = mode.clone();
                    async move { mode.handle_reload_command().await }
                });
                tokio::time::timeout(Duration::from_secs(5), loader.entered.notified())
                    .await
                    .unwrap();
                let loading = JsString::join(mode.editor_container.borrow_mut().render(80), "\n");
                let loading = pi_tui::utils::strip_terminal_sequences(&loading);
                assert!(loading.contains("Reloading keybindings, extensions, skills, prompts, themes..."));
                assert!(!loading.contains("unfinished draft"));
                loader.release.notify_one();
                tokio::time::timeout(Duration::from_secs(5), reload)
                    .await
                    .unwrap()
                    .unwrap();

                let chat = chat_text(&mode);
                let success = "Reloaded keybindings, extensions, skills, prompts, themes";
                let (padding, visible, enabled) = if let Some(error) = error {
                    let expected = JsString::from("Error: Reload failed: ") + &error;
                    assert!(chat.split('\n').any(|line| line.trim() == expected), "{chat:?}");
                    assert!(!chat.contains(success), "{chat:?}");
                    (1, 5, false)
                } else {
                    assert!(chat.split('\n').any(|line| line.trim() == success), "{chat:?}");
                    assert!(!chat.contains("Reload failed:"), "{chat:?}");
                    (3, 9, true)
                };
                assert_eq!(mode.default_editor.borrow().get_padding_x(), padding);
                assert_eq!(mode.default_editor.borrow().get_autocomplete_max_visible(), visible);
                assert_eq!(mode.ui.get_show_hardware_cursor(), enabled);
                assert_eq!(mode.ui.get_clear_on_shrink(), enabled);
                let editor = JsString::join(mode.editor_container.borrow_mut().render(80), "\n");
                let editor = pi_tui::utils::strip_terminal_sequences(&editor);
                assert!(editor.contains("unfinished draft"), "{editor:?}");
                assert!(!editor.contains("Reloading keybindings"), "{editor:?}");
                mode.stop().unwrap();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reload_restores_output_padding_from_settings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_output_pad(0));
            assert_eq!(mode.output_pad(), 1);

            let restored = AtomicBool::new(false);
            mode.restore_chat_before_reload_start(&restored);

            assert_eq!(mode.output_pad(), 0);
            assert!(restored.load(Ordering::SeqCst));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn runtime_diagnostics_are_reported_once_after_session_rebind() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let diagnostics = vec![
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "error".to_owned(),
                    message: "runtime error".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "warning".to_owned(),
                    message: "runtime warning".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "warning".to_owned(),
                    message: "runtime warning".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "info".to_owned(),
                    message: "runtime info".into(),
                },
            ];
            let expected_diagnostics = diagnostics.clone();
            let setup = TestModeSetup {
                runtime_diagnostics: diagnostics,
                ..Default::default()
            };
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;

            mode.runtime.new_session(Default::default()).await.unwrap();
            assert_eq!(mode.runtime.diagnostics(), expected_diagnostics);
            assert!(
                mode.runtime.take_unreported_diagnostics().is_empty(),
                "the successful rebind should consume runtime diagnostics"
            );
            let first_output = JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
                .to_utf8()
                .expect("fixture output is UTF-8");
            assert!(first_output.contains("Error: runtime error"), "{first_output}");
            assert_eq!(
                first_output.matches("Warning: runtime warning").count(),
                1,
                "{first_output}"
            );
            assert!(first_output.contains("runtime info"), "{first_output}");

            mode.runtime.new_session(Default::default()).await.unwrap();
            let second_output = JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
                .to_utf8()
                .expect("fixture output is UTF-8");
            assert!(!second_output.contains("runtime error"), "{second_output}");
            assert!(!second_output.contains("runtime warning"), "{second_output}");
            assert!(!second_output.contains("runtime info"), "{second_output}");
            mode.ui.stop().unwrap();
        })
        .await;
}

pub(in super::super) async fn bind_test_extension_context() -> (
    Rc<InteractiveMode>,
    crate::core::extensions::ExtensionContext,
    tempfile::TempDir,
) {
    let (mode, _terminal, _faux, temp) = build_mode().await;
    mode.bind_extensions().await.unwrap();
    let context = mode.session().extension_runner().create_context();
    (mode, context, temp)
}

#[tokio::test]
async fn extension_status_is_visible_to_the_footer_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let footer_data = ctx.footer_data().unwrap().unwrap();
            let ui = ctx.ui().unwrap();
            let key = JsString::from("build");
            let status = || footer_data.get_extension_statuses().unwrap().get(&key).cloned();

            assert_eq!(status(), None);
            ui.set_status(&key, Some(ExtensionStatus::Text("Ready".into())))
                .unwrap();
            assert_eq!(status(), Some("Ready".into()));
            ui.set_status(&key, None).unwrap();
            assert_eq!(status(), None);

            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_editor_text_reads_set_and_paste_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            mode.editor().borrow_mut().set_text(&"draft".into()).unwrap();
            ui.set_editor_text(&"Review current changes".into()).unwrap();
            let replaced = ui.get_editor_text().unwrap();

            mode.editor().borrow_mut().set_text(&"draft: ".into()).unwrap();
            ui.paste_to_editor(&"pasted text".into()).unwrap();
            let pasted = ui.get_editor_text().unwrap();

            assert_eq!([replaced, pasted], ["Review current changes", "draft: pasted text"]);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_editor_factory_can_be_wrapped_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            assert!(ui.get_editor_component().is_none());
            ui.set_editor_component(Some(Arc::new(|_, _, _| Rc::new(RefCell::new(TestEditorComponent)))));

            let base = ui.get_editor_component().expect("installed editor factory");
            ui.set_editor_component(Some(Arc::new(move |tui, theme, keys| base(tui, theme, keys))));
            assert_eq!(mode.editor().borrow_mut().render(60), ["custom-editor"]);

            ui.set_editor_component(None);
            assert!(ui.get_editor_component().is_none());
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_tools_expansion_is_visible_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            assert!(!ui.get_tools_expanded());
            ui.set_tools_expanded(true);
            assert!(ui.get_tools_expanded());
            ui.set_tools_expanded(false);
            assert!(!ui.get_tools_expanded());
            mode.stop().unwrap();
        })
        .await;
}

/// Turning auto-compaction on in /settings writes the global value; when a trusted project keeps
/// it off, the footer shows the effective value, without "(auto)" (QA round 23).
#[tokio::test]
async fn auto_compact_toggle_footer_shows_the_effective_project_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            std::fs::write(
                agent_dir.path().join("settings.json"),
                r#"{"compaction":{"enabled":true}}"#,
            )
            .unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(
                cwd.path().join(".pi/settings.json"),
                r#"{"compaction":{"enabled":false}}"#,
            )
            .unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            assert!(!mode.session().auto_compaction_enabled());

            mode.apply_auto_compact_setting(true);

            assert!(!mode.session().auto_compaction_enabled());
            let footer =
                pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(!footer.to_utf8_lossy().contains("(auto)"), "{}", footer.to_utf8_lossy());
            mode.stop().unwrap();
        })
        .await;
}

/// A /settings change that a trusted project value overrides is saved globally, but the row, the
/// side effect and a notice follow the project value (QA round 100; Supervisor-approved 2026-12-09).
#[tokio::test]
async fn settings_row_overridden_by_the_project_keeps_the_effective_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let both = r#"{"terminal":{"showTerminalProgress":true}}"#;
            std::fs::write(agent_dir.path().join("settings.json"), both).unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(cwd.path().join(".pi/settings.json"), both).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Terminal progress"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            let row = selector
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"))
                .expect("selected row");
            assert!(row.contains("true"), "{row:?}");
            let global = settings_file(&mode, agent_dir.path());
            assert_eq!(global["terminal"]["showTerminalProgress"], serde_json::json!(false));
            assert!(mode.settings(SettingsManager::get_show_terminal_progress));
            assert!(!terminal.borrow().progress.contains(&false), "progress was not cleared");
            let chat = chat_text(&mode).to_utf8_lossy();
            assert!(
                chat.contains(
                    "Saved globally, but terminal.showTerminalProgress in the project's .pi/settings.json still applies"
                ),
                "{chat}"
            );
            mode.stop().unwrap();
        })
        .await;
}

/// A /settings row change whose save fails warns at once instead of looking saved until
/// the next /reload (QA round 125).
#[tokio::test]
async fn settings_row_change_warns_when_the_save_fails() {
    use std::os::unix::fs::PermissionsExt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let original = r#"{"quietStartup":false}"#;
            std::fs::write(agent_dir.path().join("settings.json"), original).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let read_only = std::fs::Permissions::from_mode(0o500);
            std::fs::set_permissions(agent_dir.path(), read_only).unwrap();

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Quiet startup"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            std::fs::set_permissions(agent_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let on_disk = std::fs::read_to_string(agent_dir.path().join("settings.json")).unwrap();
            assert_eq!(on_disk, original);
            let chat = chat_text(&mode).to_utf8_lossy();
            assert!(chat.contains("(save, global settings)"), "{chat}");
            assert!(chat.contains("EACCES"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

/// A /settings row change while settings.json is invalid applies for this run, leaves the file
/// as it is and warns at once that it was not saved (QA r144 EEB-3, decided 2026-12-11).
#[tokio::test]
async fn settings_row_change_warns_when_the_settings_file_is_invalid() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let broken = r#"{"quietStartup":false, BROKEN"#;
            let settings_path = agent_dir.path().join("settings.json");
            std::fs::write(&settings_path, broken).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Quiet startup"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            assert!(mode.settings(SettingsManager::get_quiet_startup));
            assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), broken);
            let warning = JsString::from(format!(
                "Warning: (save, global settings) Settings not saved: {} is invalid; the change applies only to this run",
                settings_path.display()
            ));
            let lines = mode.chat_container.borrow_mut().render(512);
            let visible: Vec<_> = lines
                .iter()
                .map(|line| pi_tui::utils::strip_terminal_sequences(line).trim())
                .collect();
            assert_eq!(visible.iter().filter(|line| **line == warning).count(), 1, "{visible:?}");
            mode.stop().unwrap();
        })
        .await;
}

/// Hide thinking follows the same rule: a project `hideThinkingBlock` keeps applying after a
/// /settings change, which is still saved globally (verifier follow-up to QA round 100).
#[tokio::test]
async fn hide_thinking_row_overridden_by_the_project_keeps_the_effective_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let both = r#"{"hideThinkingBlock":true}"#;
            std::fs::write(agent_dir.path().join("settings.json"), both).unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(cwd.path().join(".pi/settings.json"), both).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Hide thinking"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            let row = selector
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"))
                .expect("selected row");
            assert!(row.contains("Hide thinking") && row.contains("true"), "{row:?}");
            assert_eq!(
                settings_file(&mode, agent_dir.path())["hideThinkingBlock"],
                serde_json::json!(false)
            );
            assert!(mode.interaction.hide_thinking_block.get(), "thinking stays hidden");
            assert!(
                chat_text(&mode)
                    .to_utf8_lossy()
                    .contains("hideThinkingBlock in the project's .pi/settings.json still applies")
            );
            mode.stop().unwrap();
        })
        .await;
}

/// /reload shows settings file errors, like startup (settings-manager.md: the removed
/// `thresholdPercent` names `thresholdTokens` on reload; QA round 23).
#[tokio::test]
async fn reload_shows_settings_file_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            mode.bind_extensions().await.unwrap();
            std::fs::write(
                agent_dir.path().join("settings.json"),
                r#"{"compaction":{"thresholdPercent":64}}"#,
            )
            .unwrap();
            mode.handle_reload_command().await;

            let lines = mode.chat_container.borrow_mut().render(512);
            let visible: Vec<_> = lines
                .iter()
                .map(|line| pi_tui::utils::strip_terminal_sequences(line).trim())
                .collect();
            let expected = JsString::from(
                "Warning: (reload, global settings) compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens",
            );
            assert!(visible.contains(&expected), "{visible:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn reload_warns_with_node_fs_error_for_readonly_trust_store() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (initial, terminal, _faux, temp) = build_mode().await;
            let mode = InteractiveMode::new(
                initial.runtime.clone(),
                InteractiveModeOptions {
                    auto_trust_on_reload_cwd: Some(initial.cwd()),
                    ..Default::default()
                },
                Some(terminal),
            )
            .unwrap();
            mode.settings_mut(|settings| settings.set_project_trusted(true));
            mode.bind_extensions().await.unwrap();

            fs::create_dir_all(temp.path().join(".pi/skills")).unwrap();
            let trust_path = temp.path().join("trust.json");
            fs::write(&trust_path, "{}\n").unwrap();
            fs::set_permissions(&trust_path, fs::Permissions::from_mode(0o444)).unwrap();
            mode.handle_reload_command().await;

            let expected = JsString::from(format!(
                "Warning: Could not save project trust after reload: EACCES: permission denied, open '{}'",
                trust_path.display()
            ));
            let lines = mode.chat_container.borrow_mut().render(512);
            let visible: Vec<_> = lines
                .iter()
                .map(|line| pi_tui::utils::strip_terminal_sequences(line).trim())
                .collect();
            assert!(visible.contains(&expected), "{visible:?}");
            assert_eq!(fs::read_to_string(&trust_path).unwrap(), "{}\n");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cycle_model_with_no_alternative_reports_scoped_model_guidance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let only_model = mode
                .session()
                .model_registry()
                .find("faux", "faux-1")
                .expect("fixture model");
            mode.session()
                .set_scoped_models(vec![crate::core::model_resolver::ScopedModel {
                    model: only_model,
                    thinking_level: None,
                }]);

            mode.cycle_model(CycleDirection::Forward).await;

            let chat = chat_text(&mode);
            assert!(
                chat.contains("No other model in scope; use /scoped-models to choose models to cycle"),
                "{chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}
