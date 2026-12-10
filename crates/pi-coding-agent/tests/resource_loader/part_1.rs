use super::*;

#[test]
fn names_first_party_and_inline_extension_paths() {
    assert_eq!(
        first_party_extension_name(&JsString::from("<first-party:browser>")),
        Some(JsString::from("browser"))
    );
    assert_eq!(first_party_extension_name(&JsString::from("<inline>")), None);
    assert_eq!(first_party_extension_name(&JsString::from("<first-party:broken")), None);

    assert_eq!(
        inline_extension_name(&JsString::from("<first-party:browser>")),
        Some(JsString::from("browser"))
    );
    assert_eq!(
        inline_extension_name(&JsString::from("<inline>")),
        Some(JsString::from("inline"))
    );
    assert_eq!(inline_extension_name(&JsString::from("/tmp/extension.ts")), None);
    assert_eq!(inline_extension_name(&JsString::from("<>")), Some(JsString::from("")));
}

#[test]
fn resolves_prompt_input_files_and_literals() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("SYSTEM.md");
    fs::write(&path, "System prompt text.\n").unwrap();

    assert_eq!(
        resolve_prompt_input(Some(&JsString::from(path.to_str().unwrap())), "system prompt").as_ref(),
        Some(&JsString::from("System prompt text.\n"))
    );
    assert_eq!(
        resolve_prompt_input(Some(&JsString::from("Literal prompt text.")), "system prompt").as_ref(),
        Some(&JsString::from("Literal prompt text."))
    );
    assert_eq!(resolve_prompt_input(None, "system prompt"), None);
}

#[tokio::test]
async fn sdk_settings_overrides_survive_resource_reload_and_unrelated_save() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    let settings_path = agent_dir.join("settings.json");
    fs::write(
        &settings_path,
        r#"{"compaction":{"enabled":true},"retry":{"maxRetries":30}}"#,
    )
    .unwrap();

    let settings_manager = settings(&cwd, &agent_dir, true);
    let overrides: Settings = JsValue::from(json!({
        "compaction": {"enabled": false},
        "retry": {"maxRetries": 5}
    }))
    .as_object()
    .unwrap()
    .clone();
    settings_manager.lock().unwrap().apply_overrides(&overrides);

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: JsString::from(cwd.to_str().unwrap()),
        agent_dir: JsString::from(agent_dir.to_str().unwrap()),
        settings_manager: Some(Arc::clone(&settings_manager)),
        no_extensions: true,
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();

    {
        let manager = settings_manager.lock().unwrap();
        assert!(!manager.get_compaction_enabled());
        assert_eq!(manager.get_retry_settings().unwrap().max_retries, 5.0);
    }
    {
        let mut manager = settings_manager.lock().unwrap();
        manager.set_theme(&JsString::from("light"));
        manager.flush();
    }
    let persisted: serde_json::Value = serde_json::from_str(&fs::read_to_string(settings_path).unwrap()).unwrap();
    assert_eq!(
        persisted,
        json!({"compaction":{"enabled":true},"retry":{"maxRetries":30},"theme":"light"})
    );
}

#[tokio::test]
async fn starts_empty_and_discovers_skills_and_prompts() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    assert!(resource_loader.get_extensions().extensions.is_empty());
    assert!(resource_loader.get_skills().skills.is_empty());
    assert!(resource_loader.get_prompts().prompts.is_empty());
    assert!(resource_loader.get_themes().themes.is_empty());

    write_skill(&agent_dir.join("skills/test-skill"), "test-skill", "A test skill");
    std::fs::create_dir_all(agent_dir.join("prompts")).unwrap();
    std::fs::write(
        agent_dir.join("prompts/test-prompt.md"),
        "---\ndescription: A test prompt\n---\nPrompt.",
    )
    .unwrap();

    resource_loader.reload().await.unwrap();
    let skills = resource_loader.get_skills().skills;
    assert!(skills.iter().any(|skill| skill.name == "test-skill"));
    let prompts = resource_loader.get_prompts().prompts;
    assert!(prompts.iter().any(|prompt| prompt.name == "test-prompt"));
    assert_eq!(
        prompts
            .iter()
            .find(|prompt| prompt.name == "test-prompt")
            .unwrap()
            .source_info
            .source,
        "auto"
    );
}

