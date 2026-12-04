//! Formatting for the startup and reload resource listings (`loaded-resources-format.ts`).

use crate::core::diagnostics::{ResourceDiagnostic, ResourceDiagnosticType};
use crate::core::source_info::{SourceInfo, SourceScope};
use crate::modes::interactive::theme::{Theme, ThemeColor, with_theme};
use crate::utils::git::parse_git_url;
use crate::utils::paths::{
    get_cwd_relative_path, node_basename, node_extname, node_is_absolute, node_resolve, relative_path_after_resolving,
    shorten_home_path,
};
use indexmap::IndexMap;
use pi_js_compat::{js_format, js_json::JsString, js_regex::JsRegex as Regex};
use std::collections::HashMap;
use std::sync::OnceLock;

fn node_modules_path_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"node_modules/(@?[^/]+(?:/[^/]+)?)/(.*)").expect("valid npm path regex"))
}

fn git_path_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"git/[^/]+/[^/]+/(.*)").expect("valid git path regex"))
}

pub(super) type ResourceDisplayResult<T> = Result<T, pi_js_compat::node_error::NativeNodeError>;

pub(super) fn format_display_path(path: &JsString) -> ResourceDisplayResult<JsString> {
    if !node_is_absolute(path) {
        return Ok(path.clone());
    }
    let home = pi_js_compat::node_os::homedir()?;
    format_display_path_under(path, &home)
}

/// `formatDisplayPath`: unlike `shortenHomePath`, a home child named `..x` stays unshortened.
fn format_display_path_under(path: &JsString, home: &JsString) -> ResourceDisplayResult<JsString> {
    // Node path.relative("", path) uses the current directory for an empty home.
    let cwd;
    let home = if home.is_empty() {
        cwd = pi_js_compat::process_cwd::cwd()?;
        &cwd
    } else {
        home
    };
    let shortened = shorten_home_path(path, home)?;
    Ok(if shortened.starts_with("~/..") {
        path.clone()
    } else {
        shortened
    })
}

#[cfg(test)]
#[test]
fn loaded_resource_empty_home_resolves_against_cwd() {
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    let empty = JsString::default();
    assert_eq!(format_display_path_under(&cwd, &empty).unwrap(), "~");
    let child = cwd + "/AGENTS.md";
    assert_eq!(format_display_path_under(&child, &empty).unwrap(), "~/AGENTS.md");
}

#[cfg(test)]
#[test]
fn format_display_path_keeps_dot_dot_named_home_children() {
    let home = JsString::from("/home/alex");
    for (path, expected) in [
        ("/home/alex", "~"),
        ("/home/alex/notes", "~/notes"),
        ("/home/alex/..backup", "/home/alex/..backup"),
        ("/home/alex/a/..b", "~/a/..b"),
        ("/home/alex-work/x", "/home/alex-work/x"),
    ] {
        assert_eq!(
            format_display_path_under(&JsString::from(path), &home).unwrap(),
            expected,
            "{path}"
        );
    }
}

pub(super) fn format_extension_display_path(path: &JsString) -> ResourceDisplayResult<JsString> {
    let display = format_display_path(path)?;
    let display = display.strip_suffix("/index.ts").unwrap_or(display);
    Ok(display.strip_suffix("/index.js").unwrap_or(display))
}

pub(super) fn format_context_path(path: &JsString, cwd: &JsString) -> ResourceDisplayResult<JsString> {
    let cwd = node_resolve("", cwd).map_err(resource_path_error)?;
    let absolute = node_resolve(&cwd, path).map_err(resource_path_error)?;
    if let Some(relative) = get_cwd_relative_path(&absolute, &cwd).map_err(resource_path_error)? {
        return Ok(relative);
    }
    format_display_path(&absolute)
}

fn resource_path_error(error: crate::utils::paths::PathError) -> pi_js_compat::node_error::NativeNodeError {
    error
        .native_error()
        .expect("lexical path resolution errors retain their native cause")
        .clone()
}

fn normalize_slashes(path: &JsString) -> JsString {
    path.replace('\\', "/")
}

