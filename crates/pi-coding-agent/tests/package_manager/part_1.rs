use super::*;

#[test]
fn parses_npm_sources() {
    let fixture = Fixture::new();
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));
    let cases = [
        ("npm:left-pad", "left-pad", None, false),
        ("npm:left-pad@1.2.3", "left-pad", Some("1.2.3"), true),
        ("npm:@scope/pkg", "@scope/pkg", None, false),
        ("npm:@scope/pkg@^1.2.3", "@scope/pkg", Some("^1.2.3"), false),
        ("npm:example@latest", "example", Some("latest"), false),
    ];
    for (source, name, version, pinned) in cases {
        let ParsedSource::Npm(parsed) = manager.parse_source(&JsString::from(source)) else {
            panic!("{source} must parse as npm");
        };
        assert_eq!(parsed.name, name, "{source}");
        assert_eq!(parsed.version, version.map(JsString::from), "{source}");
        assert_eq!(parsed.pinned, pinned, "{source}");
        assert_eq!(parsed.spec, source.trim_start_matches("npm:"), "{source}");
    }
}

#[test]
fn parses_git_and_local_sources() {
    let fixture = Fixture::new();
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));

    let ParsedSource::Git(git) = manager.parse_source(&JsString::from("https://github.com/user/repo")) else {
        panic!("https URL must parse as git");
    };
    assert_eq!(git.host, "github.com");
    assert_eq!(git.path, "user/repo");
    assert!(!git.pinned);

    let ParsedSource::Git(git) = manager.parse_source(&JsString::from("git:git@github.com:user/repo@v1.0.0")) else {
        panic!("scp shorthand must parse as git");
    };
    assert_eq!(git.repo, "git@github.com:user/repo");
    assert_eq!(git.reference.as_ref(), Some(&JsString::from("v1.0.0")));
    assert!(git.pinned);

    for source in [
        "git@github.com:user/repo",
        "github.com/user/repo",
        "./local/path",
        "../sibling",
    ] {
        assert!(
            matches!(manager.parse_source(&JsString::from(source)), ParsedSource::Local(_)),
            "{source} must parse as local"
        );
    }
}

#[test]
fn resolves_no_sources_to_auto_discovered_only() {
    let fixture = Fixture::new();
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));

    let resolved = futures_block(manager.resolve(None)).unwrap();
    assert!(resolved.extensions.is_empty());
    assert!(resolved.prompts.is_empty());
    assert!(resolved.themes.is_empty());
}

#[test]
fn resolves_local_extension_files_and_directories() {
    let fixture = Fixture::new();
    fixture.write_agent("extensions/single.ts", "export default 1;");
    fixture.write_agent("extensions/dir/index.ts", "export default 2;");
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec![
                "extensions/single.ts".to_owned().into(),
                "extensions/dir".to_owned().into(),
            ],
            ..PackageSettingsSnapshot::default()
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let paths = enabled_paths(&resolved.extensions);
    assert!(paths.iter().any(|path| ends_with(path, "extensions/single.ts")));
    assert!(paths.iter().any(|path| ends_with(path, "extensions/dir/index.ts")));
    assert_eq!(resolved.extensions[0].metadata.source, "local");
    assert_eq!(resolved.extensions[0].metadata.scope, SourceScope::User);
    assert_eq!(
        resolved.extensions[0].metadata.origin,
        pi_coding_agent::core::package_manager::MetadataOrigin::TopLevel
    );
}

