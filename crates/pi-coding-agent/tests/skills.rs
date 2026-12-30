use pi_js_compat::js_json::JsString;
use std::fs;

use pi_coding_agent::core::skills::{LoadSkillsFromDirOptions, format_skills_for_prompt, load_skills_from_dir};
use tempfile::TempDir;

#[test]
fn loads_a_valid_skill_with_synthetic_source_info() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("valid-skill");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: valid-skill\ndescription: A valid skill for testing purposes.\n---\n",
    )
    .unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert_eq!(result.diagnostics, Vec::new());
    assert_eq!(result.skills.len(), 1);
    let skill = &result.skills[0];
    assert_eq!(skill.name, "valid-skill");
    assert_eq!(skill.description, "A valid skill for testing purposes.");
    assert_eq!(skill.source_info.source, "test");
    assert_eq!(
        skill.source_info.scope,
        pi_coding_agent::core::source_info::SourceScope::Temporary
    );
    assert_eq!(skill.base_dir, JsString::from(dir.to_str().unwrap()));
    assert!(!skill.disable_model_invocation);
}

#[test]
fn warns_but_keeps_skills_with_invalid_names() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("invalid-name-chars");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: Invalid_Name\ndescription: Invalid characters.\n---\n",
    )
    .unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert_eq!(result.skills.len(), 1);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("invalid characters"))
    );
}

#[test]
fn skips_skills_without_a_description() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("missing-description");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), "---\nname: missing-description\n---\n").unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert!(result.skills.is_empty());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("description is required"))
    );
}

#[test]
fn treats_non_string_yaml_name_and_description_as_missing() {
    let temp = TempDir::new().unwrap();
    let numeric_name = temp.path().join("numeric");
    let boolean_description = temp.path().join("bool-desc");
    fs::create_dir_all(&numeric_name).unwrap();
    fs::create_dir_all(&boolean_description).unwrap();
    fs::write(
        numeric_name.join("SKILL.md"),
        "---\nname: 2048\ndescription: Numeric name skill\n---\nBody\n",
    )
    .unwrap();
    fs::write(
        boolean_description.join("SKILL.md"),
        "---\ndescription: true\n---\nBody\n",
    )
    .unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: temp.path().to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert_eq!(result.skills.len(), 1);
    assert_eq!(result.skills[0].name, "numeric");
    assert_eq!(result.skills[0].description, "Numeric name skill");
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].message, "description is required");
    assert_eq!(
        result.diagnostics[0].path.as_ref(),
        Some(&JsString::from(
            boolean_description.join("SKILL.md").to_string_lossy().as_ref()
        ))
    );
}

#[test]
fn ignores_root_markdown_docs_that_do_not_declare_skills() {
    let temp = TempDir::new().unwrap();
    let nested_skill = temp.path().join("nested-skill");
    fs::create_dir_all(&nested_skill).unwrap();
    fs::write(temp.path().join("README.md"), "# Shared skills\n\nDocumentation.").unwrap();
    fs::write(temp.path().join("AGENTS.md"), "# Agent notes\n\nDocumentation.").unwrap();
    fs::write(
        temp.path().join("CLAUDE.md"),
        "---\ndescription: [invalid\n---\n\nDocumentation.",
    )
    .unwrap();
    fs::write(
        temp.path().join("root.md"),
        "---\nname: root\ndescription: Root skill\n---\nRoot content",
    )
    .unwrap();
    fs::write(
        nested_skill.join("SKILL.md"),
        "---\nname: nested-skill\n---\nNested content",
    )
    .unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: temp.path().to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    let names: Vec<JsString> = result.skills.iter().map(|skill| skill.name.clone()).collect();
    assert_eq!(names, vec![JsString::from("root")]);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        result.diagnostics[0].path.as_ref(),
        Some(&JsString::from(
            nested_skill.join("SKILL.md").to_string_lossy().as_ref()
        ))
    );
    assert_eq!(result.diagnostics[0].message, "description is required");
}

#[test]
fn invalid_yaml_reports_one_warning_at_the_file() {
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("invalid-yaml");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("SKILL.md");
    fs::write(&path, "---\nname: invalid-yaml\ndescription: [unclosed bracket\n---\n").unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert!(result.skills.is_empty());
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        result.diagnostics[0].path.as_ref(),
        Some(&JsString::from(path.to_string_lossy().as_ref()))
    );
    assert!(result.diagnostics[0].message.contains("line"));
}

#[test]
fn unreadable_skill_reports_the_node_read_error() {
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::new().unwrap();
    let dir = temp.path().join("locked");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("SKILL.md");
    fs::write(&path, "---\nname: locked\ndescription: d\n---\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&path).is_ok() {
        return; // Running with CAP_DAC_OVERRIDE; the file stays readable.
    }

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert!(result.skills.is_empty());
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        result.diagnostics[0].message,
        format!("EACCES: permission denied, open '{}'", path.display())
    );
}

