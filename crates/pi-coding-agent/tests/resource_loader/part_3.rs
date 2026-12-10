use super::*;

#[tokio::test]
async fn reload_replaces_extension_event_listeners_and_preserves_host_listeners() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let channel = JsString::from("reload:ping");
    let received: Arc<Mutex<Vec<(&'static str, JsValue)>>> = Arc::new(Mutex::new(Vec::new()));
    let event_bus = Arc::new(create_event_bus());
    let host_received = Arc::clone(&received);
    event_bus.on_handler(&channel, move |data| {
        host_received.lock().unwrap().push(("host", data.clone()));
        Ok(())
    });

    let extension_received = Arc::clone(&received);
    let extension_channel = channel.clone();
    let listener = factory(move |api| {
        let received = Arc::clone(&extension_received);
        api.events
            .on(
                &extension_channel,
                Arc::new(move |data| {
                    received.lock().unwrap().push(("extension", data.clone()));
                    Ok(())
                }),
            )
            .expect("register extension listener");
    });
    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        event_bus: Some(event_bus.clone()),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: Some("<inline:events>".into()),
            factory: listener,
        }],
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        ..Default::default()
    })
    .unwrap();

    resource_loader.reload().await.unwrap();
    let before = JsValue::String("before".into());
    event_bus.emit(&channel, before.clone());
    resource_loader.reload().await.unwrap();
    resource_loader.reload().await.unwrap();
    let after = JsValue::String("after".into());
    event_bus.emit(&channel, after.clone());

    assert_eq!(
        *received.lock().unwrap(),
        vec![
            ("host", before.clone()),
            ("extension", before),
            ("host", after.clone()),
            ("extension", after),
        ]
    );
}

#[tokio::test]
async fn disabled_inline_extension_factories_are_skipped() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let mut values = Settings::new();
    values.insert("disabledExtensions".to_owned().into(), json!(["disabled"]).into());
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        values,
        SettingsManagerCreateOptions {
            project_trusted: Some(true),
        },
    )));

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings_manager),
        extension_factories: vec![
            InlineExtension::Factory {
                extension_path: Some("<first-party:disabled>".to_owned().into()),
                factory: factory(|_| {}),
            },
            InlineExtension::Factory {
                extension_path: Some("<first-party:goal>".to_owned().into()),
                factory: factory(|_| {}),
            },
        ],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    let paths: Vec<JsString> = resource_loader
        .get_extensions()
        .extensions
        .into_iter()
        .map(|extension| extension.read().path.clone())
        .collect();
    assert_eq!(paths, vec!["<first-party:goal>"]);
}

#[tokio::test]
async fn missing_additional_extension_path_is_reported() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let missing = temp.path().join("missing.ts");

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        additional_extension_paths: vec![missing.to_string_lossy().into_owned().into()],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    let errors = resource_loader.get_extensions().errors;
    assert!(
        errors
            .iter()
            .any(|error| error.error == format!("Extension path does not exist: {}", missing.to_string_lossy()))
    );
}