#[test]
fn applies_include_exclude_and_force_patterns_to_top_level_entries() {
    let fixture = Fixture::new();
    for name in ["alpha.ts", "beta.ts", "foo.ts"] {
        fixture.write_agent(&format!("extensions/{name}"), "x");
    }
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec![
                "extensions".to_owned().into(),
                "!extensions/beta.ts".to_owned().into(),
                JsString::from("-extensions/foo.ts"),
            ],
            ..PackageSettingsSnapshot::default()
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let disabled: Vec<JsString> = resolved
        .extensions
        .iter()
        .filter(|resource| !resource.enabled)
        .map(|resource| resource.path.clone())
        .collect();
    assert_eq!(disabled.len(), 2);
    assert!(disabled.iter().any(|path| ends_with(path, "beta.ts")));
    assert!(disabled.iter().any(|path| ends_with(path, "foo.ts")));
    assert!(
        enabled_paths(&resolved.extensions)
            .iter()
            .any(|path| ends_with(path, "alpha.ts"))
    );
}

#[test]
fn force_include_restores_an_excluded_file() {
    let fixture = Fixture::new();
    for name in ["alpha.ts", "beta.ts"] {
        fixture.write_agent(&format!("extensions/{name}"), "x");
    }
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec![
                "extensions".to_owned().into(),
                "!extensions/*.ts".to_owned().into(),
                JsString::from("+extensions/beta.ts"),
            ],
            ..PackageSettingsSnapshot::default()
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let enabled = enabled_paths(&resolved.extensions);
    assert_eq!(enabled.len(), 1);
    assert!(ends_with(&enabled[0], "beta.ts"));
}

#[test]
fn auto_discovery_force_excludes_win_over_force_includes_and_globs() {
    let fixture = Fixture::new();
    for name in ["alpha.ts", "beta.ts", "gamma.ts"] {
        fixture.write_agent(&format!("extensions/{name}"), "x");
    }
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec![
                "!extensions/*.ts".into(),
                "+extensions/beta.ts".into(),
                "-extensions/beta.ts".into(),
                "+extensions/gamma.ts".into(),
            ],
            ..PackageSettingsSnapshot::default()
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let enabled = enabled_paths(&resolved.extensions);
    assert_eq!(enabled.len(), 1, "{enabled:?}");
    assert!(ends_with(&enabled[0], "extensions/gamma.ts"));
    for name in ["alpha.ts", "beta.ts"] {
        assert!(
            resolved
                .extensions
                .iter()
                .any(|resource| ends_with(&resource.path, &format!("extensions/{name}")) && !resource.enabled)
        );
    }
}

#[test]
fn package_filters_cannot_enable_manifest_omitted_or_empty_resource_types() {
    let fixture = Fixture::new();
    let none = fixture.agent_dir.join("manifest-none");
    fs::create_dir_all(none.join("extensions")).unwrap();
    fs::write(none.join("extensions/hidden.ts"), "x").unwrap();
    fs::write(
        none.join("package.json"),
        json!({"name":"manifest-none","pi":{"extensions":[]}}).to_string(),
    )
    .unwrap();
    let none_filter = PackageFilter {
        source: "./manifest-none".into(),
        extensions: Some(vec!["**/*.ts".into()]),
        ..PackageFilter::default()
    };
    let manager = fixture.manager(FakeSettings::new(
        snapshot(vec![PackageSource::Filter(Box::new(none_filter))]),
        Default::default(),
        false,
    ));
    let resolved = futures_block(manager.resolve(None)).unwrap();
    assert!(!resolved.extensions.iter().any(|resource| resource.enabled));

    let skills_only = fixture.agent_dir.join("skills-only");
    fs::create_dir_all(skills_only.join("skills/example")).unwrap();
    fs::create_dir_all(skills_only.join("extensions")).unwrap();
    fs::write(
        skills_only.join("skills/example/SKILL.md"),
        "---\nname: example\ndescription: Example\n---\n",
    )
    .unwrap();
    fs::write(skills_only.join("extensions/undeclared.ts"), "x").unwrap();
    fs::write(
        skills_only.join("package.json"),
        json!({"name":"skills-only","pi":{"skills":["skills"]}}).to_string(),
    )
    .unwrap();
    for filter in [
        None,
        Some(PackageFilter {
            source: "./skills-only".into(),
            skills: Some(Vec::new()),
            ..PackageFilter::default()
        }),
        Some(PackageFilter {
            source: "./skills-only".into(),
            extensions: Some(vec!["**/*.ts".into()]),
            ..PackageFilter::default()
        }),
    ] {
        let package = filter.map_or_else(
            || PackageSource::Name("./skills-only".into()),
            |filter| PackageSource::Filter(Box::new(filter)),
        );
        let manager = fixture.manager(FakeSettings::new(snapshot(vec![package]), Default::default(), false));
        let resolved = futures_block(manager.resolve(None)).unwrap();
        assert!(
            !resolved
                .extensions
                .iter()
                .any(|resource| ends_with(&resource.path, "extensions/undeclared.ts") && resource.enabled)
        );
    }
}

