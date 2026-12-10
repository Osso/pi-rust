use super::*;

#[test]
fn nested_skill_ignore_patterns_filter_package_manager_discovery() {
    let ignore_cases: [(&str, &[&str]); 5] = [
        ("drafts/", &["bang", "hash", "kept", "outside"]),
        ("/drafts/", &["bang", "deep-draft", "hash", "kept", "outside"]),
        ("tools/drafts/", &["bang", "direct", "hash", "kept", "outside"]),
        ("SKILL.md\n!tools/kept/SKILL.md", &["kept", "outside"]),
        ("\\!literal/\n\\#literal/", &["deep-draft", "direct", "kept", "outside"]),
    ];
    let skill_paths = [
        "collection/drafts/direct",
        "collection/tools/drafts/deep-draft",
        "collection/tools/kept",
        "collection/tools/!literal/bang",
        "collection/tools/#literal/hash",
        "outside/drafts/outside",
    ];

    for (pattern, expected_names) in ignore_cases {
        let fixture = Fixture::new();
        for path in skill_paths {
            fixture.write_agent(
                &format!("skills/{path}/SKILL.md"),
                "---\ndescription: Test skill\n---\nContent\n",
            );
        }
        fixture.write_agent("skills/collection/.gitignore", &format!("{pattern}\n"));
        let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), true));
        let resolved = futures_block(manager.resolve(None)).unwrap();
        assert!(resolved.skills.iter().all(|skill| skill.enabled));
        let paths = enabled_paths(&resolved.skills);
        assert_eq!(paths.len(), expected_names.len(), "pattern: {pattern}");
        for expected in expected_names {
            assert!(
                paths
                    .iter()
                    .any(|path| ends_with(path, &format!("{expected}/SKILL.md"))),
                "missing skill {expected} for pattern: {pattern}"
            );
        }
    }
}

#[test]
fn gitignore_files_filter_package_resources_but_not_pi_auto_discovery() {
    let fixture = Fixture::new();
    let package_dir = fixture.agent_dir.join("pkg");
    fs::create_dir_all(package_dir.join("extensions")).unwrap();
    fs::write(package_dir.join("extensions/keep.ts"), "k").unwrap();
    fs::write(package_dir.join("extensions/skip.ts"), "s").unwrap();
    fs::write(package_dir.join("extensions/.gitignore"), "skip.ts\n").unwrap();
    fixture.write(".pi/.gitignore", "prompts/*.md\n");
    fixture.write(".pi/prompts/kept.md", "kept");

    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Name("./pkg".to_owned().into())]),
        Default::default(),
        true,
    );
    let manager = fixture.manager(settings);
    let resolved = futures_block(manager.resolve(None)).unwrap();
    let package_paths: Vec<JsString> = resolved
        .extensions
        .iter()
        .filter(|resource| resource.metadata.origin == pi_coding_agent::core::package_manager::MetadataOrigin::Package)
        .map(|resource| resource.path.clone())
        .collect();
    assert!(package_paths.iter().any(|path| ends_with(path, "keep.ts")));
    assert!(!package_paths.iter().any(|path| ends_with(path, "skip.ts")));
    assert!(
        resolved
            .prompts
            .iter()
            .any(|resource| ends_with(&resource.path, "prompts/kept.md"))
    );
}

#[test]
fn installed_npm_packages_resolve_from_the_managed_root() {
    let fixture = Fixture::new();
    fixture.write_agent("npm/node_modules/my-pkg/extensions/index.ts", "x");
    fixture.write_agent(
        "npm/node_modules/my-pkg/package.json",
        &json!({"name": "my-pkg", "version": "1.0.0"}).to_string(),
    );
    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Name("npm:my-pkg".to_owned().into())]),
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    assert!(
        resolved
            .extensions
            .iter()
            .any(|resource| ends_with(&resource.path, "my-pkg/extensions/index.ts"))
    );
    assert_eq!(
        manager
            .get_installed_path(
                &JsString::from("npm:my-pkg"),
                pi_coding_agent::core::package_manager::InstalledScope::User
            )
            .unwrap(),
        Some(JsString::from(fixture.agent_path("npm/node_modules/my-pkg")))
    );
}