#[tokio::test]
async fn bundled_claude_bridge_filters_package_and_direct_paths_in_both_load_phases() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let bridge_package = temp.path().join("Repos/pi-claude-bridge");
    let bridge_entry = bridge_package.join("src/index.ts");
    let unrelated_path = cwd.join("unrelated.ts");
    std::fs::create_dir_all(bridge_entry.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(
        bridge_package.join("package.json"),
        r#"{"name":"pi-claude-bridge","pi":{"extensions":["./src/index.ts"]}}"#,
    )
    .unwrap();
    std::fs::write(&bridge_entry, "").unwrap();
    std::fs::write(&unrelated_path, "").unwrap();

    for bridge_path in [&bridge_package, &bridge_entry] {
        for load_with_project_trust in [false, true] {
            let bridge_loads = Arc::new(AtomicUsize::new(0));
            let mut registry = ExtensionRegistry::new();
            let bridge_loads_counter = Arc::clone(&bridge_loads);
            registry.register_hidden(
                "<native:pi-claude-bridge>",
                factory(move |_| {
                    bridge_loads_counter.fetch_add(1, Ordering::SeqCst);
                }),
            );
            registry.register(JsString::from(unrelated_path.to_str().unwrap()), factory(|_| {}));
            let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
                cwd: cwd.to_string_lossy().into_owned().into(),
                agent_dir: agent_dir.to_string_lossy().into_owned().into(),
                settings_manager: Some(settings(&cwd, &agent_dir, true)),
                extension_registry: Some(Arc::new(registry)),
                additional_extension_paths: vec![
                    bridge_path.to_string_lossy().into_owned().into(),
                    unrelated_path.to_string_lossy().into_owned().into(),
                ],
                extension_factories: vec![InlineExtension::Factory {
                    extension_path: Some("<first-party:claude-bridge>".to_owned().into()),
                    factory: factory({
                        let bridge_entry = bridge_entry.clone();
                        move |api| {
                            assert_eq!(api.resolved_path(), JsString::from(bridge_entry.to_str().unwrap()));
                        }
                    }),
                }],
                ..Default::default()
            })
            .unwrap();

            if load_with_project_trust {
                resource_loader
                    .reload_with(Some(Arc::new(|_| Box::pin(async { Ok(true) }))))
                    .await
                    .unwrap();
            } else {
                resource_loader.reload().await.unwrap();
            }

            let extensions = resource_loader.get_extensions();
            assert!(extensions.errors.is_empty(), "{:?}", extensions.errors);
            assert_eq!(bridge_loads.load(Ordering::SeqCst), 0);
            let paths: Vec<JsString> = extensions
                .extensions
                .iter()
                .map(|extension| extension.read().path.clone())
                .collect();
            assert_eq!(paths.len(), 2);
            assert!(paths.contains(&JsString::from(unrelated_path.to_str().unwrap())));
            assert!(paths.contains(&JsString::from("<first-party:claude-bridge>")));
            assert!(!paths.contains(&JsString::from(bridge_entry.to_str().unwrap())));
        }
    }
}

#[tokio::test]
async fn final_extension_order_reapplies_project_flag_defaults_after_pre_trust_load() {
    let temp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let agent_dir = root.join("agent");
    let cwd = root.join("project");
    let project_dir = cwd.join(".pi/extensions");
    let user_dir = agent_dir.join("extensions");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::create_dir_all(&user_dir).unwrap();
    let project_path = project_dir.join("project.ts");
    let user_path = user_dir.join("user.ts");
    std::fs::write(&project_path, "").unwrap();
    std::fs::write(&user_path, "").unwrap();

    let mut registry = ExtensionRegistry::new();
    registry.register(
        JsString::from(project_path.to_str().unwrap()),
        Arc::new(|api| {
            api.register_flag("plan", None, FlagType::Boolean, Some(FlagValue::Boolean(false)))
                .unwrap();
            api.register_flag("empty-plan", None, FlagType::Boolean, None).unwrap();
            Box::pin(async { Ok(()) })
        }),
    );
    registry.register(
        JsString::from(user_path.to_str().unwrap()),
        Arc::new(|api| {
            api.register_flag("plan", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))
                .unwrap();
            api.register_flag("empty-plan", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))
                .unwrap();
            Box::pin(async { Ok(()) })
        }),
    );
    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, false)),
        extension_registry: Some(Arc::new(registry)),
        ..Default::default()
    })
    .unwrap();

    resource_loader
        .reload_with(Some(Arc::new(|_| Box::pin(async { Ok(true) }))))
        .await
        .unwrap();

    let extensions = resource_loader.get_extensions();
    assert_eq!(extensions.errors.len(), 2, "expected flag conflict diagnostics");
    assert!(
        extensions
            .errors
            .iter()
            .all(|error| error.error.to_utf8().unwrap().contains("conflicts"))
    );
    assert_eq!(
        extensions
            .extensions
            .iter()
            .map(|extension| extension.read().path.clone())
            .collect::<Vec<_>>(),
        vec![
            JsString::from(project_path.to_str().unwrap()),
            JsString::from(user_path.to_str().unwrap())
        ]
    );
    assert_eq!(extensions.runtime.flag_value("plan"), Some(FlagValue::Boolean(false)));
    assert_eq!(extensions.runtime.flag_value("empty-plan"), None);
}

