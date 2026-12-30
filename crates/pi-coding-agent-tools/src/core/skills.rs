//! Coding-agent skill discovery (`core/skills.ts`), retaining native path and text units.
use std::collections::HashSet;
use std::fs;

use indexmap::IndexMap;
use pi_agent_core::harness::skills::{IgnoreMatcher, prefix_ignore_pattern};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use serde::{Deserialize, Serialize};

use crate::config::package_config;
use crate::core::diagnostics::{ResourceCollision, ResourceDiagnostic, ResourceDiagnosticType, ResourceType};
use crate::core::source_info::{SourceInfo, SourceScope, SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::utils::frontmatter::parse_frontmatter;
use crate::utils::paths::{
    PathInputOptions, canonicalize_path, node_basename, node_dirname, node_join, process_cwd, relative_path,
    resolve_path,
};

const MAX_NAME_LENGTH: usize = 64;
const MAX_DESCRIPTION_LENGTH: usize = 1024;
const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".ignore", ".fdignore"];
pub type SkillFrontmatter = JsObject;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub name: JsString,
    pub description: JsString,
    pub file_path: JsString,
    pub base_dir: JsString,
    pub source_info: SourceInfo,
    pub disable_model_invocation: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadSkillsResult {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct LoadSkillsFromDirOptions {
    pub dir: JsString,
    pub source: JsString,
}

pub fn load_skills_from_dir(options: &LoadSkillsFromDirOptions) -> Result<LoadSkillsResult, JsString> {
    load_skills_from_dir_internal(&options.dir, &options.source, true, None, None)
}

#[derive(Debug, Clone)]
pub struct LoadSkillsOptions {
    pub cwd: JsString,
    pub agent_dir: JsString,
    pub skill_paths: Vec<JsString>,
    pub include_defaults: bool,
}

fn resolve_skill_path(raw: &JsString, cwd: &JsString) -> Result<JsString, JsString> {
    let options = PathInputOptions {
        trim: true,
        ..Default::default()
    };
    resolve_path(raw, cwd, &options).map_err(|error| error.message().clone())
}

/// Explicit paths inside the default skill roots keep that root's source only when defaults are off.
fn explicit_skill_source(path: &JsString, include_defaults: bool, user: &JsString, project: &JsString) -> &'static str {
    if !include_defaults && is_under_path(path, user) {
        "user"
    } else if !include_defaults && is_under_path(path, project) {
        "project"
    } else {
        "path"
    }
}

pub fn load_skills(options: &LoadSkillsOptions) -> Result<LoadSkillsResult, JsString> {
    let process_cwd = process_cwd().map_err(|error| error.message().clone())?;
    let cwd = resolve_path(&options.cwd, &process_cwd, &Default::default()).map_err(|error| error.message().clone())?;
    let agent_dir =
        resolve_path(&options.agent_dir, &process_cwd, &Default::default()).map_err(|error| error.message().clone())?;
    let user = node_join(&agent_dir, "skills");
    let project = node_join(node_join(&cwd, &package_config().config_dir_name), "skills");
    let mut loaded = SkillAccumulator::default();
    if options.include_defaults {
        loaded.add(load_skills_from_dir_internal(&user, &"user".into(), true, None, None)?);
        loaded.add(load_skills_from_dir_internal(
            &project,
            &"project".into(),
            true,
            None,
            None,
        )?);
    }
    for raw in &options.skill_paths {
        let path = resolve_skill_path(raw, &cwd)?;
        if !exists_sync(&path) {
            loaded.diagnostics.push(warning("skill path does not exist", &path));
            continue;
        }
        let source = explicit_skill_source(&path, options.include_defaults, &user, &project);
        loaded.add(load_explicit_skill_path(&path, &source.into())?);
    }
    loaded.diagnostics.extend(loaded.collisions);
    Ok(LoadSkillsResult {
        skills: loaded.skills.into_values().collect(),
        diagnostics: loaded.diagnostics,
    })
}

fn load_explicit_skill_path(path: &JsString, source: &JsString) -> Result<LoadSkillsResult, JsString> {
    let diagnostic = match fs::metadata(encode_node_utf8(path)) {
        Ok(metadata) if metadata.is_dir() => return load_skills_from_dir_internal(path, source, true, None, None),
        Ok(metadata) if metadata.is_file() && path.ends_with(".md") => return Ok(load_skill_from_file(path, source)),
        Ok(_) => warning("skill path is not a markdown file", path),
        Err(error) => warning(error.to_string(), path),
    };
    Ok(LoadSkillsResult {
        skills: Vec::new(),
        diagnostics: vec![diagnostic],
    })
}

