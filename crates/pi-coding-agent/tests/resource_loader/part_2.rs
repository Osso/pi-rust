use super::*;

#[tokio::test]
async fn rules_load_in_sorted_order_and_respect_scope() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let rules_dir = agent_dir.join("rules");
    for scope in ["main", "sub-agent", "supervisor"] {
        std::fs::create_dir_all(rules_dir.join(scope)).unwrap();
    }
    std::fs::write(rules_dir.join("20-second.md"), "\nSecond rule.\n").unwrap();
    std::fs::write(rules_dir.join("10-first.md"), "\nFirst rule.\n").unwrap();
    std::fs::write(rules_dir.join("empty.md"), "   \n").unwrap();
    std::fs::write(rules_dir.join("ignore.txt"), "Ignored rule.").unwrap();
    std::fs::write(rules_dir.join("main/coordination.md"), "Main rule.").unwrap();
    std::fs::write(rules_dir.join("sub-agent/worker.md"), "Sub-agent rule.").unwrap();
    std::fs::write(rules_dir.join("supervisor/supervisor.md"), "Supervisor rule.").unwrap();

    let main_loader = loader(&cwd, &agent_dir, true);
    main_loader.reload().await.unwrap();
    assert_eq!(
        main_loader.get_rules_content().as_ref(),
        Some(&JsString::from("First rule.\n\nSecond rule.\n\nMain rule."))
    );
    assert_eq!(main_loader.get_rules_files().rules_files.len(), 3);

    for (scope, expected) in [
        (RulesScope::Shared, "First rule.\n\nSecond rule."),
        (RulesScope::SubAgent, "First rule.\n\nSecond rule.\n\nSub-agent rule."),
        (
            RulesScope::Supervisor,
            "First rule.\n\nSecond rule.\n\nMain rule.\n\nSupervisor rule.",
        ),
    ] {
        let scoped_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd: cwd.to_string_lossy().into_owned().into(),
            agent_dir: agent_dir.to_string_lossy().into_owned().into(),
            settings_manager: Some(settings(cwd.as_path(), &agent_dir, true)),
            rules_scope: Some(scope),
            ..Default::default()
        })
        .unwrap();
        scoped_loader.reload().await.unwrap();
        assert_eq!(
            scoped_loader.get_rules_content().as_ref(),
            Some(&JsString::from(expected))
        );
    }
}

#[tokio::test]
async fn matching_supervisor_session_id_selects_and_loads_supervisor_scope() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let rules_dir = agent_dir.join("rules");
    for (scope, name, content) in [
        ("", "shared.md", "Shared rule."),
        ("main", "main.md", "Main rule."),
        ("supervisor", "supervisor.md", "Supervisor rule."),
    ] {
        let directory = if scope.is_empty() {
            rules_dir.clone()
        } else {
            rules_dir.join(scope)
        };
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(name), content).unwrap();
    }

    let cwd_value = JsString::from(cwd.to_string_lossy().as_ref());
    let session_manager = SessionManager::in_memory(Some(&cwd_value), None).unwrap();
    let other_session = SessionManager::in_memory(Some(&cwd_value), None).unwrap();
    let supervisor_settings = SettingsManager::in_memory(
        JsObject::from([(
            "supervisor".into(),
            JsValue::Object(JsObject::from([(
                "sessionId".into(),
                JsValue::String(session_manager.get_session_id().clone()),
            )])),
        )]),
        SettingsManagerCreateOptions::default(),
    );
    assert_eq!(
        main_session_rules_scope(&supervisor_settings, &session_manager),
        RulesScope::Supervisor
    );
    assert_eq!(
        main_session_rules_scope(&supervisor_settings, &other_session),
        RulesScope::Main
    );

    let scope = main_session_rules_scope(&supervisor_settings, &session_manager);
    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd_value,
        agent_dir: JsString::from(agent_dir.to_string_lossy().as_ref()),
        settings_manager: Some(Arc::new(Mutex::new(supervisor_settings))),
        rules_scope: Some(scope),
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    assert_eq!(
        resource_loader.get_rules_content().as_ref(),
        Some(&JsString::from("Shared rule.\n\nMain rule.\n\nSupervisor rule."))
    );
}

