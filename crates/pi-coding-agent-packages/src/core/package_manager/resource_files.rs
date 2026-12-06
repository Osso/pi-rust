use super::*;

struct IgnoreState(Ignore);

impl IgnoreState {
    fn new(_root_dir: &JsString) -> Self {
        Self(Ignore::new())
    }

    fn add(&mut self, patterns: &[JsString]) {
        for pattern in patterns {
            self.0.add(pattern);
        }
    }

    fn ignores(&self, path: &JsString, is_dir: bool) -> bool {
        let path = if is_dir {
            js_format!("{}/", path)
        } else {
            path.to_owned()
        };
        self.0
            .ignores(path)
            .expect("discovery supplies a nonempty root-relative path")
    }
}

fn add_ignore_rules(state: &mut IgnoreState, dir: &JsString, root_dir: &JsString) {
    let relative_dir = relative_path(root_dir, dir).expect("resolved discovery paths");
    let prefix = if relative_dir.is_empty() {
        JsString::default()
    } else {
        js_format!("{}/", to_posix_path(&relative_dir))
    };

    for filename in IGNORE_FILE_NAMES {
        let ignore_path = node_join(dir, filename);
        let Ok(content) = read_text_file(&ignore_path) else {
            continue;
        };
        let patterns: Vec<JsString> = content
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .filter_map(|line| prefix_ignore_pattern(&line, &prefix))
            .collect();
        if !patterns.is_empty() {
            state.add(&patterns);
        }
    }
}

fn is_pattern(entry: &JsString) -> bool {
    entry.starts_with('!')
        || entry.starts_with('+')
        || entry.starts_with('-')
        || entry.contains('*')
        || entry.contains('?')
}

pub(super) fn is_override_pattern(entry: &JsString) -> bool {
    entry.starts_with('!') || entry.starts_with('+') || entry.starts_with('-')
}

pub(super) fn has_glob_pattern(entry: &JsString) -> bool {
    entry.contains('*') || entry.contains('?')
}

pub(super) fn split_patterns(entries: &[JsString]) -> (Vec<JsString>, Vec<JsString>) {
    let mut plain = Vec::new();
    let mut patterns = Vec::new();
    for entry in entries {
        if is_pattern(entry) {
            patterns.push(entry.clone());
        } else {
            plain.push(entry.clone());
        }
    }
    (plain, patterns)
}

fn minimatch_path(path: &JsString, pattern: &JsString) -> bool {
    minimatch(path, pattern, &MinimatchOptions::default())
}

fn read_dir_entries(dir: &JsString) -> Vec<std::fs::DirEntry> {
    let Ok(entries) = std::fs::read_dir(encode_node_utf8(dir)) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by(|left, right| {
        left.file_name()
            .as_encoded_bytes()
            .cmp(right.file_name().as_encoded_bytes())
    });
    entries
}

/// Reads a visible directory entry, skipping dotfiles, `node_modules`, and
/// entries whose metadata cannot be read.
fn read_visible_entry(dir: &JsString, entry: &std::fs::DirEntry) -> Option<(JsString, JsString, std::fs::Metadata)> {
    let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
    if name.starts_with('.') || name == "node_modules" {
        return None;
    }
    let path = node_join(dir, &name);
    let metadata = std::fs::metadata(encode_node_utf8(&path)).ok()?;
    Some((name, path, metadata))
}

fn collect_files(
    dir: &JsString,
    resource_type: ResourceType,
    skip_node_modules: bool,
    ignore: &mut IgnoreState,
    root_dir: &JsString,
) -> Vec<JsString> {
    let mut files = Vec::new();
    if !exists_sync(dir) {
        return files;
    }
    add_ignore_rules(ignore, dir, root_dir);

    for entry in read_dir_entries(dir) {
        let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
        if name.starts_with('.') {
            continue;
        }
        if skip_node_modules && name == "node_modules" {
            continue;
        }
        let full_path = node_join(dir, &name);
        let Ok(metadata) = std::fs::metadata(encode_node_utf8(&full_path)) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(root_dir, &full_path).expect("resolved discovery paths"));
        if ignore.ignores(&rel_path, metadata.is_dir()) {
            continue;
        }
        if metadata.is_dir() {
            files.extend(collect_files(
                &full_path,
                resource_type,
                skip_node_modules,
                ignore,
                root_dir,
            ));
        } else if metadata.is_file() && resource_type.matches_file_name(&name) {
            files.push(full_path);
        }
    }
    files
}

