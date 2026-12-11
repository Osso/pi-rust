//! Built-in and skill commands win over prompt templates of the same name
//! (user decision 2026-12-11, QA r142 EDW F2/F3).

use super::*;
use pi_coding_agent::core::package_manager::{MetadataOrigin, PathMetadata, SourceScope};

fn path_string(path: &Path) -> JsString {
    JsString::from(path.to_str().unwrap())
}

fn write_template(prompts: &Path, file_name: &str) {
    std::fs::create_dir_all(prompts).unwrap();
    std::fs::write(prompts.join(file_name), "---\ndescription: tpl\n---\nTEMPLATE\n").unwrap();
}

/// (message, loser path, winner path) of each prompt collision diagnostic.
fn prompt_collisions(loader: &DefaultResourceLoader) -> Vec<(JsString, JsString, JsString)> {
    let mut collisions: Vec<_> = loader
        .get_prompts()
        .diagnostics
        .into_iter()
        .filter_map(|diagnostic| {
            let collision = diagnostic.collision?;
            Some((diagnostic.message, collision.loser_path, collision.winner_path))
        })
        .collect();
    collisions.sort_by(|left, right| left.0.cmp(&right.0));
    collisions
}

fn prompt_names(loader: &DefaultResourceLoader) -> Vec<JsString> {
    loader
        .get_prompts()
        .prompts
        .into_iter()
        .map(|prompt| prompt.name)
        .collect()
}

#[tokio::test]
async fn templates_named_like_builtin_or_skill_commands_are_skipped_with_collisions() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let prompts = agent_dir.join("prompts");
    for file_name in ["compact.md", "skill:alpha.md", "keep.md"] {
        write_template(&prompts, file_name);
    }
    write_skill(&agent_dir.join("skills/alpha"), "alpha", "Alpha skill");

    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();

    assert_eq!(prompt_names(&resource_loader), vec![JsString::from("keep")]);
    let skill = path_string(&agent_dir.join("skills/alpha/SKILL.md"));
    assert_eq!(
        prompt_collisions(&resource_loader),
        vec![
            (
                "name \"/compact\" collision with built-in command".into(),
                path_string(&prompts.join("compact.md")),
                "<builtin>".into(),
            ),
            (
                JsString::from("name \"/skill:alpha\" collision with skill ") + &skill,
                path_string(&prompts.join("skill:alpha.md")),
                skill,
            ),
        ]
    );
}

#[tokio::test]
async fn extension_skill_removes_loaded_template_with_its_command_name() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    write_template(&agent_dir.join("prompts"), "skill:beta.md");
    let resource_loader = loader(&cwd, &agent_dir, true);
    resource_loader.reload().await.unwrap();
    assert_eq!(prompt_names(&resource_loader), vec![JsString::from("skill:beta")]);

    let skill_dir = temp.path().join("extension-skills/beta");
    write_skill(&skill_dir, "beta", "Beta skill");
    let metadata = PathMetadata {
        source: "extension:extra".into(),
        scope: SourceScope::Temporary,
        origin: MetadataOrigin::TopLevel,
        base_dir: Some(path_string(&skill_dir)),
    };
    resource_loader
        .extend_resources(ResourceExtensionPaths {
            skill_paths: vec![ExtendedResourcePath {
                path: path_string(&skill_dir),
                metadata,
            }],
            prompt_paths: Vec::new(),
            theme_paths: Vec::new(),
        })
        .unwrap();

    assert!(prompt_names(&resource_loader).is_empty());
    let template = path_string(&agent_dir.join("prompts/skill:beta.md"));
    let skill = path_string(&skill_dir.join("SKILL.md"));
    let message = JsString::from("name \"/skill:beta\" collision with skill ") + &skill;
    assert_eq!(prompt_collisions(&resource_loader), vec![(message, template, skill)]);
}