pub(super) fn get_short_path(
    full_path: &JsString,
    source_info: Option<&SourceInfo>,
) -> ResourceDisplayResult<JsString> {
    if let Some(source_info) = source_info
        && let Some(base_dir) = source_info.base_dir.as_ref().filter(|dir| !dir.is_empty())
        && is_package_source(Some(source_info))
    {
        let relative = relative_path_after_resolving(base_dir, full_path).map_err(resource_path_error)?;
        if !relative.is_empty() && relative != "." && !relative.starts_with("..") && !node_is_absolute(&relative) {
            return Ok(normalize_slashes(&relative));
        }
    }

    let source = source_info.map(|info| &info.source);
    if source.is_some_and(|source| source.starts_with("npm:"))
        && let Some(captures) = node_modules_path_regex().captures(full_path)
        && let Some(path) = captures.get(2)
    {
        return Ok(path.text());
    }
    if source.is_some_and(|source| source.starts_with("git:"))
        && let Some(captures) = git_path_regex().captures(full_path)
        && let Some(path) = captures.get(1)
    {
        return Ok(path.text());
    }
    format_display_path(full_path)
}

pub(super) fn get_compact_path_label(
    resource_path: &JsString,
    source_info: Option<&SourceInfo>,
) -> ResourceDisplayResult<JsString> {
    let short_path = get_short_path(resource_path, source_info)?;
    let last = compact_segments(&short_path)
        .next_back()
        .map(|units| JsString::from_utf16(units.to_vec()));
    Ok(last.unwrap_or(short_path))
}

fn get_compact_package_source_label(source_info: Option<&SourceInfo>) -> JsString {
    let source = source_info.map(|info| info.source.clone()).unwrap_or_default();
    if let Some(stripped) = source.strip_prefix("npm:") {
        return if stripped.is_empty() {
            source.to_owned()
        } else {
            stripped.to_owned()
        };
    }
    if let Some(git_source) = parse_git_url(&source) {
        return if git_source.path.is_empty() {
            source.to_owned()
        } else {
            git_source.path
        };
    }
    source.to_owned()
}

pub(super) fn get_compact_extension_label(
    resource_path: &JsString,
    source_info: Option<&SourceInfo>,
) -> ResourceDisplayResult<JsString> {
    if !is_package_source(source_info) {
        return get_compact_path_label(resource_path, source_info);
    }
    let source_label = get_compact_package_source_label(source_info);
    if source_label.is_empty() {
        return get_compact_path_label(resource_path, source_info);
    }
    let short_path = normalize_slashes(&get_short_path(resource_path, source_info)?);
    let package_path = short_path.strip_prefix("extensions/").unwrap_or(short_path.clone());
    let parsed = parse_posix_path(&package_path);
    if parsed.name == "index" {
        if parsed.dir.is_empty() || parsed.dir == "." {
            return Ok(source_label);
        }
        return Ok(js_format!("{}:{}", source_label, parsed.dir));
    }
    Ok(js_format!("{}:{}", source_label, package_path))
}

struct ParsedPath {
    dir: JsString,
    name: JsString,
}

fn parse_posix_path(path: &JsString) -> ParsedPath {
    let base = node_basename(path);
    let extension = node_extname(&base);
    let units = path.units();
    let root_length = usize::from(units.first() == Some(&u16::from(b'/')));
    let last_component_end = units.iter().rposition(|unit| *unit != u16::from(b'/'));
    let directory_end = last_component_end
        .and_then(|end| units[..=end].iter().rposition(|unit| *unit == u16::from(b'/')))
        .unwrap_or(root_length)
        .max(root_length);
    ParsedPath {
        dir: path.slice(0, directory_end),
        name: base.slice(0, base.len() - extension.len()),
    }
}

pub(super) fn get_compact_display_path_segments(resource_path: &JsString) -> ResourceDisplayResult<Vec<JsString>> {
    let display = format_display_path(resource_path)?;
    Ok(compact_segments(&display)
        .map(|units| JsString::from_utf16(units.to_vec()))
        .collect())
}

fn compact_segments(path: &JsString) -> impl DoubleEndedIterator<Item = &[u16]> {
    path.units()
        .split(|&unit| unit == u16::from(b'/') || unit == u16::from(b'\\'))
        .filter(|part| !part.is_empty() && *part != [u16::from(b'~')])
}

