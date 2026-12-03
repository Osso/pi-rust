//! Coding-agent prompt templates (`core/prompt-templates.ts`).

use crate::core::skills::is_under_path;
use pi_js_compat::string::is_js_whitespace_unit;
use std::fs;

use pi_js_compat::js_json::{JsValue, encode_node_utf8};
use pi_js_compat::js_regex::{JsCaptures, JsRegex};
use serde::{Deserialize, Serialize};

use crate::config::package_config;
use crate::core::diagnostics::{ResourceDiagnostic, ResourceDiagnosticType};
use crate::core::source_info::{SourceInfo, SourceScope, SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::utils::frontmatter::parse_frontmatter;
use crate::utils::paths::{PathInputOptions, node_basename, node_dirname, node_join, process_cwd, resolve_path};
use pi_js_compat::js_json::JsString;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptTemplate {
    pub name: JsString,
    pub description: JsString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<JsString>,
    pub content: JsString,
    pub source_info: SourceInfo,
    pub file_path: JsString,
}

/// Parses command arguments with source-compatible quoting and whitespace handling.
pub fn parse_command_args(args_string: impl Into<JsString>) -> Vec<JsString> {
    let args_string = args_string.into();
    let units = args_string.units();
    let mut args = Vec::new();
    let mut current = JsString::default();
    let mut in_arg = false;
    let mut index = 0;

    while index < units.len() {
        let unit = units[index];
        if !in_arg
            && is_quote_unit(unit)
            && let Some((value, closing)) = read_quoted_argument(units, index)
        {
            current = value;
            index = closing + 1;
            in_arg = true;
            continue;
        }
        if is_js_whitespace_unit(unit) {
            if in_arg {
                args.push(std::mem::take(&mut current));
                in_arg = false;
            }
        } else {
            current.push_unit(unit);
            in_arg = true;
        }
        index += 1;
    }

    if in_arg {
        args.push(current);
    }
    args
}

fn is_quote_unit(unit: u16) -> bool {
    unit == u16::from(b'"') || unit == u16::from(b'\'')
}

fn read_quoted_argument(units: &[u16], opening: usize) -> Option<(JsString, usize)> {
    let quote = units[opening];
    let mut value = Vec::new();
    let mut start = opening + 1;
    while let Some(offset) = units[start..].iter().position(|&unit| unit == quote) {
        let closing = start + offset;
        let text = &units[start..closing];
        let slashes = text.iter().rev().take_while(|&&unit| unit == u16::from(b'\\')).count();
        let (removed, escaped) = if quote == u16::from(b'"') {
            (slashes.div_ceil(2), !slashes.is_multiple_of(2))
        } else {
            (slashes.min(1), slashes != 0)
        };
        value.extend_from_slice(&text[..text.len() - removed]);
        if !escaped {
            return Some((JsString::from_utf16(value), closing));
        }
        value.push(quote);
        start = closing + 1;
    }
    None
}

/// Substitutes `$1`, `$@`, `$ARGUMENTS`, defaults, and bash-style slices.
pub fn substitute_args(content: &JsString, args: &[JsString]) -> JsString {
    let all_args = JsString::join(args, " ");
    let has_argument_content = args.iter().any(|arg| !arg.is_empty());
    let pattern =
        JsRegex::new(r"\$\{([0-9]+|ARGUMENTS|@):-([^}]*)\}|\$\{@:([0-9]+)(?::([0-9]+))?\}|\$(ARGUMENTS|@|[0-9]+)")
            .expect("prompt template substitution regex is valid");
    pattern.replace_all_with(content, |captures| {
        substitution_value(captures, args, &all_args, has_argument_content)
    })
}

fn substitution_value(
    captures: &JsCaptures,
    args: &[JsString],
    all_args: &JsString,
    has_argument_content: bool,
) -> JsString {
    if let Some(target) = captures.get(1) {
        let target = target.text();
        let value = if target == "@" || target == "ARGUMENTS" {
            has_argument_content.then(|| all_args.clone())
        } else {
            positional_arg(args, &target).filter(|arg| !arg.is_empty())
        };
        return value.unwrap_or_else(|| captures.get(2).map(|value| value.text()).unwrap_or_default());
    }
    if let Some(slice_start) = captures.get(3) {
        let start = parse_position(&slice_start.text()).saturating_sub(1);
        let end = captures.get(4).map_or(args.len(), |length| {
            start.saturating_add(parse_position(&length.text())).min(args.len())
        });
        return args
            .get(start..end)
            .map_or_else(JsString::default, |slice| JsString::join(slice, " "));
    }
    let simple = captures.get(5).map(|value| value.text()).unwrap_or_default();
    if simple == "ARGUMENTS" || simple == "@" {
        return all_args.clone();
    }
    positional_arg(args, &simple).unwrap_or_default()
}

fn parse_position(text: &JsString) -> usize {
    // Captures contain ASCII digits only. Overflow behaves like an out-of-range JS slice index.
    text.units().iter().fold(0usize, |value, unit| {
        value
            .saturating_mul(10)
            .saturating_add(usize::from(*unit - u16::from(b'0')))
    })
}

fn positional_arg(args: &[JsString], text: &JsString) -> Option<JsString> {
    let index = parse_position(text).checked_sub(1)?;
    args.get(index).cloned()
}

#[derive(Debug, Clone)]
pub struct LoadPromptTemplatesOptions {
    pub cwd: JsString,
    pub agent_dir: JsString,
    pub prompt_paths: Vec<JsString>,
    pub include_defaults: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LoadPromptTemplatesResult {
    pub templates: Vec<PromptTemplate>,
    pub diagnostics: Vec<ResourceDiagnostic>,
}

impl LoadPromptTemplatesResult {
    fn append(&mut self, other: Self) {
        self.templates.extend(other.templates);
        self.diagnostics.extend(other.diagnostics);
    }
}

/// Loads global, project, and explicit prompt templates in source order.
pub fn load_prompt_templates(options: &LoadPromptTemplatesOptions) -> Result<LoadPromptTemplatesResult, JsString> {
    let process_cwd = process_cwd().map_err(|error| error.message().clone())?;
    let cwd = resolve_path(&options.cwd, &process_cwd, &PathInputOptions::default())
        .map_err(|error| error.message().clone())?;
    let agent_dir = resolve_path(&options.agent_dir, &process_cwd, &PathInputOptions::default())
        .map_err(|error| error.message().clone())?;
    let global = node_join(&agent_dir, "prompts");
    let project = node_join(node_join(&cwd, &package_config().config_dir_name), "prompts");
    let source_info = |path: &JsString| template_source_info(path, &global, &project);
    let mut loaded = LoadPromptTemplatesResult::default();
    if options.include_defaults {
        loaded.append(load_templates_from_dir(&global, &source_info));
        loaded.append(load_templates_from_dir(&project, &source_info));
    }
    for raw_path in &options.prompt_paths {
        loaded.append(load_explicit_prompt_path(raw_path, &cwd, &source_info)?);
    }
    Ok(loaded)
}

fn load_explicit_prompt_path(
    raw_path: &JsString,
    cwd: &JsString,
    source_info: &dyn Fn(&JsString) -> Result<SourceInfo, JsString>,
) -> Result<LoadPromptTemplatesResult, JsString> {
    let path = resolve_path(
        raw_path,
        cwd,
        &PathInputOptions {
            trim: true,
            ..Default::default()
        },
    )
    .map_err(|error| error.message().clone())?;
    let metadata = match read_prompt_metadata(&path) {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return Ok(LoadPromptTemplatesResult::default()),
        Err(message) => {
            return Ok(LoadPromptTemplatesResult {
                diagnostics: vec![prompt_warning(message, &path)],
                ..Default::default()
            });
        }
    };
    if metadata.is_dir() {
        return Ok(load_templates_from_dir(&path, source_info));
    }
    if metadata.is_file() && path.ends_with(".md") {
        return Ok(load_explicit_prompt_file(&path, source_info));
    }
    Ok(LoadPromptTemplatesResult::default())
}

fn read_prompt_metadata(path: &JsString) -> Result<Option<std::fs::Metadata>, JsString> {
    let encoded = encode_node_utf8(path);
    if !std::path::Path::new(&encoded).exists() {
        return Ok(None);
    }
    fs::metadata(&encoded)
        .map(Some)
        .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "stat", path))
}