#[tokio::test]
async fn nested_skill_ignore_rules_match_directories_after_reload() {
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
        let temp = TempDir::new().unwrap();
        let cwd = temp.path().join("project");
        let agent_dir = temp.path().join("agent");
        let skills_dir = agent_dir.join("skills");
        std::fs::create_dir_all(&cwd).unwrap();
        for path in skill_paths {
            let skill_dir = skills_dir.join(path);
            std::fs::create_dir_all(&skill_dir).unwrap();
            std::fs::write(
                skill_dir.join("SKILL.md"),
                "---\ndescription: Test skill\n---\nContent\n",
            )
            .unwrap();
        }
        std::fs::write(skills_dir.join("collection/.gitignore"), format!("{pattern}\n")).unwrap();

        let resource_loader = loader(&cwd, &agent_dir, true);
        resource_loader.reload().await.unwrap();
        let result = resource_loader.get_skills();
        assert!(result.diagnostics.is_empty(), "pattern: {pattern}");
        let mut names: Vec<_> = result.skills.iter().map(|skill| skill.name.clone()).collect();
        names.sort();
        let mut expected_names: Vec<_> = expected_names.iter().map(|name| JsString::from(*name)).collect();
        expected_names.sort();
        assert_eq!(names, expected_names, "pattern: {pattern}");
    }
}

#[tokio::test]
async fn project_resources_win_name_collisions() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(agent_dir.join("prompts")).unwrap();
    std::fs::create_dir_all(cwd.join(".pi/prompts")).unwrap();
    std::fs::write(agent_dir.join("prompts/commit.md"), "User prompt").unwrap();
    std::fs::write(cwd.join(".pi/prompts/commit.md"), "Project prompt").unwrap();
    write_skill(&agent_dir.join("skills/collision"), "collision-skill", "user");
    write_skill(&cwd.join(".pi/skills/collision"), "collision-skill", "project");
    std::fs::create_dir_all(agent_dir.join("themes")).unwrap();
    std::fs::create_dir_all(cwd.join(".pi/themes")).unwrap();
    std::fs::write(agent_dir.join("themes/collision.json"), theme_json("collision-theme")).unwrap();
    std::fs::write(cwd.join(".pi/themes/collision.json"), theme_json("collision-theme")).unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();

    let prompt = resource_loader
        .get_prompts()
        .prompts
        .into_iter()
        .find(|prompt| prompt.name == "commit")
        .unwrap();
    assert_eq!(
        prompt.file_path,
        JsString::from(cwd.join(".pi/prompts/commit.md").to_str().unwrap())
    );
    let skill = resource_loader
        .get_skills()
        .skills
        .into_iter()
        .find(|skill| skill.name == "collision-skill")
        .unwrap();
    assert_eq!(
        skill.file_path,
        JsString::from(cwd.join(".pi/skills/collision/SKILL.md").to_str().unwrap())
    );
    let themes = resource_loader.get_themes();
    let theme = themes
        .themes
        .iter()
        .find(|theme| theme.name.as_ref() == Some(&JsString::from("collision-theme")))
        .unwrap();
    assert_eq!(
        theme.source_path.as_ref(),
        Some(&JsString::from(cwd.join(".pi/themes/collision.json").to_str().unwrap()))
    );
    assert_eq!(themes.diagnostics.len(), 1);
    assert_eq!(themes.diagnostics[0].message, "name \"collision-theme\" collision");
    assert!(
        resource_loader
            .get_prompts()
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message == "name \"/commit\" collision")
    );
    assert!(
        resource_loader
            .get_skills()
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("collision-skill"))
    );
}