#[test]
fn installs_npm_packages_with_the_managed_argv_and_reports_progress() {
    let fixture = Fixture::new();
    let log = fixture.temp.path().join("npm.log");
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
if [ "$1" = "install" ]; then
  spec="$2"
  name="${{spec%@*}}"
  root=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--prefix" ]; then root="$arg"; fi
    prev="$arg"
  done
  mkdir -p "$root/node_modules/$name"
  printf '{{"name":"%s","version":"1.0.0"}}' "$name" > "$root/node_modules/$name/package.json"
  printf '{{"name":"pi-extensions","private":true}}' > "$root/package.json"
fi
exit 0
"#,
            log.display()
        ),
    );
    let settings =
        Arc::new(FakeSettings::new(Default::default(), Default::default(), false).with_npm_command(vec![npm.into()]));
    let manager = fixture.manager_with(settings);
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    manager.set_progress_callback(Some(Arc::new(move |event| {
        recorded.lock().unwrap().push(event.clone());
        Ok(())
    })));

    futures_block(manager.install(&JsString::from("npm:left-pad@1.2.3"), false)).unwrap();

    let invocation = fs::read_to_string(&log).unwrap();
    assert_eq!(
        invocation.trim(),
        format!(
            "install left-pad@1.2.3 --prefix {}/npm --legacy-peer-deps",
            fixture.agent_dir.to_string_lossy()
        )
    );
    assert!(fixture.agent_path("npm/package.json").ends_with("npm/package.json"));
    assert!(Path::new(&fixture.agent_path("npm/node_modules/left-pad/package.json")).exists());
    let events = events.lock().unwrap();
    assert_eq!(
        events[0].event_type,
        pi_coding_agent::core::package_manager::ProgressType::Start
    );
    assert_eq!(
        events[0].message.as_ref(),
        Some(&JsString::from("Installing npm:left-pad@1.2.3..."))
    );
    assert_eq!(
        events[1].event_type,
        pi_coding_agent::core::package_manager::ProgressType::Complete
    );
}

#[test]
fn bun_and_pnpm_use_their_own_install_arguments() {
    for (name, expected) in [
        ("bun", "install pkg --cwd {root} --omit=peer"),
        (
            "pnpm",
            "install pkg --prefix {root} --config.auto-install-peers=false --config.strict-peer-dependencies=false --config.strict-dep-builds=false",
        ),
    ] {
        let fixture = Fixture::new();
        let log = fixture.temp.path().join(format!("{name}.log"));
        let binary = write_fake_npm(
            &fixture.temp.path().join("bin"),
            name,
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
exit 0
"#,
                log.display()
            ),
        );
        let settings =
            FakeSettings::new(Default::default(), Default::default(), false).with_npm_command(vec![binary.into()]);
        let manager = fixture.manager(settings);
        futures_block(manager.install(&JsString::from("npm:pkg"), false)).unwrap();
        let invocation = fs::read_to_string(&log).unwrap();
        let root = fixture.agent_path("npm");
        assert_eq!(invocation.trim(), expected.replace("{root}", &root), "{name} argv");
    }
}

#[test]
fn npm_install_uses_configured_argv_prefixes() {
    let fixture = Fixture::new();
    let log = fixture.temp.path().join("npm.log");
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
exit 0
"#,
            log.display()
        ),
    );
    let settings = FakeSettings::new(Default::default(), Default::default(), false).with_npm_command(vec![
        "env".to_owned().into(),
        JsString::from("NODE=20"),
        npm.into(),
    ]);
    let manager = fixture.manager(settings);
    futures_block(manager.install(&JsString::from("npm:pkg"), false)).unwrap();
    let invocation = fs::read_to_string(&log).unwrap();
    assert!(invocation.trim().starts_with("install pkg --prefix"));
}