fn compact_non_package_extension_label(
    resource_path: &JsString,
    index: usize,
    all_paths: &[Vec<JsString>],
) -> ResourceDisplayResult<JsString> {
    let Some(segments) = all_paths.get(index) else {
        return get_compact_path_label(resource_path, None);
    };
    if segments.is_empty() {
        return get_compact_path_label(resource_path, None);
    }
    for segment_count in 1..=segments.len() {
        let start = segments.len() - segment_count;
        let candidate = &segments[start..];
        let unique = all_paths
            .iter()
            .enumerate()
            .all(|(i, other)| i == index || !other.ends_with(candidate));
        if unique {
            return Ok(JsString::join(candidate, "/"));
        }
    }
    Ok(JsString::join(segments, "/"))
}

pub(super) fn get_compact_extension_labels(
    extensions: &[(JsString, Option<SourceInfo>)],
) -> ResourceDisplayResult<Vec<JsString>> {
    let non_package: Vec<&(JsString, Option<SourceInfo>)> = extensions
        .iter()
        .filter(|(_, source_info)| !is_package_source(source_info.as_ref()))
        .collect();
    let non_package_segments: Vec<Vec<JsString>> = non_package
        .iter()
        .map(|(path, _)| {
            let mut segments = get_compact_display_path_segments(path)?;
            if segments.len() > 1
                && segments
                    .last()
                    .is_some_and(|last| last == "index.ts" || last == "index.js")
            {
                segments.pop();
            }
            Ok(segments)
        })
        .collect::<ResourceDisplayResult<_>>()?;

    extensions
        .iter()
        .map(|(path, source_info)| {
            if is_package_source(source_info.as_ref()) {
                return get_compact_extension_label(path, source_info.as_ref());
            }
            match non_package.iter().position(|(candidate, _)| candidate == path) {
                Some(index) => compact_non_package_extension_label(path, index, &non_package_segments),
                None => get_compact_path_label(path, source_info.as_ref()),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DisplaySourceInfo {
    pub label: JsString,
    pub scope_label: Option<JsString>,
    pub color: ThemeColor,
}

pub(super) fn get_display_source_info(source_info: Option<&SourceInfo>) -> DisplaySourceInfo {
    let source = source_info
        .map(|info| info.source.clone())
        .unwrap_or_else(|| "local".into());
    let scope = source_info.map(|info| info.scope).unwrap_or(SourceScope::Project);
    if source == "local" {
        return match scope {
            SourceScope::User => DisplaySourceInfo {
                label: JsString::from("user"),
                scope_label: None,
                color: ThemeColor::Muted,
            },
            SourceScope::Project => DisplaySourceInfo {
                label: JsString::from("project"),
                scope_label: None,
                color: ThemeColor::Muted,
            },
            SourceScope::Temporary => DisplaySourceInfo {
                label: JsString::from("path"),
                scope_label: Some(JsString::from("temp")),
                color: ThemeColor::Muted,
            },
        };
    }
    if source == "cli" {
        return DisplaySourceInfo {
            label: JsString::from("path"),
            scope_label: (scope == SourceScope::Temporary).then(|| JsString::from("temp")),
            color: ThemeColor::Muted,
        };
    }
    let scope_label = match scope {
        SourceScope::User => Some(JsString::from("user")),
        SourceScope::Project => Some(JsString::from("project")),
        SourceScope::Temporary => Some(JsString::from("temp")),
    };
    DisplaySourceInfo {
        label: source,
        scope_label,
        color: ThemeColor::Accent,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScopeGroupKind {
    User,
    Project,
    Path,
}

impl ScopeGroupKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Path => "path",
        }
    }
}

fn get_scope_group(source_info: Option<&SourceInfo>) -> ScopeGroupKind {
    let Some(info) = source_info else {
        return ScopeGroupKind::Project;
    };
    if info.source == "cli" {
        return ScopeGroupKind::Path;
    }
    match info.scope {
        SourceScope::User => ScopeGroupKind::User,
        SourceScope::Project => ScopeGroupKind::Project,
        SourceScope::Temporary => ScopeGroupKind::Path,
    }
}

fn is_package_source(source_info: Option<&SourceInfo>) -> bool {
    package_source(source_info).is_some()
}

fn package_source(source_info: Option<&SourceInfo>) -> Option<&JsString> {
    let source = &source_info?.source;
    (source.starts_with("npm:") || source.starts_with("git:")).then_some(source)
}

#[derive(Debug)]
pub(super) struct ScopeGroupItem {
    pub path: JsString,
    pub source_info: Option<SourceInfo>,
}

#[derive(Debug)]
pub(super) struct ScopeGroup {
    pub scope: ScopeGroupKind,
    pub paths: Vec<ScopeGroupItem>,
    pub packages: IndexMap<JsString, Vec<ScopeGroupItem>>,
}

pub(super) fn build_scope_groups(items: impl IntoIterator<Item = ScopeGroupItem>) -> Vec<ScopeGroup> {
    let mut user = ScopeGroup {
        scope: ScopeGroupKind::User,
        paths: Vec::new(),
        packages: IndexMap::new(),
    };
    let mut project = ScopeGroup {
        scope: ScopeGroupKind::Project,
        paths: Vec::new(),
        packages: IndexMap::new(),
    };
    let mut path = ScopeGroup {
        scope: ScopeGroupKind::Path,
        paths: Vec::new(),
        packages: IndexMap::new(),
    };
    for item in items {
        let group = match get_scope_group(item.source_info.as_ref()) {
            ScopeGroupKind::User => &mut user,
            ScopeGroupKind::Project => &mut project,
            ScopeGroupKind::Path => &mut path,
        };
        if let Some(source) = package_source(item.source_info.as_ref()) {
            group.packages.entry(source.clone()).or_default().push(item);
        } else {
            group.paths.push(item);
        }
    }
    [project, user, path]
        .into_iter()
        .filter(|group| !group.paths.is_empty() || !group.packages.is_empty())
        .collect()
}

pub(super) fn format_scope_groups(
    groups: &[ScopeGroup],
    format_path: impl Fn(&ScopeGroupItem) -> ResourceDisplayResult<JsString>,
    format_package_path: impl Fn(&ScopeGroupItem, &JsString) -> ResourceDisplayResult<JsString>,
) -> ResourceDisplayResult<JsString> {
    with_theme(|theme| {
        let mut lines: Vec<JsString> = Vec::new();
        for group in groups {
            lines.push(js_format!("  {}", theme.fg(ThemeColor::Accent, group.scope.as_str())));

            let mut sorted_paths: Vec<&ScopeGroupItem> = group.paths.iter().collect();
            sorted_paths.sort_by(|left, right| {
                pi_js_compat::collator::locale_compare_utf16(left.path.units(), right.path.units())
            });
            for item in sorted_paths {
                lines.push(theme.fg(ThemeColor::Dim, &js_format!("    {}", format_path(item)?)));
            }

            let mut sorted_packages: Vec<(&JsString, &Vec<ScopeGroupItem>)> = group.packages.iter().collect();
            sorted_packages.sort_by(|(left, _), (right, _)| {
                pi_js_compat::collator::locale_compare_utf16(left.units(), right.units())
            });
            for (source, items) in sorted_packages {
                lines.push(js_format!("    {}", theme.fg(ThemeColor::MdLink, source)));
                let mut sorted_items: Vec<&ScopeGroupItem> = items.iter().collect();
                sorted_items.sort_by(|left, right| {
                    pi_js_compat::collator::locale_compare_utf16(left.path.units(), right.path.units())
                });
                for item in sorted_items {
                    lines.push(theme.fg(
                        ThemeColor::Dim,
                        &js_format!("      {}", format_package_path(item, source)?),
                    ));
                }
            }
        }
        Ok(JsString::join(lines, "\n"))
    })
}

pub(super) fn find_source_info_for_path<'a>(
    path: &JsString,
    source_infos: &'a HashMap<JsString, SourceInfo>,
) -> Option<&'a SourceInfo> {
    if let Some(exact) = source_infos.get(path) {
        return Some(exact);
    }
    let mut current = path.clone();
    while let Some(index) = current.units().iter().rposition(|unit| *unit == 0x2f) {
        current = current.slice(0, index);
        if let Some(parent) = source_infos.get(&current) {
            return Some(parent);
        }
    }
    None
}

fn format_path_with_source(path: &JsString, source_info: Option<&SourceInfo>) -> ResourceDisplayResult<JsString> {
    if let Some(source_info) = source_info {
        let short_path = get_short_path(path, Some(source_info))?;
        let display = get_display_source_info(Some(source_info));
        let label_text = match display.scope_label {
            Some(scope_label) => js_format!("{} ({})", display.label, scope_label),
            None => display.label,
        };
        return Ok(js_format!("{} {}", label_text, short_path));
    }
    format_display_path(path)
}

pub(super) fn format_diagnostics(
    diagnostics: &[ResourceDiagnostic],
    source_infos: &HashMap<JsString, SourceInfo>,
) -> ResourceDisplayResult<JsString> {
    with_theme(|theme| {
        let mut lines: Vec<JsString> = Vec::new();
        let mut collisions = IndexMap::new();
        let mut other: Vec<&ResourceDiagnostic> = Vec::new();
        for diagnostic in diagnostics {
            if diagnostic.diagnostic_type == ResourceDiagnosticType::Collision
                && let Some(collision) = &diagnostic.collision
            {
                collisions
                    .entry(&collision.name)
                    .or_insert_with(Vec::new)
                    .push(collision);
            } else {
                other.push(diagnostic);
            }
        }

        push_collision_lines(&mut lines, theme, &collisions, source_infos)?;
        push_other_diagnostic_lines(&mut lines, theme, &other, source_infos)?;
        Ok(JsString::join(lines, "\n"))
    })
}

fn push_collision_lines(
    lines: &mut Vec<JsString>,
    theme: &Theme,
    collisions: &IndexMap<&JsString, Vec<&crate::core::diagnostics::ResourceCollision>>,
    source_infos: &HashMap<JsString, SourceInfo>,
) -> ResourceDisplayResult<()> {
    for (name, collision_list) in collisions {
        let Some(first) = collision_list.first() else {
            continue;
        };
        lines.push(theme.fg(ThemeColor::Warning, &js_format!("  \"{}\" collision:", name)));
        lines.push(theme.fg(
            ThemeColor::Dim,
            &js_format!(
                "    {} {}",
                theme.fg(ThemeColor::Success, "✓"),
                format_path_with_source(
                    &first.winner_path,
                    find_source_info_for_path(&first.winner_path, source_infos)
                )?
            ),
        ));
        for collision in collision_list {
            lines.push(theme.fg(
                ThemeColor::Dim,
                &js_format!(
                    "    {} {} (skipped)",
                    theme.fg(ThemeColor::Warning, "✗"),
                    format_path_with_source(
                        &collision.loser_path,
                        find_source_info_for_path(&collision.loser_path, source_infos)
                    )?
                ),
            ));
        }
    }
    Ok(())
}

fn push_other_diagnostic_lines(
    lines: &mut Vec<JsString>,
    theme: &Theme,
    other: &[&ResourceDiagnostic],
    source_infos: &HashMap<JsString, SourceInfo>,
) -> ResourceDisplayResult<()> {
    for diagnostic in other {
        let color = if diagnostic.diagnostic_type == ResourceDiagnosticType::Error {
            ThemeColor::Error
        } else {
            ThemeColor::Warning
        };
        match diagnostic.path.as_ref().filter(|path| !path.is_empty()) {
            Some(path) => {
                lines.push(theme.fg(
                    color,
                    &js_format!(
                        "  {}",
                        format_path_with_source(path, find_source_info_for_path(path, source_infos))?
                    ),
                ));
                lines.push(theme.fg(color, &js_format!("    {}", diagnostic.message)));
            }
            None => lines.push(theme.fg(color, &js_format!("  {}", diagnostic.message))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsed_posix_paths_match_node_shape() {
        assert_eq!(parse_posix_path(&JsString::from("index.ts")).dir, "");
        assert_eq!(parse_posix_path(&JsString::from("index.ts")).name, "index");
        assert_eq!(parse_posix_path(&JsString::from("subagents/index.ts")).dir, "subagents");
        assert_eq!(parse_posix_path(&JsString::from("subagents/index.ts")).name, "index");
        assert_eq!(parse_posix_path(&JsString::from("answer.ts")).name, "answer");
        for (path, dir) in [
            ("/a.ts", "/"),
            ("foo//", ""),
            ("//foo", "/"),
            ("a//b.ts", "a/"),
            ("///", "/"),
            ("", ""),
        ] {
            assert_eq!(parse_posix_path(&JsString::from(path)).dir, dir, "path {path}");
        }
    }
}