#[test]
fn submodule_and_missing_gitdir_climb_normally() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let sup = temp.path().join("super");
    let sub = sup.join("vendor/lib");
    let sub_src = sub.join("src");
    std::fs::create_dir_all(&sub_src).unwrap();
    std::fs::write(sup.join("AGENTS.md"), "superproject instructions").unwrap();
    std::fs::write(sub.join("AGENTS.md"), "submodule instructions").unwrap();
    let sub_git_dir = sup.join(".git/modules/vendor/lib");
    std::fs::create_dir_all(&sub_git_dir).unwrap();
    std::fs::write(sub_git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(sub.join(".git"), format!("gitdir: {}\n", sub_git_dir.display())).unwrap();

    let contents: Vec<JsString> = load_project_context_files(
        &JsString::from(sub_src.to_str().unwrap()),
        &JsString::from(agent_dir.to_str().unwrap()),
    )
    .unwrap()
    .into_iter()
    .map(|file| file.content)
    .collect();
    assert_eq!(contents, vec!["superproject instructions", "submodule instructions"]);

    let corrupt = temp.path().join("corrupt");
    let corrupt_src = corrupt.join("src");
    std::fs::create_dir_all(&corrupt_src).unwrap();
    std::fs::write(corrupt.join(".git"), "gitdir: /nonexistent/path/worktrees/feat\n").unwrap();
    std::fs::write(corrupt.join("AGENTS.md"), "repo instructions").unwrap();
    std::fs::write(corrupt_src.join("AGENTS.md"), "src instructions").unwrap();
    let contents: Vec<JsString> = load_project_context_files(
        &JsString::from(corrupt_src.to_str().unwrap()),
        &JsString::from(agent_dir.to_str().unwrap()),
    )
    .unwrap()
    .into_iter()
    .map(|file| file.content)
    .collect();
    assert_eq!(contents, vec!["repo instructions", "src instructions"]);
}

#[tokio::test]
async fn no_extensions_keeps_cli_extensions() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        no_extensions: true,
        extension_factories: vec![InlineExtension::Named {
            name: "goal".to_owned().into(),
            factory: factory(|_| {}),
            hidden: None,
        }],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    assert_eq!(resource_loader.get_extensions().extensions.len(), 1);
}

#[tokio::test]
async fn default_project_trust_loader_forces_untrusted_and_loads_inline_factories() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join(".pi/extensions")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        cwd.join(".pi/extensions/project.ts"),
        "throw new Error(\"should not load\");",
    )
    .unwrap();
    let manager = Arc::new(Mutex::new(
        SettingsManager::create(
            &JsString::from(cwd.to_str().unwrap()),
            Some(&JsString::from(agent_dir.to_string_lossy().as_ref())),
            SettingsManagerCreateOptions {
                project_trusted: Some(true),
            },
        )
        .unwrap(),
    ));

    let loader = pi_coding_agent::package_manager_cli::DefaultProjectTrustExtensionsLoader::default();
    let result = loader
        .load(
            &JsString::from(cwd.to_str().unwrap()),
            &JsString::from(agent_dir.to_str().unwrap()),
            &manager,
            &[InlineExtension::Factory {
                extension_path: Some("<first-party:goal>".to_owned().into()),
                factory: factory(|_| {}),
            }],
        )
        .await
        .unwrap()
        .unwrap();

    let paths: Vec<JsString> = result
        .extensions
        .into_iter()
        .map(|extension| extension.read().path.clone())
        .collect();
    assert_eq!(paths, vec!["<first-party:goal>"]);
    assert!(!manager.lock().unwrap().is_project_trusted());
}