#[tokio::test]
async fn project_rules_load_only_when_trusted() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(agent_dir.join("rules")).unwrap();
    std::fs::create_dir_all(cwd.join(".pi/rules")).unwrap();
    std::fs::write(agent_dir.join("rules/global.md"), "Global rule.").unwrap();
    std::fs::write(cwd.join(".pi/rules/project.md"), "Project rule.").unwrap();

    let untrusted = loader(&cwd, &agent_dir, false);
    untrusted.reload().await.unwrap();
    assert_eq!(
        untrusted.get_rules_content().as_ref(),
        Some(&JsString::from("Global rule."))
    );

    let trusted = loader(&cwd, &agent_dir, true);
    trusted.reload().await.unwrap();
    assert_eq!(
        trusted.get_rules_content().as_ref(),
        Some(&JsString::from("Global rule.\n\nProject rule."))
    );
}

#[tokio::test]
async fn rules_refresh_from_disk_without_reloading_other_resources() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let rule_path = agent_dir.join("rules/rule.md");
    let system_prompt_path = agent_dir.join("SYSTEM.md");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(agent_dir.join("rules")).unwrap();
    std::fs::write(&rule_path, "First rule.").unwrap();
    std::fs::write(&system_prompt_path, "Original system prompt.").unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    assert_eq!(resource_loader.get_rules_content(), Some("First rule.".into()));

    std::fs::write(&rule_path, "Updated rule.").unwrap();
    std::fs::write(&system_prompt_path, "Updated system prompt.").unwrap();
    resource_loader.refresh_rules().unwrap();
    assert_eq!(resource_loader.get_rules_content(), Some("Updated rule.".into()));
    let rules = resource_loader.get_rules_files();
    assert_eq!(rules.rules_files.len(), 1);
    assert_eq!(rules.rules_files[0].content, JsString::from("Updated rule."));

    std::fs::remove_file(&rule_path).unwrap();
    resource_loader.refresh_rules().unwrap();
    assert_eq!(resource_loader.get_rules_content(), None);
    assert!(resource_loader.get_rules_files().rules_files.is_empty());
    assert_eq!(
        resource_loader.get_system_prompt(),
        Some("Original system prompt.".into())
    );
}

#[tokio::test]
async fn system_and_append_prompt_discovery_and_sources() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join(".pi")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join(".pi/SYSTEM.md"), "Project system prompt.").unwrap();
    std::fs::write(cwd.join(".pi/APPEND_SYSTEM.md"), "Project append prompt.").unwrap();
    std::fs::write(agent_dir.join("SYSTEM.md"), "Global system prompt.").unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    assert_eq!(
        resource_loader.get_system_prompt().as_ref(),
        Some(&JsString::from("Project system prompt."))
    );
    assert_eq!(
        resource_loader.get_append_system_prompt(),
        vec!["Project append prompt."]
    );

    let untrusted = loader(&cwd, &agent_dir, false);
    untrusted.reload().await.unwrap();
    assert_eq!(
        untrusted.get_system_prompt().as_ref(),
        Some(&JsString::from("Global system prompt."))
    );
    assert!(untrusted.get_append_system_prompt().is_empty());
}

#[tokio::test]
async fn literal_prompts_are_not_exposed_as_sources() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let custom = temp.path().join("custom-system.md");
    std::fs::write(&custom, "Custom system prompt.").unwrap();
    let append = temp.path().join("custom-append.md");
    std::fs::write(&append, "Custom append prompt.").unwrap();

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        system_prompt: Some(custom.to_string_lossy().into_owned().into()),
        append_system_prompt: Some(vec![
            append.to_string_lossy().into_owned().into(),
            "Literal append prompt.".to_owned().into(),
        ]),
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    assert_eq!(
        resource_loader.get_system_prompt().as_ref(),
        Some(&JsString::from("Custom system prompt."))
    );
    assert_eq!(
        resource_loader.get_append_system_prompt(),
        vec!["Custom append prompt.", "Literal append prompt."]
    );

    let literal = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        system_prompt: Some("Literal system prompt.".to_owned().into()),
        ..Default::default()
    })
    .unwrap();
    literal.reload().await.unwrap();
    assert_eq!(
        literal.get_system_prompt().as_ref(),
        Some(&JsString::from("Literal system prompt."))
    );
}

