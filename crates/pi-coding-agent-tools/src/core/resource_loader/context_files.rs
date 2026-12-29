//! Rule files and AGENTS/CLAUDE context files discovered from directories.

use super::*;

fn absent_rule_path(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    let symlink_loop = rustix::io::Errno::LOOP.raw_os_error();
    #[cfg(windows)]
    let symlink_loop = 1921; // ERROR_CANT_RESOLVE_FILENAME
    is_missing_or_not_directory(error) || error.raw_os_error() == Some(symlink_loop)
}

fn read_rule_file_names(dir_path: &JsString, path: &Path) -> Result<Vec<JsString>, JsString> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if absent_rule_path(&error) => return Ok(Vec::new()),
        Err(error) => return Err(pi_js_compat::node_fs::node_fs_error(&error, "scandir", dir_path)),
    };
    let entries = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "scandir", dir_path))?;
    let mut names = Vec::new();
    for entry in entries {
        let name = JsString::from(entry.file_name().to_string_lossy().as_ref());
        if !name.ends_with(".md") {
            continue;
        }

        let file_path = node_join(dir_path, name.clone());
        let metadata = match fs::metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if absent_rule_path(&error) => continue,
            Err(error) => {
                return Err(pi_js_compat::node_fs::node_fs_error(&error, "stat", &file_path));
            }
        };
        if metadata.is_file() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Loads non-empty `.md` rule files in UTF-16 code-unit filename order.
pub fn load_rules_files_from_dir(dir_path: &JsString) -> Result<Vec<RuleFile>, JsString> {
    let encoded = encode_node_utf8(dir_path);
    let path = Path::new(&encoded);
    let mut files = Vec::new();
    for name in read_rule_file_names(dir_path, path)? {
        let file_path = node_join(dir_path, name);
        let content = read_text_file(&file_path)
            .map_err(|error| pi_js_compat::node_fs::node_read_error(&error, &file_path))?
            .trim();
        if !content.is_empty() {
            files.push(RuleFile {
                path: file_path,
                content,
            });
        }
    }
    Ok(files)
}

/// Joins the non-empty rule files with a blank line.
pub fn load_rules_from_dir(dir_path: &JsString) -> Result<Option<JsString>, JsString> {
    let contents: Vec<JsString> = load_rules_files_from_dir(dir_path)?
        .into_iter()
        .map(|file| file.content)
        .collect();
    Ok((!contents.is_empty()).then(|| JsString::join(contents, "\n\n")))
}

const AGENTS_CONTEXT_FILE_CANDIDATES: [&str; 4] = ["AGENTS.md", "AGENTS.local.md", "AGENTS.MD", "AGENTS.local.MD"];
const CLAUDE_CONTEXT_FILE_CANDIDATES: [&str; 4] = ["CLAUDE.md", "CLAUDE.local.md", "CLAUDE.MD", "CLAUDE.local.MD"];
const PROJECT_MEMORY_RELATIVE_PATH: [&str; 3] = ["docs", "local", "memory.md"];

#[derive(Debug, Clone)]
struct LoadedContextFile {
    path: JsString,
    content: JsString,
    real_path: JsString,
}

enum ContextFileReadError {
    Read(std::io::Error),
    Realpath(std::io::Error),
}

