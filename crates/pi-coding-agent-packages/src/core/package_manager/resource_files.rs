use super::*;

/// Resource paths found by one discovery walk, plus the lossy paths of entries it skipped because
/// their names are not valid UTF-8.
#[derive(Debug, Default)]
pub(super) struct Discovered {
    pub(super) paths: Vec<JsString>,
    pub(super) unreadable: Vec<JsString>,
}

impl Discovered {
    pub(super) fn extend(&mut self, other: Discovered) {
        self.paths.extend(other.paths);
        self.unreadable.extend(other.unreadable);
    }
}

/// One discovery walk: its ignore rules and the entries it skipped for non-UTF-8 names.
struct WalkState {
    ignore: Ignore,
    unreadable: Vec<JsString>,
}

impl WalkState {
    fn new() -> Self {
        Self {
            ignore: Ignore::new(),
            unreadable: Vec::new(),
        }
    }

    fn add(&mut self, patterns: &[JsString]) {
        for pattern in patterns {
            self.ignore.add(pattern);
        }
    }

    /// Sorted entries of `dir` with UTF-8 names; records the lossy paths of the others.
    fn entries(&mut self, dir: &JsString) -> Vec<std::fs::DirEntry> {
        let (named, unreadable): (Vec<_>, Vec<_>) = read_dir_entries(dir)
            .into_iter()
            .partition(|entry| entry.file_name().to_str().is_some());
        self.unreadable.extend(
            unreadable
                .iter()
                .map(|entry| node_join(dir, pi_js_compat::node_fs::decode_node_path(&entry.file_name()))),
        );
        named
    }

    fn finish(self, paths: Vec<JsString>) -> Discovered {
        Discovered {
            paths,
            unreadable: self.unreadable,
        }
    }

    fn ignores(&self, path: &JsString, is_dir: bool) -> bool {
        let path = if is_dir {
            js_format!("{}/", path)
        } else {
            path.to_owned()
        };
        self.ignore
            .ignores(path)
            .expect("discovery supplies a nonempty root-relative path")
    }
}

fn add_ignore_rules(state: &mut WalkState, dir: &JsString, root_dir: &JsString) {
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
    read_resource_entry(dir, entry, true)
}