#[tokio::test]
async fn invalid_prompt_frontmatter_reports_diagnostic_and_keeps_valid_sibling() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let prompt_dir = temp.path().join("prompts");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&prompt_dir).unwrap();
    let invalid_path = prompt_dir.join("invalid.md");
    std::fs::write(
        &invalid_path,
        "---\ndescription: Broken: unquoted colon\n---\nDo something.\n",
    )
    .unwrap();
    std::fs::write(prompt_dir.join("valid.md"), "Valid prompt content.").unwrap();

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        additional_prompt_template_paths: vec![prompt_dir.to_string_lossy().into_owned().into()],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();

    let prompts = resource_loader.get_prompts();
    assert_eq!(
        prompts.prompts.iter().map(|prompt| &prompt.name).collect::<Vec<_>>(),
        [&JsString::from("valid")]
    );
    assert_eq!(prompts.diagnostics.len(), 1);
    let diagnostic = &prompts.diagnostics[0];
    assert_eq!(
        diagnostic.diagnostic_type,
        pi_coding_agent::core::diagnostics::ResourceDiagnosticType::Warning
    );
    assert_eq!(
        diagnostic.path.as_ref(),
        Some(&JsString::from(invalid_path.to_str().unwrap()))
    );
    assert!(diagnostic.message.contains("line 1"), "{diagnostic:?}");
}

#[tokio::test]
async fn prompt_load_warnings_precede_collision_diagnostics() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let agent_prompts = agent_dir.join("prompts");
    let project_prompts = cwd.join(".pi/prompts");
    std::fs::create_dir_all(&agent_prompts).unwrap();
    std::fs::create_dir_all(&project_prompts).unwrap();
    std::fs::write(
        agent_prompts.join("invalid.md"),
        "---\ndescription: Broken: unquoted colon\n---\nDo something.\n",
    )
    .unwrap();
    std::fs::write(agent_prompts.join("duplicate.md"), "User prompt.").unwrap();
    std::fs::write(project_prompts.join("duplicate.md"), "Project prompt.").unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();

    let prompts = resource_loader.get_prompts();
    assert_eq!(prompts.prompts.len(), 1);
    assert_eq!(prompts.diagnostics.len(), 2);
    assert!(prompts.diagnostics[0].message.contains("line 1"));
    assert_eq!(prompts.diagnostics[1].message, "name \"/duplicate\" collision");
}

#[tokio::test]
async fn no_skills_still_loads_additional_skill_paths() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    write_skill(&agent_dir.join("skills/test-skill"), "test-skill", "A test skill");
    let custom = temp.path().join("custom-skills");
    write_skill(&custom.join("custom"), "custom", "Custom skill");

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        no_skills: true,
        additional_skill_paths: vec![custom.to_string_lossy().into_owned().into()],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    let skills = resource_loader.get_skills().skills;
    assert!(skills.iter().any(|skill| skill.name == "custom"));
    assert!(!skills.iter().any(|skill| skill.name == "test-skill"));
}