fn read_context_file(file_path: &JsString) -> Result<LoadedContextFile, ContextFileReadError> {
    let content = fs::read(encode_node_utf8(file_path))
        .map(|bytes| JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
        .map_err(ContextFileReadError::Read)?;
    let real_path = fs::canonicalize(encode_node_utf8(file_path)).map_err(ContextFileReadError::Realpath)?;
    Ok(LoadedContextFile {
        path: file_path.clone(),
        content,
        real_path: pi_js_compat::node_fs::decode_node_path(real_path.as_os_str()),
    })
}

fn context_file_error_message(file_path: &JsString, error: ContextFileReadError) -> Option<JsString> {
    match error {
        ContextFileReadError::Read(error) if is_missing_or_not_directory(&error) => None,
        ContextFileReadError::Read(error) => Some(pi_js_compat::node_fs::node_read_error(&error, file_path)),
        ContextFileReadError::Realpath(error) if is_missing_or_not_directory(&error) => None,
        ContextFileReadError::Realpath(error) => {
            Some(pi_js_compat::node_fs::node_fs_error(&error, "realpath", file_path))
        }
    }
}

fn warn_context_file_error(file_path: &JsString, error: ContextFileReadError) {
    if let Some(error) = context_file_error_message(file_path, error) {
        warn_resource_read(js_format!("Warning: Could not read {}: Error: {}", file_path, error));
    }
}

fn load_context_files_from_dir(dir: &JsString, candidates: &[&str]) -> Vec<LoadedContextFile> {
    let mut context_files = Vec::new();
    for filename in candidates {
        let file_path = node_join(dir, *filename);
        let metadata = match fs::metadata(encode_node_utf8(&file_path)) {
            Ok(metadata) => metadata,
            Err(error) if is_missing_or_not_directory(&error) => continue,
            Err(error) => {
                let error = pi_js_compat::node_fs::node_fs_error(&error, "stat", &file_path);
                warn_resource_read(js_format!("Warning: Could not read {}: Error: {}", file_path, error));
                continue;
            }
        };
        if !metadata.is_file() {
            continue;
        }

        match read_context_file(&file_path) {
            Ok(file) => context_files.push(file),
            Err(error) => warn_context_file_error(&file_path, error),
        }
    }
    context_files
}

fn load_instruction_context_files_from_dirs(dirs: &[JsString]) -> (Vec<&'static str>, Vec<Vec<LoadedContextFile>>) {
    let agents_files_by_dir: Vec<Vec<LoadedContextFile>> = dirs
        .iter()
        .map(|dir| load_context_files_from_dir(dir, &AGENTS_CONTEXT_FILE_CANDIDATES))
        .collect();
    if agents_files_by_dir.iter().any(|files| !files.is_empty()) {
        return (AGENTS_CONTEXT_FILE_CANDIDATES.to_vec(), agents_files_by_dir);
    }
    (
        CLAUDE_CONTEXT_FILE_CANDIDATES.to_vec(),
        dirs.iter()
            .map(|dir| load_context_files_from_dir(dir, &CLAUDE_CONTEXT_FILE_CANDIDATES))
            .collect(),
    )
}

fn append_unique_context_files(
    context_files: &mut Vec<ContextFile>,
    loaded_files: Vec<LoadedContextFile>,
    seen_paths: &mut HashSet<JsString>,
) {
    for context_file in loaded_files {
        if !seen_paths.insert(context_file.real_path) {
            continue;
        }
        context_files.push(ContextFile {
            path: context_file.path,
            content: context_file.content,
        });
    }
}

fn list_ancestor_dirs(cwd: &JsString) -> Vec<JsString> {
    let mut ancestor_dirs = vec![cwd.clone()];
    let mut current = cwd.clone();
    loop {
        let parent = node_dirname(&current);
        if parent == current {
            break;
        }
        ancestor_dirs.push(parent.clone());
        current = parent;
    }
    ancestor_dirs.reverse();
    ancestor_dirs
}

fn append_project_context_files(
    context_files: &mut Vec<ContextFile>,
    seen_paths: &mut HashSet<JsString>,
    ancestor_dirs: &[JsString],
    files_by_dir: &[Vec<LoadedContextFile>],
    global_project_memory_real_path: &JsString,
) {
    for (index, ancestor_dir) in ancestor_dirs.iter().enumerate() {
        append_unique_context_files(
            context_files,
            files_by_dir.get(index + 1).cloned().unwrap_or_default(),
            seen_paths,
        );

        let project_memory_path = node_join(ancestor_dir, PROJECT_MEMORY_RELATIVE_PATH.join("/"));
        let project_memory_real_path = canonicalize_path(project_memory_path);
        if &project_memory_real_path == global_project_memory_real_path {
            continue;
        }
        append_unique_context_files(
            context_files,
            load_context_files_from_dir(ancestor_dir, &[&PROJECT_MEMORY_RELATIVE_PATH.join("/")]),
            seen_paths,
        );
    }
}

/// Loads `AGENTS.md`/`CLAUDE.md` context files from the agent dir and cwd ancestors.
pub fn load_project_context_files(cwd: &JsString, agent_dir: &JsString) -> Result<Vec<ContextFile>, CallbackError> {
    let base = crate::utils::paths::process_cwd().map_err(CallbackError::from)?;
    let resolved_cwd = resolve_path(cwd, &base, &PathInputOptions::default()).map_err(CallbackError::from)?;
    let resolved_agent_dir =
        resolve_path(agent_dir, &base, &PathInputOptions::default()).map_err(CallbackError::from)?;
    let global_project_memory_real_path =
        canonicalize_path(node_join(&resolved_agent_dir, PROJECT_MEMORY_RELATIVE_PATH.join("/")));
    let ancestor_dirs = list_ancestor_dirs(&resolved_cwd);
    let mut instruction_dirs = vec![resolved_agent_dir];
    instruction_dirs.extend(ancestor_dirs.iter().cloned());
    let (_, files_by_dir) = load_instruction_context_files_from_dirs(&instruction_dirs);
    let mut context_files = Vec::new();
    let mut seen_paths = HashSet::new();
    append_unique_context_files(
        &mut context_files,
        files_by_dir.first().cloned().unwrap_or_default(),
        &mut seen_paths,
    );

    append_project_context_files(
        &mut context_files,
        &mut seen_paths,
        &ancestor_dirs,
        &files_by_dir,
        &global_project_memory_real_path,
    );

    Ok(context_files)
}