#[test]
fn single_file_local_extensions_respect_empty_and_exclusion_filters() {
    let fixture = Fixture::new();
    fixture.write_agent("single.ts", "export default 1;");
    for (extensions, enabled) in [
        (Some(Vec::new()), false),
        (Some(vec!["!single.ts".into()]), false),
        (None, true),
    ] {
        let source = PackageSource::Filter(Box::new(PackageFilter {
            source: "./single.ts".into(),
            extensions,
            ..PackageFilter::default()
        }));
        let manager = fixture.manager(FakeSettings::new(snapshot(vec![source]), Default::default(), false));
        let resolved = futures_block(manager.resolve(None)).unwrap();
        assert_eq!(resolved.extensions.len(), 1);
        assert_eq!(resolved.extensions[0].enabled, enabled);
    }
}

#[test]
fn npm_updates_skip_an_installed_version_newer_than_the_registry() {
    let fixture = Fixture::new();
    fixture.write_agent(
        "npm/node_modules/newer-pkg/package.json",
        "{\"name\":\"newer-pkg\",\"version\":\"2.0.0\"}",
    );
    let log = fixture.temp.path().join("npm.log");
    let npm = write_fake_npm(
        &fixture.temp.path().join("bin"),
        "npm",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{}"
if [ "$1" = "view" ]; then printf '"1.9.0"'; fi
exit 0
"#,
            log.display()
        ),
    );
    let manager = fixture.manager(
        FakeSettings::new(
            snapshot(vec![PackageSource::Name("npm:newer-pkg".into())]),
            Default::default(),
            false,
        )
        .with_npm_command(vec![npm.into()]),
    );

    futures_block(manager.update(None)).unwrap();
    assert!(futures_block(manager.check_for_available_updates()).unwrap().is_empty());
    let invocations = fs::read_to_string(log).unwrap();
    assert!(invocations.lines().any(|line| line == "view newer-pkg version --json"));
    assert!(!invocations.lines().any(|line| line.starts_with("install ")));
}

#[test]
fn uppercase_url_schemes_replace_and_remove_the_same_git_source() {
    let fixture = Fixture::new();
    let settings = Arc::new(FakeSettings::new(Default::default(), Default::default(), false));
    let manager = fixture.manager_with(settings.clone());
    manager
        .add_source_to_settings(&"https://github.com/user/repo".into(), false)
        .unwrap();
    manager
        .add_source_to_settings(&"HTTPS://github.com/user/repo".into(), false)
        .unwrap();
    assert_eq!(
        settings.global_settings().packages,
        vec![PackageSource::Name("HTTPS://github.com/user/repo".into())]
    );
    assert!(
        manager
            .remove_source_from_settings(&"HTTPS://github.com/user/repo".into(), false)
            .unwrap()
    );
    assert!(settings.global_settings().packages.is_empty());
}

#[test]
fn manifest_globs_and_overrides_control_package_resources() {
    let fixture = Fixture::new();
    let package_dir = fixture.agent_dir.join("pkg");
    fs::create_dir_all(package_dir.join("extensions")).unwrap();
    for name in ["a.ts", "b.ts"] {
        fs::write(package_dir.join("extensions").join(name), "x").unwrap();
    }
    fs::write(
        package_dir.join("package.json"),
        json!({"name": "pkg", "pi": {"extensions": ["extensions/*.ts", "!extensions/b.ts"]}}).to_string(),
    )
    .unwrap();

    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Name("./pkg".to_owned().into())]),
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let enabled = enabled_paths(&resolved.extensions);
    assert_eq!(enabled.len(), 1, "{enabled:?}");
    assert!(ends_with(&enabled[0], "extensions/a.ts"));
}