fn collect_skill_entries(
    dir: &JsString,
    mode: SkillDiscoveryMode,
    ignore: &mut IgnoreState,
    root_dir: &JsString,
) -> Vec<JsString> {
    let mut entries = Vec::new();
    if !exists_sync(dir) {
        return entries;
    }
    add_ignore_rules(ignore, dir, root_dir);
    let dir_entries = read_dir_entries(dir);

    for entry in &dir_entries {
        if pi_js_compat::node_fs::decode_node_path(&entry.file_name()) != "SKILL.md" {
            continue;
        }
        let full_path = node_join(dir, pi_js_compat::node_fs::decode_node_path(&entry.file_name()));
        let Ok(metadata) = std::fs::metadata(encode_node_utf8(&full_path)) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(root_dir, &full_path).expect("resolved discovery paths"));
        if metadata.is_file() && !ignore.ignores(&rel_path, false) {
            entries.push(full_path);
            return entries;
        }
    }

    for entry in &dir_entries {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(root_dir, &full_path).expect("resolved discovery paths"));
        let markdown_here = match mode {
            SkillDiscoveryMode::Pi => dir == root_dir,
            SkillDiscoveryMode::Agents => dir != root_dir,
        };
        if markdown_here && metadata.is_file() && name.ends_with(".md") && !ignore.ignores(&rel_path, false) {
            entries.push(full_path);
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }
        if ignore.ignores(&rel_path, true) {
            continue;
        }
        entries.extend(collect_skill_entries(&full_path, mode, ignore, root_dir));
    }
    entries
}

pub(super) fn collect_auto_skill_entries(dir: &JsString, mode: SkillDiscoveryMode) -> Vec<JsString> {
    let mut ignore = IgnoreState::new(dir);
    collect_skill_entries(dir, mode, &mut ignore, dir)
}

fn collect_ancestor_skill_dirs(start_dir: &JsString, children: &[&str]) -> Result<Vec<JsString>, PackageManagerError> {
    let mut dirs = Vec::new();
    let mut dir = crate::utils::paths::node_resolve("", start_dir)?;
    loop {
        dirs.extend(children.iter().map(|child| node_join(&dir, *child)));
        let parent = node_dirname(&dir);
        if parent == dir {
            break;
        }
        dir = parent;
    }
    Ok(dirs)
}
pub(super) fn collect_ancestor_agents_skill_dirs(start_dir: &JsString) -> Result<Vec<JsString>, PackageManagerError> {
    collect_ancestor_skill_dirs(start_dir, &[".agents/skills"])
}
pub(super) fn collect_ancestor_tool_skill_dirs(start_dir: &JsString) -> Result<Vec<JsString>, PackageManagerError> {
    collect_ancestor_skill_dirs(start_dir, &[".codex/skills", ".claude/skills"])
}

fn collect_flat_files(dir: &JsString, suffix: &str) -> Vec<JsString> {
    let mut entries = Vec::new();
    if !exists_sync(dir) {
        return entries;
    }
    let mut ignore = IgnoreState::new(dir);
    add_ignore_rules(&mut ignore, dir, dir);

    for entry in read_dir_entries(dir) {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, &entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(dir, &full_path).expect("resolved discovery paths"));
        if ignore.ignores(&rel_path, false) {
            continue;
        }
        if metadata.is_file() && name.ends_with(suffix) {
            entries.push(full_path);
        }
    }
    entries
}

pub(super) fn collect_auto_prompt_entries(dir: &JsString) -> Vec<JsString> {
    collect_flat_files(dir, ".md")
}

