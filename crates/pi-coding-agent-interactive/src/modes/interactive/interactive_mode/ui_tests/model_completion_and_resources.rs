use super::*;

#[tokio::test(flavor = "current_thread")]
async fn model_argument_completions_promote_the_exact_provider_reference() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let base = mode
                .session()
                .model_registry()
                .find("faux", "faux-1")
                .expect("fixture model");
            let mut codex = base;
            codex.provider = "openai-codex".into();
            codex.id = "gpt-5.4".into();
            let mut openai = codex.clone();
            openai.provider = "openai".into();
            let mut proxy = codex.clone();
            proxy.provider = "openrouter".into();
            proxy.id = "openai/gpt-5.4".into();

            let completions = model_argument_completions(&[codex, openai, proxy], &JsString::from("openai/gpt-5.4"))
                .expect("model matches");

            assert_eq!(completions[0].value, "openai/gpt-5.4");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn model_completions_and_exact_lookup_share_selectable_models() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let models_path = temp.path().join("models.json");
            std::fs::write(&models_path, model_completion_fixture_config(&[]).to_string()).unwrap();
            let registry = ModelRegistry::create(
                AuthStorage::in_memory([] as [(&str, Value); 0]),
                Some(models_path.display().to_string().into()),
            )
            .unwrap();
            let blocked_model = registry.find("faux", "faux-2").unwrap();
            let enabled_model = registry.find("faux", "faux-1").unwrap();
            std::fs::write(&models_path, model_completion_fixture_config(&["faux-2"]).to_string()).unwrap();
            registry.refresh().unwrap();

            let setup = TestModeSetup {
                model_registry: Some(registry),
                ..Default::default()
            };
            let (mode, _terminal, _faux, _mode_temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;
            let provider = mode.create_base_autocomplete_provider();

            let available_candidates = mode.get_model_candidates().unwrap();
            assert_eq!(
                available_candidates
                    .iter()
                    .map(|model| model.id.as_str())
                    .collect::<Vec<_>>(),
                ["faux-1"]
            );
            assert_eq!(read_model_fixture_completions(provider.clone()).await, ["faux-1"]);

            let mut stale_name_model = enabled_model.clone();
            stale_name_model.name = "Stale scoped value".into();
            let mut missing_model = enabled_model.clone();
            missing_model.id = "stale-model".into();
            missing_model.name = "Stale scoped value".into();
            mode.session().set_scoped_models(vec![
                crate::core::model_resolver::ScopedModel {
                    model: blocked_model,
                    thinking_level: None,
                },
                crate::core::model_resolver::ScopedModel {
                    model: stale_name_model,
                    thinking_level: None,
                },
                crate::core::model_resolver::ScopedModel {
                    model: missing_model,
                    thinking_level: None,
                },
            ]);
            let scoped_candidates = mode.get_model_candidates().unwrap();
            let scoped_ids = scoped_candidates
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(scoped_ids, ["faux-1"]);
            assert_eq!(scoped_candidates[0].name, "Faux Model");
            assert_eq!(read_model_fixture_completions(provider).await, ["faux-1"]);
            assert!(
                crate::core::model_resolver::find_exact_model_reference_match(
                    &JsString::from("faux/faux-2"),
                    &scoped_candidates
                )
                .is_none()
            );
            assert!(
                crate::core::model_resolver::find_exact_model_reference_match(
                    &JsString::from("faux/stale-model"),
                    &scoped_candidates
                )
                .is_none()
            );
            mode.stop().unwrap();
        })
        .await;
}

fn model_completion_fixture_config(disabled: &[&str]) -> Value {
    serde_json::json!({
        "providers": {
            "faux": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid/v1",
                "apiKey": "fixture-key",
                "disabledModels": disabled,
                "models": model_completion_fixture_models()
            }
        }
    })
}

fn model_completion_fixture_models() -> Value {
    serde_json::json!([
        {
            "id": "faux-1",
            "name": "Faux Model",
            "reasoning": true,
            "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            "contextWindow": 4096,
            "maxTokens": 1024
        },
        {
            "id": "faux-2",
            "name": "Blocked Model",
            "reasoning": false,
            "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            "contextWindow": 4096,
            "maxTokens": 1024
        }
    ])
}

async fn read_model_fixture_completions(provider: Rc<dyn AutocompleteProvider>) -> Vec<String> {
    let line = JsString::from("/model faux/");
    provider
        .get_suggestions(
            vec![line.clone()],
            0,
            line.len(),
            pi_tui::autocomplete::AutocompleteOptions {
                signal: Default::default(),
                force: true,
            },
        )
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.label.to_utf8().unwrap())
        .collect::<Vec<_>>()
}