#[test]
fn prefers_the_directory_root_skill_and_skips_dot_directories() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("root-skill-preferred");
    fs::create_dir_all(root.join("nested-child")).unwrap();
    fs::write(root.join("SKILL.md"), "---\ndescription: Root skill should win.\n---\n").unwrap();
    fs::write(
        root.join("nested-child").join("SKILL.md"),
        "---\ndescription: Nested skill should be ignored.\n---\n",
    )
    .unwrap();
    fs::create_dir_all(temp.path().join(".hidden")).unwrap();
    fs::write(
        temp.path().join(".hidden").join("SKILL.md"),
        "---\ndescription: Hidden skill.\n---\n",
    )
    .unwrap();

    let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: root.to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();

    assert_eq!(result.skills.len(), 1);
    assert_eq!(result.skills[0].description, "Root skill should win.");

    let tree = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: temp.path().to_string_lossy().into_owned().into(),
        source: "test".to_owned().into(),
    })
    .unwrap();
    assert!(
        tree.skills
            .iter()
            .all(|skill| skill.name != ".hidden" && !skill.file_path.contains(".hidden"))
    );
}

#[test]
fn rebases_nested_ignore_patterns_and_escaped_literal_directory_names() {
    let temp = TempDir::new().unwrap();
    let skills_dir = temp.path().join("skills");
    let skill_paths = [
        "collection/drafts/direct",
        "collection/tools/drafts/deep-draft",
        "collection/tools/kept",
        "collection/tools/!literal/bang",
        "collection/tools/#literal/hash",
        "outside/drafts/outside",
    ];
    for path in skill_paths {
        let skill_dir = skills_dir.join(path);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\ndescription: Test skill\n---\nContent\n",
        )
        .unwrap();
    }

    let ignore_cases: [(&str, &[&str]); 5] = [
        ("drafts/", &["bang", "hash", "kept", "outside"]),
        ("/drafts/", &["bang", "deep-draft", "hash", "kept", "outside"]),
        ("tools/drafts/", &["bang", "direct", "hash", "kept", "outside"]),
        ("SKILL.md\n!tools/kept/SKILL.md", &["kept", "outside"]),
        ("\\!literal/\n\\#literal/", &["deep-draft", "direct", "kept", "outside"]),
    ];

    for (pattern, expected_names) in ignore_cases {
        fs::write(skills_dir.join("collection/.gitignore"), format!("{pattern}\n")).unwrap();
        let result = load_skills_from_dir(&LoadSkillsFromDirOptions {
            dir: skills_dir.to_string_lossy().into_owned().into(),
            source: "test".to_owned().into(),
        })
        .unwrap();
        assert!(result.diagnostics.is_empty(), "pattern: {pattern}");
        let mut names: Vec<_> = result.skills.iter().map(|skill| skill.name.clone()).collect();
        names.sort();
        let mut expected_names: Vec<_> = expected_names.iter().map(|name| JsString::from(*name)).collect();
        expected_names.sort();
        assert_eq!(names, expected_names, "pattern: {pattern}");
    }
}

fn prompt_skill(name: &str, description: &str, file_path: &str) -> pi_coding_agent::core::skills::Skill {
    pi_coding_agent::core::skills::Skill {
        name: name.into(),
        description: description.into(),
        file_path: file_path.into(),
        base_dir: file_path.trim_end_matches("/SKILL.md").into(),
        source_info: pi_coding_agent::core::source_info::create_synthetic_source_info(
            &JsString::from(file_path),
            &pi_coding_agent::core::source_info::SyntheticSourceInfoOptions {
                source: "test".to_owned().into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        disable_model_invocation: false,
    }
}

#[test]
fn skill_list_names_the_shared_root_once_and_other_paths_in_full() {
    let mut hidden = prompt_skill("hidden", "Hidden.", "/skills/hidden/SKILL.md");
    hidden.disable_model_invocation = true;
    let prompt = format_skills_for_prompt(&[
        prompt_skill("local", "Project skill.", "/project/skills/local/SKILL.md"),
        prompt_skill("commit", "Use <now> & \"later\".", "/skills/commit/SKILL.md"),
        hidden,
        prompt_skill("plan-md", "Plan.", "/skills/plan.md/SKILL.md"),
        prompt_skill("verify", "Verify.", "/skills/verify/SKILL.md"),
    ])
    .to_utf8_lossy();
    assert!(prompt.starts_with("\n\nThe following skills provide specialized instructions"));
    let list = &prompt[prompt.find("<available_skills>").unwrap()..];
    assert_eq!(
        list,
        "<available_skills>\n\
         Skill file: /skills/<name>/SKILL.md, unless a path follows the name.\n\
         - local (/project/skills/local/SKILL.md): Project skill.\n\
         - commit: Use &lt;now&gt; &amp; \"later\".\n\
         - plan-md (/skills/plan.md/SKILL.md): Plan.\n\
         - verify: Verify.\n\
         </available_skills>"
    );
}

#[test]
fn skill_list_without_a_shared_root_gives_each_path() {
    let prompt = format_skills_for_prompt(&[prompt_skill("plan-md", "Plan.", "/skills/plan.md/SKILL.md")]);
    assert!(prompt.contains("<available_skills>\n- plan-md (/skills/plan.md/SKILL.md): Plan.\n</available_skills>"));
}