#[tokio::test]
async fn overrides_replace_loaded_resources() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();

    let injected = pi_coding_agent::core::skills::Skill {
        name: "injected".to_owned().into(),
        description: "Injected skill".to_owned().into(),
        file_path: "/fake/path".to_owned().into(),
        base_dir: "/fake".to_owned().into(),
        source_info: pi_coding_agent::core::source_info::create_synthetic_source_info(
            &JsString::from("/fake/path"),
            &pi_coding_agent::core::source_info::SyntheticSourceInfoOptions {
                source: "custom".to_owned().into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        disable_model_invocation: false,
    };
    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        skills_override: Some(Arc::new(move |_| {
            pi_coding_agent::core::resource_loader::LoadedSkills {
                skills: vec![injected.clone()],
                diagnostics: Vec::new(),
            }
        })),
        system_prompt_override: Some(Arc::new(|_| Some("Custom system prompt".to_owned().into()))),
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    assert_eq!(resource_loader.get_skills().skills.len(), 1);
    assert_eq!(resource_loader.get_skills().skills[0].name, "injected");
    assert_eq!(
        resource_loader.get_system_prompt().as_ref(),
        Some(&JsString::from("Custom system prompt"))
    );
}

#[tokio::test]
async fn extend_resources_loads_skills_and_prompts_with_metadata() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    let extra_skill = temp.path().join("extra-skills/extra-skill");
    write_skill(&extra_skill, "extra-skill", "Extra skill");
    let extra_prompts = temp.path().join("extra-prompts");
    std::fs::create_dir_all(&extra_prompts).unwrap();
    std::fs::write(
        extra_prompts.join("extra.md"),
        "---\ndescription: Extra prompt\n---\nExtra prompt content",
    )
    .unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    resource_loader
        .extend_resources(ResourceExtensionPaths {
            skill_paths: vec![ExtendedResourcePath {
                path: extra_skill.to_string_lossy().into_owned().into(),
                metadata: pi_coding_agent::core::package_manager::PathMetadata {
                    source: "extension:extra".to_owned().into(),
                    scope: pi_coding_agent::core::package_manager::SourceScope::Temporary,
                    origin: pi_coding_agent::core::package_manager::MetadataOrigin::TopLevel,
                    base_dir: Some(extra_skill.to_string_lossy().into_owned().into()),
                },
            }],
            prompt_paths: vec![ExtendedResourcePath {
                path: JsString::from(extra_prompts.join("extra.md").to_str().unwrap()),
                metadata: pi_coding_agent::core::package_manager::PathMetadata {
                    source: "extension:extra".to_owned().into(),
                    scope: pi_coding_agent::core::package_manager::SourceScope::Temporary,
                    origin: pi_coding_agent::core::package_manager::MetadataOrigin::TopLevel,
                    base_dir: Some(extra_prompts.to_string_lossy().into_owned().into()),
                },
            }],
            theme_paths: Vec::new(),
        })
        .unwrap();

    let skill = resource_loader
        .get_skills()
        .skills
        .into_iter()
        .find(|skill| skill.name == "extra-skill")
        .unwrap();
    assert_eq!(skill.source_info.source, "extension:extra");
    assert_eq!(
        skill.source_info.path,
        JsString::from(extra_skill.join("SKILL.md").to_str().unwrap())
    );
    let prompt = resource_loader
        .get_prompts()
        .prompts
        .into_iter()
        .find(|prompt| prompt.name == "extra")
        .unwrap();
    assert_eq!(prompt.source_info.source, "extension:extra");
    assert_eq!(
        prompt.source_info.path,
        JsString::from(extra_prompts.join("extra.md").to_str().unwrap())
    );
}

#[tokio::test]
async fn extension_conflicts_report_tools_and_flags() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();

    let first = factory(|api| {
        api.register_tool(tool_definition("duplicate-tool", "First")).unwrap();
        api.register_flag("duplicate-flag", None, FlagType::Boolean, None)
            .unwrap();
    });
    let second = factory(|api| {
        api.register_tool(tool_definition("duplicate-tool", "Second")).unwrap();
        api.register_flag("duplicate-flag", None, FlagType::Boolean, None)
            .unwrap();
    });
    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        event_bus: Some(Arc::new(create_event_bus())),
        extension_factories: vec![
            InlineExtension::Factory {
                extension_path: Some("<inline:first>".to_owned().into()),
                factory: first,
            },
            InlineExtension::Factory {
                extension_path: Some("<inline:second>".to_owned().into()),
                factory: second,
            },
        ],
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    let result = resource_loader.get_extensions();
    assert_eq!(result.extensions.len(), 2);
    let messages: Vec<JsString> = result.errors.iter().map(|error| error.error.clone()).collect();
    assert_eq!(
        messages,
        vec![
            "Tool \"duplicate-tool\" conflicts with <inline:first>",
            "Flag \"--duplicate-flag\" conflicts with <inline:first>",
        ]
    );
    assert_eq!(
        result.extensions[1].read().tools["duplicate-tool"].source_info.source,
        "inline"
    );
}