#[tokio::test(flavor = "current_thread")]
async fn external_editor_spawn_failure_is_reported_in_chat() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let editor_root = tempfile::tempdir().expect("editor root");
            let command = editor_root.path().join("missing-editor").display().to_string();
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({"externalEditor": command})).unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, _, _, _temp) = build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let _events = start(&mode).await;
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.drain_actions().await;

            let chat = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let chat = chat_text(&mode);
                    if chat.contains("External editor failed: could not start") {
                        return chat;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("editor launch error must be reported");
            assert!(chat.contains("External editor failed: could not start"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn repeated_external_editor_requests_run_one_after_another() {
    use std::os::unix::fs::PermissionsExt as _;
    tokio::task::LocalSet::new()
        .run_until(async {
            let editor_root = tempfile::tempdir().expect("editor root");
            let log = editor_root.path().join("editor.log");
            let script = editor_root.path().join("editor");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nf=\"$1\"\nprintf 'start %s\\n' \"$(cat \"$f\")\" >> '{log}'\nsleep 0.3\nprintf '%s!' \"$(cat \"$f\")\" > \"$f\"\necho end >> '{log}'\n",
                    log = log.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({"externalEditor": script.display().to_string()})).unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, _, _, _temp) = build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let _events = start(&mode).await;
            mode.editor().borrow_mut().set_text(&"draft".into()).unwrap();
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.drain_actions().await;

            let lines = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let lines = std::fs::read_to_string(&log).unwrap_or_default();
                    if lines.matches("end").count() == 2 {
                        return lines;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("both editors finish");
            // The second editor starts after the first exits and edits its result.
            assert_eq!(lines, "start draft\nend\nstart draft!\nend\n");
            tokio::time::timeout(Duration::from_secs(5), async {
                while mode.editor().borrow().get_text().unwrap() != "draft!!" {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the draft holds both edits");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_section_toggle_uses_current_heading_color_and_original_bodies() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            init_dark_theme();
            let heading = || with_theme(|theme| theme.fg(ThemeColor::MdHeading, "[Skills]"));
            let original_heading = heading();
            mode.add_loaded_section("Skills", "compact body".into(), "expanded body".into(), false);
            let rows = || mode.loaded_resources_container.borrow_mut().render(80);
            let initial = rows();
            assert!(initial[0].contains(&original_heading));
            assert!(initial[1].contains("compact body"));

            init_zero_index_theme();
            let current_heading = heading();
            assert_ne!(original_heading, current_heading);
            mode.set_tools_expanded(true).unwrap();
            let expanded = rows();
            assert!(expanded[0].contains(&current_heading));
            assert!(expanded[1].contains("expanded body"));
            mode.set_tools_expanded(false).unwrap();
            let collapsed = rows();
            assert!(collapsed[0].contains(&current_heading));
            assert!(collapsed[1].contains("compact body"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_theme_labels_distinguish_missing_names_from_empty_names_and_paths() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(StaticResourceLoader::new(), None).await;
            init_zero_index_theme();
            let themes = [
                ("", Some("hidden")),
                ("/tmp/empty-name.json", Some("")),
                ("/tmp/inferred.json", None),
                ("/tmp/explicit.json", Some("custom")),
            ]
            .map(|(path, name)| {
                with_theme(|current| {
                    let mut theme = current.clone();
                    theme.source_path = Some(path.into());
                    theme.name = name.map(JsString::from);
                    theme
                })
            });
            let loaded = crate::core::resource_loader::LoadedThemes {
                themes: Vec::from(themes),
                diagnostics: vec![],
            };
            mode.show_theme_section(&loaded, false).unwrap();
            let rows = mode.loaded_resources_container.borrow_mut().render(120);
            let plain = pi_tui::utils::strip_terminal_sequences(JsString::join(rows, "\n"));
            assert!(plain.contains("custom, inferred.json"), "{plain:?}");
            assert!(!plain.contains("hidden"));
            assert!(!plain.contains("empty-name.json"));
        })
        .await;
}

pub(super) fn init_zero_index_theme() {
    let colors: Vec<_> = crate::modes::interactive::theme::REQUIRED_COLORS
        .iter()
        .map(|name| ((*name).into(), crate::modes::interactive::theme::ColorValue::Index(0.0)))
        .collect();
    crate::modes::interactive::theme::set_theme_instance(Arc::new(
        Theme::new(
            &colors,
            &[],
            crate::modes::interactive::theme::ColorMode::Color256,
            None,
            None,
        )
        .unwrap(),
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn archived_resume_list_keeps_recent_order_without_promoting_names_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let control_db = js_path(&temp.path().join("archived-control.sqlite"));
            let dir_path = temp.path().join("archived-sessions");
            let dir = js_path(&dir_path);
            for (id, name, modified) in [
                ("older-named", Some("Old project"), "2026-01-01T00:00:00.000Z"),
                ("newer-unnamed", None, "2026-02-01T00:00:00.000Z"),
            ] {
                let metadata =
                    pi_js_compat::js_json::from_value(&pi_js_compat::js_json::JsValue::from(serde_json::json!({
                        "sessionPath": dir_path.join(format!("{id}.jsonl")).to_str().unwrap(),
                        "id": id,
                        "cwd": "/work",
                        "name": name,
                        "archivedAt": "2026-03-01T00:00:00.000Z",
                        "createdAt": modified,
                        "modifiedAt": modified,
                        "messageCount": 1,
                        "firstMessage": id,
                    })))
                    .unwrap();
                crate::core::session_control_db::write_session_metadata(&control_db, &metadata).unwrap();
            }
            let (_current, _all, archived) =
                InteractiveMode::session_list_loaders(&mode.session(), &"/work".into(), &dir, Some(&control_db));
            let ids: Vec<_> = archived(None).await.unwrap().into_iter().map(|info| info.id).collect();
            assert_eq!(ids, [JsString::from("newer-unnamed"), JsString::from("older-named")]);
        })
        .await;
}