fn load_explicit_prompt_file(
    path: &JsString,
    source_info: &dyn Fn(&JsString) -> Result<SourceInfo, JsString>,
) -> LoadPromptTemplatesResult {
    let source = match source_info(path) {
        Ok(source) => source,
        Err(message) => {
            return LoadPromptTemplatesResult {
                diagnostics: vec![prompt_warning(message, path)],
                ..Default::default()
            };
        }
    };
    let (template, diagnostics) = load_template_from_file(path, &source);
    LoadPromptTemplatesResult {
        templates: template.into_iter().collect(),
        diagnostics,
    }
}

fn template_source_info(path: &JsString, global: &JsString, project: &JsString) -> Result<SourceInfo, JsString> {
    let (scope, base_dir) = if is_under_path(path, global) {
        (Some(SourceScope::User), global.clone())
    } else if is_under_path(path, project) {
        (Some(SourceScope::Project), project.clone())
    } else {
        let metadata = fs::metadata(encode_node_utf8(path))
            .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "stat", path))?;
        (
            None,
            if metadata.is_dir() {
                path.clone()
            } else {
                node_dirname(path)
            },
        )
    };
    Ok(create_synthetic_source_info(
        path,
        &SyntheticSourceInfoOptions {
            source: "local".into(),
            scope,
            origin: None,
            base_dir: Some(base_dir),
        },
    ))
}