#[test]
fn removes_npm_packages_without_failing_for_missing_roots() {
    let fixture = Fixture::new();
    let log = fixture.temp.path().join("npm.log");
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
exit 0
"#,
            log.display()
        ),
    );
    let settings = FakeSettings::new(Default::default(), Default::default(), false).with_npm_command(vec![npm.into()]);
    let manager = fixture.manager(settings);

    futures_block(manager.remove(&JsString::from("npm:pkg"), false)).unwrap();
    assert!(!Path::new(&fixture.agent_path("npm")).exists());

    fs::create_dir_all(fixture.agent_dir.join("npm")).unwrap();
    futures_block(manager.remove(&JsString::from("npm:pkg"), false)).unwrap();
    assert_eq!(
        fs::read_to_string(&log).unwrap().trim(),
        format!("uninstall pkg --prefix {}/npm", fixture.agent_dir.to_string_lossy())
    );
}

#[test]
fn installs_local_paths_and_rejects_missing_paths() {
    let fixture = Fixture::new();
    fixture.write("local/ext.ts", "x");
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));

    futures_block(manager.install(&JsString::from("./local"), false)).unwrap();
    let error = futures_block(manager.install(&JsString::from("./missing"), false)).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Path does not exist: {}", fixture.path("missing"))
    );
}

#[test]
fn untrusted_project_install_is_rejected() {
    let fixture = Fixture::new();
    fixture.write("local/ext.ts", "x");
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));

    let error = futures_block(manager.install(&JsString::from("./local"), true)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Project is not trusted; refusing to access project package storage"
    );
}

#[test]
fn add_and_remove_sources_normalizes_local_paths() {
    let fixture = Fixture::new();
    let settings = Arc::new(FakeSettings::new(Default::default(), Default::default(), false));
    let manager = fixture.manager_with(settings.clone());
    fixture.write("local/ext.ts", "x");

    assert!(
        manager
            .add_source_to_settings(&JsString::from("./local"), false)
            .unwrap()
    );
    assert_eq!(
        settings.global_settings().packages,
        vec![PackageSource::Name("../project/local".to_owned().into())]
    );
    assert!(
        !manager
            .add_source_to_settings(&JsString::from("./local"), false)
            .unwrap()
    );
    assert!(
        manager
            .add_source_to_settings(&JsString::from("npm:left-pad"), false)
            .unwrap()
    );
    assert_eq!(
        settings.global_settings().packages,
        vec![
            PackageSource::Name("../project/local".to_owned().into()),
            PackageSource::Name("npm:left-pad".to_owned().into()),
        ]
    );

    assert!(
        manager
            .remove_source_from_settings(&JsString::from("npm:left-pad@1.2.3"), false)
            .unwrap()
    );
    assert_eq!(
        settings.global_settings().packages,
        vec![PackageSource::Name("../project/local".to_owned().into())]
    );
    assert!(
        !manager
            .remove_source_from_settings(&JsString::from("npm:unknown"), false)
            .unwrap()
    );
}

#[test]
fn replaces_a_filtered_source_while_keeping_its_filters() {
    let fixture = Fixture::new();
    let filter = PackageFilter {
        source: "npm:left-pad@1.0.0".to_owned().into(),
        extensions: Some(vec!["!bad.ts".to_owned().into()]),
        ..PackageFilter::default()
    };
    let settings = Arc::new(FakeSettings::new(
        snapshot(vec![PackageSource::Filter(Box::new(filter))]),
        Default::default(),
        false,
    ));
    let manager = fixture.manager_with(settings.clone());

    assert!(
        manager
            .add_source_to_settings(&JsString::from("npm:left-pad@2.0.0"), false)
            .unwrap()
    );
    let packages = settings.global_settings().packages;
    let PackageSource::Filter(filter) = &packages[0] else {
        panic!("filtered source expected");
    };
    assert_eq!(filter.source, "npm:left-pad@2.0.0");
    assert_eq!(filter.extensions.as_deref(), Some(&[JsString::from("!bad.ts")][..]));
}