#[test]
fn package_filters_apply_on_top_of_manifest_filters() {
    let fixture = Fixture::new();
    let package_dir = fixture.agent_dir.join("filtered");
    fs::create_dir_all(package_dir.join("extensions")).unwrap();
    for name in ["a.ts", "b.ts", "c.ts"] {
        fs::write(package_dir.join("extensions").join(name), "x").unwrap();
    }
    fs::write(
        package_dir.join("package.json"),
        json!({"name": "filtered", "pi": {"extensions": ["extensions/*.ts", "!extensions/c.ts"]}}).to_string(),
    )
    .unwrap();

    let filter = PackageFilter {
        source: "./filtered".to_owned().into(),
        extensions: Some(vec!["!extensions/b.ts".to_owned().into()]),
        ..PackageFilter::default()
    };
    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Filter(Box::new(filter))]),
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let enabled = enabled_paths(&resolved.extensions);
    assert_eq!(enabled.len(), 1, "{enabled:?}");
    assert!(ends_with(&enabled[0], "extensions/a.ts"));
}

#[test]
fn dedupes_project_and_global_packages_with_project_winning() {
    let fixture = Fixture::new();
    let package_dir = fixture.temp.path().join("dup");
    fs::create_dir_all(package_dir.join("extensions")).unwrap();
    fs::write(package_dir.join("extensions/one.ts"), "x").unwrap();
    let shared = package_dir.to_string_lossy().into_owned();
    let settings = FakeSettings::new(
        snapshot(vec![PackageSource::Name(shared.clone().into())]),
        snapshot(vec![PackageSource::Name(shared.into())]),
        true,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let package_resources: Vec<_> = resolved
        .extensions
        .iter()
        .filter(|resource| resource.metadata.origin == pi_coding_agent::core::package_manager::MetadataOrigin::Package)
        .collect();
    assert_eq!(package_resources.len(), 1);
    assert_eq!(package_resources[0].metadata.scope, SourceScope::Project);
}

#[test]
fn multi_file_extensions_only_load_index_or_manifest_entries() {
    let fixture = Fixture::new();
    fixture.write_agent("extensions/main.ts", "main");
    fixture.write_agent("extensions/helper.ts", "helper");
    fixture.write_agent("extensions/nested/index.ts", "nested");
    fixture.write_agent("extensions/nested/helper.ts", "nested-helper");
    fixture.write_agent("extensions/empty/readme.md", "no entry");
    fixture.write_agent("extensions/manifest/index.ts", "ignored when manifest exists");
    fixture.write_agent("extensions/manifest/custom.ts", "custom");
    fixture.write_agent(
        "extensions/manifest/package.json",
        &json!({"pi": {"extensions": ["custom.ts"]}}).to_string(),
    );
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec!["extensions".to_owned().into()],
            ..PackageSettingsSnapshot::default()
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let enabled = enabled_paths(&resolved.extensions);
    assert!(enabled.iter().any(|path| ends_with(path, "extensions/main.ts")));
    assert!(enabled.iter().any(|path| ends_with(path, "extensions/nested/index.ts")));
    assert!(
        enabled
            .iter()
            .any(|path| ends_with(path, "extensions/manifest/custom.ts"))
    );
    assert!(enabled.iter().any(|path| ends_with(path, "extensions/helper.ts")));
    assert!(!enabled.iter().any(|path| ends_with(path, "nested/helper.ts")));
    assert!(!enabled.iter().any(|path| ends_with(path, "empty/readme.md")));
}

#[test]
fn manifest_entries_resolve_like_node_path_resolve() {
    let fixture = Fixture::new();
    let dev_entry = fixture.temp.path().join("dev/linked/main.ts");
    fs::create_dir_all(dev_entry.parent().unwrap()).unwrap();
    fs::write(&dev_entry, "linked").unwrap();
    fixture.write_agent(
        "extensions/linked/package.json",
        &json!({"pi": {"extensions": [dev_entry.to_str().unwrap()]}}).to_string(),
    );
    let package_dir = fixture.agent_dir.join("pkg");
    fs::create_dir_all(package_dir.join("~/prompts")).unwrap();
    fs::write(package_dir.join("~/prompts/review.md"), "review").unwrap();
    fs::write(
        package_dir.join("package.json"),
        json!({"name": "pkg", "pi": {"prompts": ["~/prompts/review.md"]}}).to_string(),
    )
    .unwrap();
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            extensions: vec!["extensions".to_owned().into()],
            ..snapshot(vec![PackageSource::Name("./pkg".to_owned().into())])
        },
        Default::default(),
        false,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let extensions = enabled_paths(&resolved.extensions);
    assert!(
        extensions.iter().any(|path| path == dev_entry.to_str().unwrap()),
        "absolute manifest entry stays absolute: {extensions:?}"
    );
    let prompts = enabled_paths(&resolved.prompts);
    assert!(
        prompts.iter().any(|path| ends_with(path, "pkg/~/prompts/review.md")),
        "`~` is a literal path segment: {prompts:?}"
    );
}