pub(super) fn collect_auto_theme_entries(dir: &JsString) -> Vec<JsString> {
    collect_flat_files(dir, ".json")
}

fn resolve_extension_entries(dir: &JsString) -> Option<Vec<JsString>> {
    let package_json_path = node_join(dir, "package.json");
    if exists_sync(&package_json_path)
        && let Some(manifest) = read_pi_manifest(&package_json_path)
        && let Some(extensions) = manifest.extensions.as_ref().filter(|entries| !entries.is_empty())
    {
        let mut entries = Vec::new();
        for extension in extensions {
            // `resolve(dir, extPath)`: absolute manifest entries stay absolute.
            if let Some(resolved) = node_resolve(dir, extension).ok().filter(exists_sync) {
                entries.push(resolved);
            }
        }
        if !entries.is_empty() {
            return Some(entries);
        }
    }

    let index_ts = node_join(dir, "index.ts");
    if exists_sync(&index_ts) {
        return Some(vec![index_ts]);
    }
    let index_js = node_join(dir, "index.js");
    if exists_sync(&index_js) {
        return Some(vec![index_js]);
    }
    None
}

pub(super) fn collect_auto_extension_entries(dir: &JsString) -> Vec<JsString> {
    let mut entries = Vec::new();
    if !exists_sync(dir) {
        return entries;
    }
    if let Some(root_entries) = resolve_extension_entries(dir) {
        return root_entries;
    }

    let mut ignore = IgnoreState::new(dir);
    add_ignore_rules(&mut ignore, dir, dir);

    for entry in read_dir_entries(dir) {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, &entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(dir, &full_path).expect("resolved discovery paths"));
        if ignore.ignores(&rel_path, metadata.is_dir()) {
            continue;
        }
        if metadata.is_file() && (name.ends_with(".ts") || name.ends_with(".js")) {
            entries.push(full_path);
        } else if metadata.is_dir()
            && let Some(resolved_entries) = resolve_extension_entries(&full_path)
        {
            entries.extend(resolved_entries);
        }
    }
    entries
}

pub(super) fn collect_resource_files(dir: &JsString, resource_type: ResourceType) -> Vec<JsString> {
    match resource_type {
        ResourceType::Skills => collect_auto_skill_entries(dir, SkillDiscoveryMode::Pi),
        ResourceType::Extensions => collect_auto_extension_entries(dir),
        ResourceType::Prompts | ResourceType::Themes => {
            let mut ignore = IgnoreState::new(dir);
            collect_files(dir, resource_type, true, &mut ignore, dir)
        }
    }
}

fn skill_parent_paths(file_path: &JsString) -> Option<(JsString, JsString, JsString)> {
    let parent_dir = node_dirname(file_path);
    let parent_name = node_basename(&parent_dir);
    Some((parent_dir.clone(), to_posix_path(&parent_dir), parent_name))
}

fn matches_any_pattern(file_path: &JsString, patterns: &[JsString], base_dir: &JsString) -> bool {
    let rel = to_posix_path(&relative_path(base_dir, file_path).expect("resolved pattern paths"));
    let name = node_basename(file_path);
    let file_path_posix = to_posix_path(file_path);
    let is_skill_file = name == "SKILL.md";
    let parent = is_skill_file.then(|| skill_parent_paths(file_path)).flatten();

    patterns.iter().any(|pattern| {
        let normalized_pattern = to_posix_path(pattern);
        if minimatch_path(&rel, &normalized_pattern)
            || minimatch_path(&name, &normalized_pattern)
            || minimatch_path(&file_path_posix, &normalized_pattern)
        {
            return true;
        }
        let Some((parent_dir, parent_dir_posix, parent_name)) = parent.as_ref() else {
            return false;
        };
        let parent_rel = to_posix_path(&relative_path(base_dir, parent_dir).expect("resolved pattern paths"));
        minimatch_path(&parent_rel, &normalized_pattern)
            || minimatch_path(parent_name, &normalized_pattern)
            || minimatch_path(parent_dir_posix, &normalized_pattern)
    })
}