#[test]
fn lists_configured_packages_with_installed_paths() {
    let fixture = Fixture::new();
    fixture.write_agent("npm/node_modules/user-pkg/package.json", "{\"version\":\"1.0.0\"}");
    let settings = FakeSettings::new(
        snapshot(vec![
            PackageSource::Name("npm:user-pkg".to_owned().into()),
            PackageSource::Name("npm:user-missing".to_owned().into()),
        ]),
        snapshot(vec![PackageSource::Filter(Box::new(PackageFilter {
            source: "npm:project-pkg".to_owned().into(),
            ..PackageFilter::default()
        }))]),
        true,
    );
    let manager = fixture.manager(settings);

    let configured = manager.list_configured_packages().unwrap();
    assert_eq!(configured.len(), 3);
    assert_eq!(configured[0].source, "npm:user-pkg");
    assert_eq!(
        configured[0].scope,
        pi_coding_agent::core::package_manager::InstalledScope::User
    );
    assert_eq!(
        configured[0].installed_path.as_ref(),
        Some(&JsString::from(
            fixture.agent_path("npm/node_modules/user-pkg").as_str()
        ))
    );
    assert_eq!(configured[1].installed_path, None);
    assert!(configured[2].filtered);
}

#[test]
fn updates_unpinned_npm_packages_and_skips_pinned_ones() {
    let fixture = Fixture::new();
    fixture.write_agent(
        "npm/node_modules/old-pkg/package.json",
        "{\"name\":\"old-pkg\",\"version\":\"1.0.0\"}",
    );
    fixture.write_agent(
        "npm/node_modules/pinned/package.json",
        "{\"name\":\"pinned\",\"version\":\"1.0.0\"}",
    );
    let log = fixture.temp.path().join("npm.log");
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
if [ "$1" = "view" ]; then printf '"2.0.0"'; fi
exit 0
"#,
            log.display()
        ),
    );
    let settings = FakeSettings::new(
        snapshot(vec![
            PackageSource::Name("npm:old-pkg".to_owned().into()),
            PackageSource::Name("npm:pinned@1.0.0".to_owned().into()),
        ]),
        Default::default(),
        false,
    )
    .with_npm_command(vec![npm.into()]);
    let manager = fixture.manager(settings);

    futures_block(manager.update(None)).unwrap();
    let invocations = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = invocations.lines().collect();
    assert!(lines.contains(&"view old-pkg version --json"), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("install old-pkg@latest --prefix")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("pinned")),
        "pinned packages must not be updated: {lines:?}"
    );
}

#[test]
fn update_reports_missing_sources_with_suggestions() {
    let fixture = Fixture::new();
    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Name("npm:left-pad".to_owned().into())]),
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let error = futures_block(manager.update(Some(&JsString::from("left-pad")))).unwrap_err();
    assert_eq!(
        error.to_string(),
        "No matching package found for left-pad. Did you mean npm:left-pad?"
    );
    let error = futures_block(manager.update(Some(&JsString::from("npm:unknown")))).unwrap_err();
    assert_eq!(error.to_string(), "No matching package found for npm:unknown");
}