#[tokio::test]
async fn agents_context_files_layer_with_memory() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let nested = cwd.join("service");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(agent_dir.join("docs/local")).unwrap();
    std::fs::create_dir_all(cwd.join("docs/local")).unwrap();
    std::fs::write(agent_dir.join("AGENTS.md"), "global instructions").unwrap();
    std::fs::write(agent_dir.join("AGENTS.override.md"), "global override").unwrap();
    std::fs::write(agent_dir.join("docs/local/memory.md"), "Global memory must not load.").unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "project instructions").unwrap();
    std::fs::write(cwd.join("docs/local/memory.md"), "Project memory.").unwrap();
    std::fs::write(nested.join("AGENTS.md"), "service instructions").unwrap();
    std::fs::write(nested.join("AGENTS.override.md"), "service override").unwrap();

    let resource_loader = loader(&nested, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    let files = resource_loader.get_agents_files().agents_files;
    let contents: Vec<JsString> = files.iter().map(|file| file.content.clone()).collect();
    assert_eq!(
        contents,
        vec![
            "global instructions",
            "project instructions",
            "Project memory.",
            "service instructions"
        ]
    );
}

#[tokio::test]
async fn agents_family_suppresses_claude_family_across_directories() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let nested = cwd.join("src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join("CLAUDE.md"), "Ancestor Claude context.").unwrap();
    std::fs::write(nested.join("AGENTS.md"), "Nested agents context.").unwrap();

    let resource_loader = loader(&nested, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    assert_eq!(
        resource_loader.get_agents_files().agents_files,
        vec![pi_coding_agent::core::system_prompt::ContextFile {
            path: nested.join("AGENTS.md").to_string_lossy().into_owned().into(),
            content: "Nested agents context.".to_owned().into(),
        }]
    );
}

#[tokio::test]
async fn claude_family_loads_when_no_agents_family_exists() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    let nested = cwd.join("src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join("CLAUDE.md"), "Ancestor Claude context.").unwrap();
    std::fs::write(nested.join("CLAUDE.local.md"), "Nested Claude context.").unwrap();

    let resource_loader = loader(&nested, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    let contents: Vec<JsString> = resource_loader
        .get_agents_files()
        .agents_files
        .into_iter()
        .map(|file| file.content)
        .collect();
    assert_eq!(contents, vec!["Ancestor Claude context.", "Nested Claude context."]);
}

#[tokio::test]
async fn context_file_variants_dedupe_and_directories_are_ignored() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "Shared context.").unwrap();
    std::os::unix::fs::symlink(cwd.join("AGENTS.md"), cwd.join("AGENTS.MD")).unwrap();
    let directory_cwd = temp.path().join("directory-candidates");
    std::fs::create_dir_all(directory_cwd.join("AGENTS.md")).unwrap();
    std::fs::create_dir_all(directory_cwd.join("AGENTS.override.md")).unwrap();
    std::fs::write(directory_cwd.join("CLAUDE.md"), "Fallback instructions").unwrap();

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    let files = resource_loader.get_agents_files().agents_files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, JsString::from(cwd.join("AGENTS.md").to_str().unwrap()));

    let nested_loader = loader(&directory_cwd, &agent_dir, true);
    nested_loader.reload().await.unwrap();
    let nested_files = nested_loader.get_agents_files().agents_files;
    assert!(nested_files.iter().any(|file| file.content == "Fallback instructions"));
}