#[derive(Default)]
struct SkillAccumulator {
    skills: IndexMap<JsString, Skill>,
    real_paths: HashSet<JsString>,
    diagnostics: Vec<ResourceDiagnostic>,
    collisions: Vec<ResourceDiagnostic>,
}

impl SkillAccumulator {
    fn add(&mut self, result: LoadSkillsResult) {
        self.diagnostics.extend(result.diagnostics);
        for skill in result.skills {
            let real_path = canonicalize_path(&skill.file_path);
            if self.real_paths.contains(&real_path) {
                continue;
            }
            if let Some(existing) = self.skills.get(&skill.name) {
                self.collisions.push(ResourceDiagnostic {
                    diagnostic_type: ResourceDiagnosticType::Collision,
                    message: JsString::from("name \"") + &skill.name + "\" collision",
                    path: Some(skill.file_path.clone()),
                    collision: Some(ResourceCollision {
                        resource_type: ResourceType::Skill,
                        name: skill.name.clone(),
                        winner_path: existing.file_path.clone(),
                        loser_path: skill.file_path.clone(),
                        winner_source: None,
                        loser_source: None,
                    }),
                });
            } else {
                self.real_paths.insert(real_path);
                self.skills.insert(skill.name.clone(), skill);
            }
        }
    }
}

pub(crate) fn is_under_path(target: &JsString, root: &JsString) -> bool {
    target == root || target.starts_with(root.clone() + "/")
}

fn add_ignore_rules(matcher: &IgnoreMatcher, dir: &JsString, root: &JsString) -> Result<(), JsString> {
    let relative = relative_path(root, dir).map_err(|error| error.message().clone())?;
    let prefix = if relative.is_empty() { relative } else { relative + "/" };
    for filename in IGNORE_FILE_NAMES {
        // Ignore unavailable ignore files.
        let bytes = match fs::read(encode_node_utf8(&node_join(dir, filename))) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let content = JsString::from(String::from_utf8_lossy(&bytes).as_ref());
        let patterns: Vec<_> = content
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .filter_map(|line| prefix_ignore_pattern(line, &prefix))
            .collect();
        matcher.add(&patterns);
    }
    Ok(())
}

fn load_skills_from_dir_internal(
    dir: &JsString,
    source: &JsString,
    include_root: bool,
    matcher: Option<&IgnoreMatcher>,
    root: Option<&JsString>,
) -> Result<LoadSkillsResult, JsString> {
    let mut result = LoadSkillsResult::default();
    if !exists_sync(dir) {
        return Ok(result);
    }
    let root = root.unwrap_or(dir);
    let owned_matcher;
    let matcher = if let Some(matcher) = matcher {
        matcher
    } else {
        owned_matcher = IgnoreMatcher::new(root);
        &owned_matcher
    };
    add_ignore_rules(matcher, dir, root)?;
    // Preserve results already accumulated if directory traversal fails.
    match scan_skill_directory(dir, source, include_root, matcher, root, &mut result) {
        Ok(()) | Err(_) => Ok(result),
    }
}

fn scan_skill_directory(
    dir: &JsString,
    source: &JsString,
    include_root: bool,
    matcher: &IgnoreMatcher,
    root: &JsString,
    result: &mut LoadSkillsResult,
) -> Result<(), JsString> {
    let entries = read_sorted_dir(dir).map_err(|error| JsString::from(error.to_string()))?;
    if let Some(path) = find_declared_skill_path(&entries, dir, matcher)? {
        merge_skill_result(result, load_skill_from_file(&path, source));
        return Ok(());
    }
    for entry in entries {
        let Some(name) = utf8_entry_name(dir, &entry, &mut result.diagnostics) else {
            continue;
        };
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let path = node_join(dir, &name);
        let Ok(metadata) = fs::metadata(encode_node_utf8(&path)) else {
            continue;
        };
        if is_ignored(matcher, &path, metadata.is_dir())? {
            continue;
        }
        if metadata.is_dir() {
            merge_skill_result(
                result,
                load_skills_from_dir_internal(&path, source, false, Some(matcher), Some(root))?,
            );
        } else if metadata.is_file() && include_root && name.ends_with(".md") {
            merge_skill_result(result, load_skill_from_file(&path, source));
        }
    }
    Ok(())
}