#[test]
fn check_for_available_updates_reports_unpinned_installed_packages() {
    let fixture = Fixture::new();
    fixture.write_agent(
        "npm/node_modules/old-pkg/package.json",
        "{\"name\":\"old-pkg\",\"version\":\"1.0.0\"}",
    );
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        r#"#!/bin/sh
if [ "$1" = "view" ]; then printf '"2.0.0"'; fi
exit 0
"#,
    );
    let settings = FakeSettings::new(
        snapshot(vec![
            PackageSource::Name("npm:old-pkg".to_owned().into()),
            PackageSource::Name("npm:current@2.0.0".to_owned().into()),
            PackageSource::Name("npm:absent".to_owned().into()),
            PackageSource::Name("npm:pinned@1.0.0".to_owned().into()),
        ]),
        Default::default(),
        false,
    )
    .with_npm_command(vec![npm.into()]);
    let manager = fixture.manager(settings);

    let updates = futures_block(manager.check_for_available_updates()).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].source, "npm:old-pkg");
    assert_eq!(updates[0].display_name, "old-pkg");
}

#[test]
fn resolve_extension_sources_uses_temporary_and_project_scopes() {
    let fixture = Fixture::new();
    fixture.write(".pi/extensions/ext.ts", "x");
    let settings = FakeSettings::new(Default::default(), Default::default(), true);
    let manager = fixture.manager(settings);

    let resolved =
        futures_block(manager.resolve_extension_sources(&["extensions/ext.ts".to_owned().into()], true, false))
            .unwrap();
    assert!(
        resolved
            .extensions
            .iter()
            .any(|resource| ends_with(&resource.path, "ext.ts"))
    );
    assert_eq!(resolved.extensions[0].metadata.scope, SourceScope::Project);
}

#[test]
fn settings_manager_store_adapts_the_ported_settings_manager() {
    use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

    let mut settings = serde_json::Map::new();
    settings.insert("packages".to_owned(), json!(["npm:my-pkg"]));
    settings.insert("extensions".to_owned(), json!(["extensions"]));
    settings.insert("npmCommand".to_owned(), json!(["mise", "exec", "node@20", "--", "npm"]));
    let settings_manager = SettingsManager::in_memory(
        pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(settings))
            .as_object()
            .unwrap()
            .clone(),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    );
    let store = Arc::new(SettingsManagerStore::new(settings_manager));
    let fixture = Fixture::new();
    let manager = fixture.manager_with(store.clone());

    assert!(
        manager
            .add_source_to_settings(&JsString::from("npm:left-pad"), false)
            .unwrap()
    );
    assert_eq!(
        store.with(|settings_manager| settings_manager.get_packages().unwrap()),
        vec![
            PackageSource::Name("npm:my-pkg".to_owned().into()),
            PackageSource::Name("npm:left-pad".to_owned().into()),
        ]
    );
    assert_eq!(
        store.with(|manager| manager.get_npm_command()),
        Some(vec![
            JsString::from("mise"),
            JsString::from("exec"),
            JsString::from("node@20"),
            JsString::from("--"),
            JsString::from("npm")
        ])
    );
    assert!(!manager.list_configured_packages().unwrap().is_empty());
}

#[test]
fn missing_npm_binary_reports_the_node_spawn_error_text() {
    let fixture = Fixture::new();
    let missing = fixture.temp.path().join("missing-npm");
    let settings = FakeSettings::new(Default::default(), Default::default(), false)
        .with_npm_command(vec![missing.to_string_lossy().into_owned().into()]);
    let manager = fixture.manager(settings);

    let error = futures_block(manager.install(&JsString::from("npm:left-pad"), false)).expect_err("spawn must fail");

    assert_eq!(error.to_string(), format!("spawn {} ENOENT", missing.display()));
}

#[test]
fn non_executable_npm_binary_reports_the_node_spawn_error_text() {
    let fixture = Fixture::new();
    let binary = fixture.temp.path().join("npm");
    executable_script::write_executable_script(&binary, "#!/bin/sh\nexit 0\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let settings = FakeSettings::new(Default::default(), Default::default(), false)
        .with_npm_command(vec![binary.to_string_lossy().into_owned().into()]);
    let manager = fixture.manager(settings);

    let error = futures_block(manager.install(&JsString::from("npm:left-pad"), false)).expect_err("spawn must fail");

    assert_eq!(error.to_string(), format!("spawn {} EACCES", binary.display()));
}