#[test]
fn startup_skips_directory_context_candidates_without_warning() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(project.join("AGENTS.md")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(project.join("CLAUDE.md"), "Fallback instructions.").unwrap();

    let output = run_resource_loader_startup(&project, &agent_dir, temp.path());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains(&format!(
            "Warning: Could not read {}",
            project.join("AGENTS.md").display()
        )),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn startup_does_not_read_global_memory_through_a_project_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let agent_dir = temp.path().join("agent");
    let global_memory = agent_dir.join("docs/local/memory.md");
    let project_memory = project.join("docs/local/memory.md");
    std::fs::create_dir_all(project_memory.parent().unwrap()).unwrap();
    std::fs::create_dir_all(global_memory.parent().unwrap()).unwrap();
    std::fs::write(&global_memory, "Global memory must not be read.").unwrap();
    std::fs::set_permissions(&global_memory, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&global_memory).is_ok() {
        // A privileged test process can read mode-000 files, so this host cannot prove the skip.
        std::fs::set_permissions(&global_memory, std::fs::Permissions::from_mode(0o600)).unwrap();
        return;
    }
    symlink(&global_memory, &project_memory).unwrap();

    let output = run_resource_loader_startup(&project, &agent_dir, temp.path());
    std::fs::set_permissions(&global_memory, std::fs::Permissions::from_mode(0o600)).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("memory.md"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn startup_warns_when_context_candidate_stat_is_denied() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let agent_dir = temp.path().join("agent");
    let memory_dir = project.join("docs/local");
    let memory = memory_dir.join("memory.md");
    std::fs::create_dir_all(&memory_dir).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(project.join("AGENTS.md"), "Project instructions.").unwrap();
    std::fs::write(&memory, "Project memory.").unwrap();
    std::fs::set_permissions(&memory_dir, std::fs::Permissions::from_mode(0o600)).unwrap();
    if std::fs::metadata(&memory).is_ok() {
        // A privileged test process can stat this path, so this host cannot prove the warning.
        std::fs::set_permissions(&memory_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }

    let output = run_resource_loader_startup(&project, &agent_dir, temp.path());
    std::fs::set_permissions(&memory_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!("Warning: Could not read {}", memory.display())),
        "{stderr}"
    );
}

/// Project trust gates `.pi` resources and project skill directories, not context files.
#[tokio::test]
async fn untrusted_project_loads_context_files_but_not_project_skills() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join(".agents/skills/local")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "Project instructions.").unwrap();
    std::fs::write(cwd.join("AGENTS.local.md"), "Local notes.").unwrap();
    std::fs::write(
        cwd.join(".agents/skills/local/SKILL.md"),
        "---\nname: local\ndescription: Project skill.\n---\nBody.\n",
    )
    .unwrap();

    let untrusted = loader(&cwd, &agent_dir, false);
    untrusted.reload().await.unwrap();
    let contents: Vec<JsString> = untrusted
        .get_agents_files()
        .agents_files
        .iter()
        .map(|file| file.content.clone())
        .collect();
    assert_eq!(contents, vec!["Project instructions.", "Local notes."]);
    assert!(untrusted.get_skills().skills.is_empty());

    let trusted = loader(&cwd, &agent_dir, true);
    trusted.reload().await.unwrap();
    let names: Vec<JsString> = trusted
        .get_skills()
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    assert_eq!(names, vec!["local"]);
}

#[tokio::test]
async fn no_context_files_skips_all_discovery() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(cwd.join("docs/local")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "Project instructions.").unwrap();
    std::fs::write(cwd.join("docs/local/memory.md"), "Project memory.").unwrap();

    let resource_loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(&cwd, &agent_dir, true)),
        no_context_files: true,
        ..Default::default()
    })
    .unwrap();
    resource_loader.reload().await.unwrap();
    assert!(resource_loader.get_agents_files().agents_files.is_empty());
}

#[cfg(unix)]
#[test]
fn rule_files_use_code_unit_order_and_skip_non_files() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let rules_dir = temp.path().join("rules");
    std::fs::create_dir_all(rules_dir.join("archive.md")).unwrap();
    std::fs::write(rules_dir.join("10-a.md"), "a rule.").unwrap();
    std::fs::write(rules_dir.join("10-B.md"), "B rule.").unwrap();
    let target = rules_dir.join("target");
    std::fs::write(&target, "linked rule.").unwrap();
    symlink(&target, rules_dir.join("10-c.md")).unwrap();
    symlink(rules_dir.join("missing-target.md"), rules_dir.join("broken.md")).unwrap();
    let loop_path = rules_dir.join("loop.md");
    symlink(&loop_path, &loop_path).unwrap();

    assert_eq!(
        load_rules_from_dir(&JsString::from(rules_dir.to_str().unwrap())).unwrap(),
        Some(JsString::from("B rule.\n\na rule.\n\nlinked rule."))
    );
}