fn normalize_patterns(patterns: &[JsString], exact: bool) -> Result<Vec<JsString>, PackageManagerError> {
    patterns
        .iter()
        .map(|pattern| {
            let pattern = if exact {
                pattern
                    .strip_prefix("./")
                    .or_else(|| pattern.strip_prefix(".\\"))
                    .unwrap_or_else(|| pattern.clone())
            } else {
                pattern.clone()
            };
            normalize_path(pattern, &Default::default())
                .map(|pattern| to_posix_path(&pattern))
                .map_err(PackageManagerError::from)
        })
        .collect()
}

fn matches_any_exact_pattern(file_path: &JsString, patterns: &[JsString], base_dir: &JsString) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let rel = to_posix_path(&relative_path(base_dir, file_path).expect("resolved pattern paths"));
    let name = node_basename(file_path);
    let file_path_posix = to_posix_path(file_path);
    let is_skill_file = name == "SKILL.md";
    let parent = is_skill_file.then(|| skill_parent_paths(file_path)).flatten();

    patterns.iter().any(|normalized| {
        if normalized == &rel || normalized == &file_path_posix {
            return true;
        }
        let Some((parent_dir, parent_dir_posix, _)) = parent.as_ref() else {
            return false;
        };
        let parent_rel = to_posix_path(&relative_path(base_dir, parent_dir).expect("resolved pattern paths"));
        normalized == &parent_rel || normalized == parent_dir_posix
    })
}

pub(super) fn get_override_patterns(entries: &[JsString]) -> Vec<JsString> {
    entries
        .iter()
        .filter(|entry| is_override_pattern(entry))
        .cloned()
        .collect()
}

fn normalize_override_patterns(
    overrides: &[JsString],
    marker: char,
    exact: bool,
) -> Result<Vec<JsString>, PackageManagerError> {
    let patterns = overrides
        .iter()
        .filter_map(|pattern| pattern.strip_prefix(marker))
        .map(|pattern| pattern.to_owned())
        .collect::<Vec<_>>();
    normalize_patterns(&patterns, exact)
}

pub(super) fn is_enabled_by_overrides(
    file_path: &JsString,
    patterns: &[JsString],
    base_dir: &JsString,
) -> Result<bool, PackageManagerError> {
    let overrides = get_override_patterns(patterns);
    let excludes = normalize_override_patterns(&overrides, '!', false)?;
    let force_includes = normalize_override_patterns(&overrides, '+', true)?;
    let force_excludes = normalize_override_patterns(&overrides, '-', true)?;

    if matches_any_exact_pattern(file_path, &force_excludes, base_dir) {
        return Ok(false);
    }
    if matches_any_exact_pattern(file_path, &force_includes, base_dir) {
        return Ok(true);
    }
    Ok(!matches_any_pattern(file_path, &excludes, base_dir))
}

/// Apply include/exclude/force patterns and return the enabled path set.
pub(super) fn apply_patterns(
    all_paths: &[JsString],
    patterns: &[JsString],
    base_dir: &JsString,
) -> Result<HashSet<JsString>, PackageManagerError> {
    let mut includes = Vec::new();
    let mut excludes = Vec::new();
    let mut force_includes = Vec::new();
    let mut force_excludes = Vec::new();
    for pattern in patterns {
        if let Some(rest) = pattern.strip_prefix('+') {
            force_includes.push(rest.to_owned());
        } else if let Some(rest) = pattern.strip_prefix('-') {
            force_excludes.push(rest.to_owned());
        } else if let Some(rest) = pattern.strip_prefix('!') {
            excludes.push(rest.to_owned());
        } else {
            includes.push(pattern.clone());
        }
    }
    let includes = normalize_patterns(&includes, false)?;
    let excludes = normalize_patterns(&excludes, false)?;
    let force_includes = normalize_patterns(&force_includes, true)?;
    let force_excludes = normalize_patterns(&force_excludes, true)?;

    let mut result: Vec<JsString> = if includes.is_empty() {
        all_paths.to_vec()
    } else {
        all_paths
            .iter()
            .filter(|path| matches_any_pattern(path, &includes, base_dir))
            .cloned()
            .collect()
    };

    if !excludes.is_empty() {
        result.retain(|path| !matches_any_pattern(path, &excludes, base_dir));
    }

    if !force_includes.is_empty() {
        for path in all_paths {
            if !result.contains(path) && matches_any_exact_pattern(path, &force_includes, base_dir) {
                result.push(path.clone());
            }
        }
    }

    if !force_excludes.is_empty() {
        result.retain(|path| !matches_any_exact_pattern(path, &force_excludes, base_dir));
    }

    Ok(result.into_iter().collect())
}