fn prompt_warning(message: JsString, path: &JsString) -> ResourceDiagnostic {
    ResourceDiagnostic {
        diagnostic_type: ResourceDiagnosticType::Warning,
        message,
        path: Some(path.clone()),
        collision: None,
    }
}

fn load_template_from_file(
    file_path: &JsString,
    source_info: &SourceInfo,
) -> (Option<PromptTemplate>, Vec<ResourceDiagnostic>) {
    let basename = node_basename(file_path);
    if basename.contains(' ') {
        let warning = prompt_warning("Prompt template filenames must not contain spaces.".into(), file_path);
        return (None, vec![warning]);
    }
    let name = basename
        .strip_suffix(".md")
        .filter(|stem| !stem.is_empty())
        .unwrap_or(basename);
    let bytes = match fs::read(encode_node_utf8(file_path)) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = pi_js_compat::node_fs::node_read_error(&error, file_path);
            return (None, vec![prompt_warning(message, file_path)]);
        }
    };
    let raw_content = JsString::from(String::from_utf8_lossy(&bytes).as_ref());
    match parse_prompt_template(&raw_content, name, file_path, source_info) {
        Ok(template) => (Some(template), Vec::new()),
        Err(message) => (None, vec![prompt_warning(message, file_path)]),
    }
}

fn parse_prompt_template(
    raw_content: &JsString,
    name: JsString,
    file_path: &JsString,
    source_info: &SourceInfo,
) -> Result<PromptTemplate, JsString> {
    let parsed = parse_frontmatter(raw_content).map_err(|error| error.message().clone())?;
    let mut description = parsed
        .frontmatter
        .get("description")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    if description.is_empty()
        && let Some(first_line) = parsed.body.split('\n').find(|line| !line.trim().is_empty())
    {
        description = first_line.slice(0, 60);
        if first_line.len() > 60 {
            description.push_str("...");
        }
    }
    let argument_hint = parsed
        .frontmatter
        .get("argument-hint")
        .and_then(JsValue::as_string)
        .filter(|hint| !hint.is_empty())
        .cloned();
    Ok(PromptTemplate {
        name,
        description,
        argument_hint,
        content: parsed.body,
        source_info: source_info.clone(),
        file_path: file_path.clone(),
    })
}

fn load_templates_from_dir(
    dir: &JsString,
    source_info: &dyn Fn(&JsString) -> Result<SourceInfo, JsString>,
) -> LoadPromptTemplatesResult {
    let mut loaded = LoadPromptTemplatesResult::default();
    // readdirSync throws as one operation; individual file errors become diagnostics.
    let entries = match fs::read_dir(encode_node_utf8(dir)) {
        Ok(entries) => entries,
        Err(_) => return loaded,
    };
    let mut entries = match entries.collect::<Result<Vec<_>, _>>() {
        Ok(entries) => entries,
        Err(_) => return loaded,
    };
    entries.sort_by(|left, right| {
        left.file_name()
            .as_encoded_bytes()
            .cmp(right.file_name().as_encoded_bytes())
    });
    for entry in entries {
        let name = JsString::from(entry.file_name().to_string_lossy().as_ref());
        let path = node_join(dir, &name);
        let is_file = fs::metadata(encode_node_utf8(&path)).is_ok_and(|metadata| metadata.is_file());
        if !is_file || !name.ends_with(".md") {
            continue;
        }
        let source = match source_info(&path) {
            Ok(source) => source,
            Err(_) => return loaded,
        };
        let (template, diagnostics) = load_template_from_file(&path, &source);
        if let Some(template) = template {
            loaded.templates.push(template);
        }
        loaded.diagnostics.extend(diagnostics);
    }
    loaded
}

/// Expands a `/template args` message when the template name matches.
pub fn expand_prompt_template(text: impl Into<JsString>, templates: &[PromptTemplate]) -> JsString {
    let text = text.into();
    if !text.starts_with('/') {
        return text;
    }
    let units = text.units();
    let end = units
        .iter()
        .skip(1)
        .position(|unit| is_js_whitespace_unit(*unit))
        .map_or(units.len(), |index| index + 1);
    let name = JsString::from_utf16(units[1..end].to_vec());
    let Some(template) = templates.iter().find(|template| name == template.name) else {
        return text;
    };
    let args = JsString::from_utf16(units[end..].to_vec()).trim_start();
    substitute_args(&template.content, &parse_command_args(args))
}