/// Directory entries sorted by their raw name bytes.
pub(crate) fn read_sorted_dir(dir: &JsString) -> std::io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(encode_node_utf8(dir))?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|left, right| {
        left.file_name()
            .as_encoded_bytes()
            .cmp(right.file_name().as_encoded_bytes())
    });
    Ok(entries)
}

/// The entry name; a name that is not valid UTF-8 instead adds a skip warning naming its lossy path.
pub(crate) fn utf8_entry_name(
    dir: &JsString,
    entry: &fs::DirEntry,
    diagnostics: &mut Vec<ResourceDiagnostic>,
) -> Option<JsString> {
    let name = entry.file_name();
    let utf8_name = name.to_str().map(JsString::from);
    if utf8_name.is_none() {
        let lossy_path = node_join(dir, pi_js_compat::node_fs::decode_node_path(&name));
        diagnostics.push(ResourceDiagnostic::non_utf8_name(lossy_path));
    }
    utf8_name
}

fn find_declared_skill_path(
    entries: &[fs::DirEntry],
    dir: &JsString,
    matcher: &IgnoreMatcher,
) -> Result<Option<JsString>, JsString> {
    for entry in entries {
        if entry.file_name() != "SKILL.md" {
            continue;
        }
        let path = node_join(dir, "SKILL.md");
        let metadata = match fs::metadata(encode_node_utf8(&path)) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() || is_ignored(matcher, &path, false)? {
            continue;
        }
        return Ok(Some(path));
    }
    Ok(None)
}

fn is_ignored(matcher: &IgnoreMatcher, path: &JsString, directory: bool) -> Result<bool, JsString> {
    // IgnoreMatcher computes the relative path from its native root itself.
    matcher.ignores(path, directory).map_err(|error| error.message)
}

fn merge_skill_result(result: &mut LoadSkillsResult, next: LoadSkillsResult) {
    result.skills.extend(next.skills);
    result.diagnostics.extend(next.diagnostics);
}

fn load_skill_from_file(path: &JsString, source: &JsString) -> LoadSkillsResult {
    let is_declared_skill = node_basename(path) == "SKILL.md";
    let bytes = match fs::read(encode_node_utf8(path)) {
        Ok(bytes) => bytes,
        Err(error) => {
            return LoadSkillsResult {
                skills: vec![],
                diagnostics: vec![warning(
                    pi_js_compat::node_fs::node_fs_error(&error, "open", path),
                    path,
                )],
            };
        }
    };
    let parsed = parse_frontmatter(JsString::from(String::from_utf8_lossy(&bytes).as_ref()));
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(error) if is_declared_skill => {
            return LoadSkillsResult {
                skills: vec![],
                diagnostics: vec![warning(error.message().clone(), path)],
            };
        }
        Err(_) => {
            return LoadSkillsResult {
                skills: vec![],
                diagnostics: Vec::new(),
            };
        }
    };
    validate_skill(path, source, is_declared_skill, &parsed.frontmatter)
}

fn validate_skill(
    path: &JsString,
    source: &JsString,
    is_declared_skill: bool,
    frontmatter: &JsValue,
) -> LoadSkillsResult {
    let directory = node_dirname(path);
    let description = frontmatter.get("description").and_then(JsValue::as_string);
    let has_skill_description = description.is_some_and(|description| !description.trim().is_empty());
    if !is_declared_skill && !has_skill_description {
        return LoadSkillsResult::default();
    }
    let mut diagnostics: Vec<_> = validate_description(description)
        .into_iter()
        .map(|message| warning(message, path))
        .collect();
    let name = skill_name(frontmatter, &directory);
    diagnostics.extend(validate_name(&name).into_iter().map(|message| warning(message, path)));
    let Some(description) = description.filter(|description| !description.trim().is_empty()) else {
        return LoadSkillsResult {
            skills: vec![],
            diagnostics,
        };
    };
    let skill = Skill {
        name,
        description: description.clone(),
        file_path: path.clone(),
        base_dir: directory.clone(),
        source_info: create_skill_source_info(path, &directory, source),
        disable_model_invocation: frontmatter.get("disable-model-invocation") == Some(&JsValue::Bool(true)),
    };
    LoadSkillsResult {
        skills: vec![skill],
        diagnostics,
    }
}