/// node-semver `validRange` text for the range forms npm packages use.
/// Walk glob segments with shared minimatch parsing, retaining literal dot/parent paths.
pub(super) fn glob_sync(pattern: &JsString, root: &JsString) -> Vec<JsString> {
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for expanded in pi_js_compat::minimatch::brace_expand(pattern, &MinimatchOptions::default()) {
        let base = if expanded.starts_with('/') {
            "/".into()
        } else {
            root.clone()
        };
        let parts: Vec<_> = expanded.split('/').collect();
        collect_glob_matches(&base, &parts, false, &mut seen, &mut matches);
    }
    matches
}
fn collect_glob_matches(
    base: &JsString,
    parts: &[JsString],
    follow_symlink: bool,
    seen: &mut HashSet<JsString>,
    matches: &mut Vec<JsString>,
) {
    let Some((part, rest)) = parts.split_first() else {
        if exists_sync(base) && seen.insert(base.clone()) {
            matches.push(base.clone());
        }
        return;
    };
    if part.is_empty() || part == "." {
        if rest.is_empty() && !stat_directory_exists(base) {
            return;
        }
        collect_glob_matches(base, rest, follow_symlink, seen, matches);
    } else if part == ".." {
        collect_glob_matches(&node_dirname(base), rest, true, seen, matches);
    } else if part == "**" {
        collect_globstar_matches(base, parts, follow_symlink, seen, matches);
    } else {
        collect_glob_segment_matches(base, part, rest, seen, matches);
    }
}
fn collect_glob_segment_matches(
    base: &JsString,
    part: &JsString,
    rest: &[JsString],
    seen: &mut HashSet<JsString>,
    matches: &mut Vec<JsString>,
) {
    let options = MinimatchOptions {
        nonegate: true,
        nocomment: true,
        ..Default::default()
    };
    let matcher = pi_js_compat::minimatch::Minimatch::new(part, options);
    if let Some(literal) = matcher.literal_segment() {
        collect_glob_matches(&node_join(base, literal), rest, true, seen, matches);
        return;
    }
    for entry in read_dir_entries(base) {
        let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
        if matcher.matches(&name, false) {
            collect_glob_matches(&node_join(base, name), rest, true, seen, matches);
        }
    }
}
fn collect_globstar_matches(
    base: &JsString,
    parts: &[JsString],
    follow_symlink: bool,
    seen: &mut HashSet<JsString>,
    matches: &mut Vec<JsString>,
) {
    collect_glob_matches(base, &parts[1..], follow_symlink, seen, matches);
    for entry in read_dir_entries(base) {
        let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
        if name.starts_with('.') {
            continue;
        }
        let path = node_join(base, name);
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_glob_matches(&path, parts, follow_symlink, seen, matches);
        } else if follow_symlink
            && entry.file_type().is_ok_and(|kind| kind.is_symlink())
            && stat_directory_exists(&path)
        {
            collect_glob_matches(&path, parts, false, seen, matches);
        } else if parts.len() == 1 {
            collect_glob_matches(&path, &[], follow_symlink, seen, matches);
        }
    }
}
fn stat_directory_exists(path: &JsString) -> bool {
    std::fs::metadata(encode_node_utf8(path)).is_ok_and(|metadata| metadata.is_dir())
}