fn read_resource_entry(
    dir: &JsString,
    entry: &std::fs::DirEntry,
    skip_node_modules: bool,
) -> Option<(JsString, JsString, std::fs::Metadata)> {
    let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
    if name.starts_with('.') || (skip_node_modules && name == "node_modules") {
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
    walk: &mut WalkState,
    root_dir: &JsString,
) -> Vec<JsString> {
    let mut files = Vec::new();
    if !exists_sync(dir) {
        return files;
    }
    add_ignore_rules(walk, dir, root_dir);

    for entry in walk.entries(dir) {
        let Some((name, full_path, metadata)) = read_resource_entry(dir, &entry, skip_node_modules) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(root_dir, &full_path).expect("resolved discovery paths"));
        if walk.ignores(&rel_path, metadata.is_dir()) {
            continue;
        }
        if metadata.is_dir() {
            files.extend(collect_files(
                &full_path,
                resource_type,
                skip_node_modules,
                walk,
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
    walk: &mut WalkState,
    root_dir: &JsString,
) -> Vec<JsString> {
    let mut entries = Vec::new();
    if !exists_sync(dir) {
        return entries;
    }
    add_ignore_rules(walk, dir, root_dir);
    let dir_entries = walk.entries(dir);

    if let Some(skill) = find_skill_manifest(dir, &dir_entries, walk, root_dir) {
        return vec![skill];
    }

    let markdown_here = match mode {
        SkillDiscoveryMode::Pi => dir == root_dir,
        SkillDiscoveryMode::Agents => dir != root_dir,
    };
    for entry in &dir_entries {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(root_dir, &full_path).expect("resolved discovery paths"));
        if metadata.is_dir() && !walk.ignores(&rel_path, true) {
            entries.extend(collect_skill_entries(&full_path, mode, walk, root_dir));
        } else if markdown_here && metadata.is_file() && name.ends_with(".md") && !walk.ignores(&rel_path, false) {
            entries.push(full_path);
        }
    }
    entries
}

fn find_skill_manifest(
    dir: &JsString,
    entries: &[std::fs::DirEntry],
    walk: &WalkState,
    root_dir: &JsString,
) -> Option<JsString> {
    let entry = entries
        .iter()
        .find(|entry| pi_js_compat::node_fs::decode_node_path(&entry.file_name()) == "SKILL.md")?;
    let (_, path, metadata) = read_visible_entry(dir, entry)?;
    let relative = to_posix_path(&relative_path(root_dir, &path).expect("resolved discovery paths"));
    (metadata.is_file() && !walk.ignores(&relative, false)).then_some(path)
}

pub(super) fn collect_auto_skill_entries(dir: &JsString, mode: SkillDiscoveryMode) -> Discovered {
    let mut walk = WalkState::new();
    let paths = collect_skill_entries(dir, mode, &mut walk, dir);
    walk.finish(paths)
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

fn collect_flat_files(dir: &JsString, suffix: &str) -> Discovered {
    let mut entries = Vec::new();
    let mut walk = WalkState::new();
    if !exists_sync(dir) {
        return walk.finish(entries);
    }
    add_ignore_rules(&mut walk, dir, dir);

    for entry in walk.entries(dir) {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, &entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(dir, &full_path).expect("resolved discovery paths"));
        if walk.ignores(&rel_path, false) {
            continue;
        }
        if metadata.is_file() && name.ends_with(suffix) {
            entries.push(full_path);
        }
    }
    walk.finish(entries)
}

pub(super) fn collect_auto_prompt_entries(dir: &JsString) -> Discovered {
    collect_flat_files(dir, ".md")
}

pub(super) fn collect_auto_theme_entries(dir: &JsString) -> Discovered {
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

pub(super) fn collect_auto_extension_entries(dir: &JsString) -> Discovered {
    let mut entries = Vec::new();
    let mut walk = WalkState::new();
    if !exists_sync(dir) {
        return walk.finish(entries);
    }
    if let Some(root_entries) = resolve_extension_entries(dir) {
        return walk.finish(root_entries);
    }
    add_ignore_rules(&mut walk, dir, dir);

    for entry in walk.entries(dir) {
        let Some((name, full_path, metadata)) = read_visible_entry(dir, &entry) else {
            continue;
        };
        let rel_path = to_posix_path(&relative_path(dir, &full_path).expect("resolved discovery paths"));
        if walk.ignores(&rel_path, metadata.is_dir()) {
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
    walk.finish(entries)
}

pub(super) fn collect_resource_files(dir: &JsString, resource_type: ResourceType) -> Discovered {
    match resource_type {
        ResourceType::Skills => collect_auto_skill_entries(dir, SkillDiscoveryMode::Pi),
        ResourceType::Extensions => collect_auto_extension_entries(dir),
        ResourceType::Prompts | ResourceType::Themes => {
            let mut walk = WalkState::new();
            let paths = collect_files(dir, resource_type, true, &mut walk, dir);
            walk.finish(paths)
        }
    }
}

fn skill_parent_paths(file_path: &JsString) -> (JsString, JsString, JsString) {
    let parent_dir = node_dirname(file_path);
    let parent_name = node_basename(&parent_dir);
    (parent_dir.clone(), to_posix_path(&parent_dir), parent_name)
}

fn matches_any_pattern(file_path: &JsString, patterns: &[JsString], base_dir: &JsString) -> bool {
    let rel = to_posix_path(&relative_path(base_dir, file_path).expect("resolved pattern paths"));
    let name = node_basename(file_path);
    let file_path_posix = to_posix_path(file_path);
    let is_skill_file = name == "SKILL.md";
    let parent = is_skill_file.then(|| skill_parent_paths(file_path));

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
    let parent = is_skill_file.then(|| skill_parent_paths(file_path));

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
    let includes: Vec<_> = patterns
        .iter()
        .filter(|pattern| !is_override_pattern(pattern))
        .cloned()
        .collect();
    let includes = normalize_patterns(&includes, false)?;
    let excludes = normalize_override_patterns(patterns, '!', false)?;
    let force_includes = normalize_override_patterns(patterns, '+', true)?;
    let force_excludes = normalize_override_patterns(patterns, '-', true)?;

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

    let mut enabled: HashSet<_> = result.into_iter().collect();
    if !force_includes.is_empty() {
        enabled.extend(
            all_paths
                .iter()
                .filter(|path| matches_any_exact_pattern(path, &force_includes, base_dir))
                .cloned(),
        );
    }
    if !force_excludes.is_empty() {
        enabled.retain(|path| !matches_any_exact_pattern(path, &force_excludes, base_dir));
    }
    Ok(enabled)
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