#[test]
fn auto_discovers_project_and_user_resources_with_overrides() {
    let fixture = Fixture::new();
    fixture.write(".pi/prompts/keep.md", "keep");
    fixture.write(".pi/prompts/skip.md", "skip");
    fixture.write(".pi/themes/dark.json", "{}");
    fixture.write(".pi/skills/direct/SKILL.md", "---\nname: direct\n---\n");
    fixture.write_agent("prompts/global.md", "global");
    fixture.write_agent("themes/light.json", "{}");
    fixture.write_agent("extensions/global.ts", "global");
    let settings = FakeSettings::new(
        PackageSettingsSnapshot {
            prompts: vec!["!prompts/skip.md".to_owned().into()],
            ..PackageSettingsSnapshot::default()
        },
        PackageSettingsSnapshot {
            prompts: vec!["!prompts/skip.md".to_owned().into()],
            ..PackageSettingsSnapshot::default()
        },
        true,
    );
    let manager = fixture.manager(settings);

    let resolved = futures_block(manager.resolve(None)).unwrap();
    let prompts = &resolved.prompts;
    assert!(
        prompts
            .iter()
            .any(|resource| ends_with(&resource.path, "keep.md") && resource.enabled)
    );
    assert!(
        prompts
            .iter()
            .any(|resource| ends_with(&resource.path, "skip.md") && !resource.enabled)
    );
    assert!(
        prompts
            .iter()
            .any(|resource| ends_with(&resource.path, "global.md") && resource.enabled)
    );
    assert!(
        resolved
            .themes
            .iter()
            .any(|resource| ends_with(&resource.path, "dark.json"))
    );
    assert!(
        resolved
            .themes
            .iter()
            .any(|resource| ends_with(&resource.path, "light.json"))
    );
    assert!(
        resolved
            .skills
            .iter()
            .any(|resource| ends_with(&resource.path, "direct/SKILL.md"))
    );
    assert!(
        resolved
            .extensions
            .iter()
            .any(|resource| ends_with(&resource.path, "global.ts"))
    );
    assert!(
        resolved
            .prompts
            .iter()
            .all(|resource| resource.metadata.source == "auto")
    );
}

#[test]
fn untrusted_project_skips_project_auto_discovery() {
    let fixture = Fixture::new();
    fixture.write(".pi/prompts/project.md", "project");
    let manager = fixture.manager(FakeSettings::new(Default::default(), Default::default(), false));

    let resolved = futures_block(manager.resolve(None)).unwrap();
    assert!(
        !resolved
            .prompts
            .iter()
            .any(|resource| ends_with(&resource.path, "project.md"))
    );
}