/// Frontmatter `name`, or the skill directory name when it is missing or empty.
fn skill_name(frontmatter: &JsValue, directory: &JsString) -> JsString {
    frontmatter
        .get("name")
        .and_then(JsValue::as_string)
        .filter(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| node_basename(directory))
}

fn create_skill_source_info(path: &JsString, base: &JsString, source: &JsString) -> SourceInfo {
    let (source, scope) = if source == "user" {
        (JsString::from("local"), Some(SourceScope::User))
    } else if source == "project" {
        (JsString::from("local"), Some(SourceScope::Project))
    } else if source == "path" {
        (JsString::from("local"), None)
    } else {
        (source.clone(), None)
    };
    create_synthetic_source_info(
        path,
        &SyntheticSourceInfoOptions {
            source,
            scope,
            origin: None,
            base_dir: Some(base.clone()),
        },
    )
}

fn validate_name(name: &JsString) -> Vec<JsString> {
    let mut errors = Vec::new();
    if name.len() > MAX_NAME_LENGTH {
        errors.push(format!("name exceeds {MAX_NAME_LENGTH} characters ({})", name.len()).into());
    }
    if name.is_empty()
        || !name
            .units()
            .iter()
            .all(|unit| matches!(unit, 0x61..=0x7a | 0x30..=0x39 | 0x2d))
    {
        errors.push("name contains invalid characters (must be lowercase a-z, 0-9, hyphens only)".into());
    }
    if name.starts_with('-') || name.ends_with('-') {
        errors.push("name must not start or end with a hyphen".into());
    }
    if name.contains("--") {
        errors.push("name must not contain consecutive hyphens".into());
    }
    errors
}

fn validate_description(description: Option<&JsString>) -> Vec<JsString> {
    match description {
        None => vec!["description is required".into()],
        Some(description) if description.trim().is_empty() => vec!["description is required".into()],
        Some(description) if description.len() > MAX_DESCRIPTION_LENGTH => vec![
            format!(
                "description exceeds {MAX_DESCRIPTION_LENGTH} characters ({})",
                description.len()
            )
            .into(),
        ],
        Some(_) => vec![],
    }
}

pub fn format_skills_for_prompt(skills: &[Skill]) -> JsString {
    let visible: Vec<_> = skills.iter().filter(|skill| !skill.disable_model_invocation).collect();
    if visible.is_empty() {
        return JsString::default();
    }
    let root = most_common_skill_root(&visible);
    let mut lines: Vec<JsString> = vec![
        "\n\nThe following skills provide specialized instructions for specific tasks.".into(),
        "Use the read tool to load a skill's file when the task matches its description.".into(),
        "When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.".into(),
        "".into(), "<available_skills>".into(),
    ];
    if let Some(root) = &root {
        lines.push(
            JsString::from("Skill file: ") + escape_xml(root) + "/<name>/SKILL.md, unless a path follows the name.",
        );
    }
    for skill in visible {
        let mut line = JsString::from("- ") + escape_xml(&skill.name);
        if root.is_none() || named_skill_root(skill) != root {
            line = line + " (" + escape_xml(&skill.file_path) + ")";
        }
        lines.push(line + ": " + escape_xml(&skill.description));
    }
    lines.push("</available_skills>".into());
    JsString::join(lines, "\n")
}

/// The directory that holds `<name>/SKILL.md`, or `None` when the skill is stored under another name.
fn named_skill_root(skill: &Skill) -> Option<JsString> {
    skill
        .file_path
        .strip_suffix(JsString::from("/") + skill.name.clone() + "/SKILL.md")
}

fn most_common_skill_root(skills: &[&Skill]) -> Option<JsString> {
    let mut counts = IndexMap::<JsString, usize>::new();
    for root in skills.iter().filter_map(|skill| named_skill_root(skill)) {
        *counts.entry(root).or_default() += 1;
    }
    counts.into_iter().max_by_key(|(_, count)| *count).map(|(root, _)| root)
}

fn escape_xml(text: &JsString) -> JsString {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn warning(message: impl Into<JsString>, path: &JsString) -> ResourceDiagnostic {
    ResourceDiagnostic {
        diagnostic_type: ResourceDiagnosticType::Warning,
        message: message.into(),
        path: Some(path.clone()),
        collision: None,
    }
}