#[test]
fn discovers_ancestor_agents_and_tool_skill_directories() {
    let fixture = Fixture::new();
    let repo = fixture.cwd.join("repo");
    let nested = repo.join("packages/app");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(repo.join(".agents/skills/repo-skill")).unwrap();
    fs::write(
        repo.join(".agents/skills/repo-skill/SKILL.md"),
        "---\nname: repo-skill\n---\n",
    )
    .unwrap();
    fs::create_dir_all(nested.join(".codex/skills/codex-skill")).unwrap();
    fs::write(
        nested.join(".codex/skills/codex-skill/SKILL.md"),
        "---\nname: codex-skill\n---\n",
    )
    .unwrap();
    fs::create_dir_all(nested.join(".claude/skills/claude-skill")).unwrap();
    fs::write(
        nested.join(".claude/skills/claude-skill/SKILL.md"),
        "---\nname: claude-skill\n---\n",
    )
    .unwrap();
    fs::write(nested.join(".codex/skills/root.md"), "---\nname: root\n---\n").unwrap();

    let settings = FakeSettings::new(Default::default(), Default::default(), true);
    let manager = DefaultPackageManager::new(
        &JsString::from(nested.to_str().unwrap()),
        &JsString::from(fixture.agent_dir.to_str().unwrap()),
        Arc::new(settings),
    )
    .unwrap();
    let resolved = futures_block(manager.resolve(None)).unwrap();
    let skills = enabled_paths(&resolved.skills);
    assert!(skills.iter().any(|path| ends_with(path, "repo-skill/SKILL.md")));
    assert!(skills.iter().any(|path| ends_with(path, "codex-skill/SKILL.md")));
    assert!(skills.iter().any(|path| ends_with(path, "claude-skill/SKILL.md")));
    assert!(skills.iter().any(|path| ends_with(path, "skills/root.md")));
}

#[test]
fn agents_skill_roots_ignore_root_markdown_and_load_nested_markdown() {
    let fixture = Fixture::new();
    let skill_root = fixture.cwd.join(".agents/skills");
    let nested_skill = skill_root.join("nested-skill");
    let vendor_skills = skill_root.join("third-party/vendor/pack");
    fs::create_dir_all(&nested_skill).unwrap();
    fs::create_dir_all(skill_root.join("third-party")).unwrap();
    fs::create_dir_all(&vendor_skills).unwrap();
    fs::write(
        skill_root.join("root-file.md"),
        "---\nname: root-file\ndescription: Root markdown file\n---\n",
    )
    .unwrap();
    fs::write(
        nested_skill.join("SKILL.md"),
        "---\nname: nested-skill\ndescription: Nested skill\n---\n",
    )
    .unwrap();
    fs::write(
        skill_root.join("third-party/child-skill.md"),
        "---\nname: child-skill\ndescription: Nested markdown skill\n---\n",
    )
    .unwrap();
    fs::write(
        vendor_skills.join("deep-skill.md"),
        "---\nname: deep-skill\ndescription: Deep markdown skill\n---\n",
    )
    .unwrap();

    let settings = FakeSettings::new(snapshot(Vec::new()), snapshot(Vec::new()), true);
    let manager = fixture.manager(settings);
    let resolved = futures_block(manager.resolve(None)).unwrap();
    let skills = enabled_paths(&resolved.skills);

    assert_eq!(skills.len(), 3);
    assert!(!skills.iter().any(|path| ends_with(path, "root-file.md")));
    for expected in [
        "nested-skill/SKILL.md",
        "third-party/child-skill.md",
        "third-party/vendor/pack/deep-skill.md",
    ] {
        assert!(
            skills.iter().any(|path| ends_with(path, expected)),
            "missing {expected}"
        );
    }
}
