//! Wraps a runner command (e.g. the Pyrun runner) in a bwrap invocation that mounts its interpreter
//! and virtual environment read-only.

use std::io::Read;

use super::*;
use crate::utils::paths::node_dirname;

const SHEBANG_PREFIX_BYTES: usize = 4096;
const PYTHON_LIBRARY_DIRECTORIES: [&str; 2] = ["lib", "lib64"];

/// `createBwrapRunnerEnvironment`.
pub fn create_bwrap_runner_environment(
    host_env: &IndexMap<JsString, JsString>,
    python_path: Option<&JsString>,
) -> IndexMap<JsString, JsString> {
    let mut environment = IndexMap::new();
    if let Some(lang) = host_env.get("LANG") {
        environment.insert("LANG".into(), lang.clone());
    }
    if let Some(path) = host_env.get("PATH") {
        environment.insert("PATH".into(), path.clone());
    }
    if let Some(python_path) = python_path.filter(|value| !value.is_empty()) {
        environment.insert("PYTHONPATH".into(), python_path.to_owned());
    }
    if let Some(term) = host_env.get("TERM") {
        environment.insert("TERM".into(), term.clone());
    }
    if let Some(user) = host_env.get("USER") {
        environment.insert("USER".into(), user.clone());
    }
    environment
}

/// `createBwrapRunnerCommand`.
pub fn create_bwrap_runner_command(input: BwrapRunnerCommandOptions) -> Result<BwrapRunnerCommand, JsString> {
    run_bwrap_availability_check(&input.bwrap_command)?;
    let runner_command = find_runner_executable(&input.runner_command, input.runner_env.as_ref())?;
    let mut extra_read_only_paths = input.extra_read_only_paths.unwrap_or_default();
    extra_read_only_paths.extend(runner_read_only_paths(
        &runner_command,
        &input.runner_args,
        input.runner_env.as_ref(),
        &input.cwd,
    )?);
    let mut command = vec![runner_command];
    command.extend(input.runner_args.iter().cloned());
    let invocation = build_bwrap_invocation(&BwrapInvocationOptions {
        bwrap_command: input.bwrap_command,
        command,
        cwd: input.cwd,
        env: input.runner_env,
        extra_read_only_paths: Some(extra_read_only_paths),
        home_dir: None,
        profile: input.profile,
    })?;
    Ok(BwrapRunnerCommand {
        args: invocation.argv,
        command: invocation.command,
        env: invocation.env,
    })
}

pub struct BwrapRunnerCommandOptions {
    pub bwrap_command: JsString,
    pub cwd: JsString,
    pub extra_read_only_paths: Option<Vec<JsString>>,
    pub profile: BwrapSandboxProfile,
    pub runner_args: Vec<JsString>,
    pub runner_command: JsString,
    pub runner_env: Option<IndexMap<JsString, JsString>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BwrapRunnerCommand {
    pub args: Vec<JsString>,
    pub command: JsString,
    pub env: IndexMap<JsString, JsString>,
}

fn find_runner_executable(
    command: &JsString,
    env: Option<&IndexMap<JsString, JsString>>,
) -> Result<JsString, JsString> {
    if is_absolute(command) {
        return resolve_runner_executable(command);
    }
    let search_path = env
        .and_then(|env| env.get("PATH"))
        .cloned()
        .or_else(|| pi_js_compat::process_env::get("PATH").map(JsString::from))
        .unwrap_or_else(|| DEFAULT_PATH.into());
    for directory in search_path.split(':') {
        let candidate = node_join(directory, command);
        if exists_sync(&candidate) {
            return resolve_runner_executable(&candidate);
        }
    }
    Ok(command.clone())
}

fn resolve_runner_executable(path: &JsString) -> Result<JsString, JsString> {
    if exists_sync(path) {
        read_canonical_path(path)
    } else {
        Ok(path.clone())
    }
}

fn read_runner_runtime_paths(command: &JsString) -> Result<Vec<JsString>, JsString> {
    let Some(interpreter) = read_absolute_shebang_interpreter(command) else {
        return Ok(Vec::new());
    };
    if !exists_sync(&interpreter) {
        return Ok(Vec::new());
    }
    let interpreter_target = read_canonical_path(&interpreter)?;
    let interpreter_mount_path = if interpreter_target == interpreter {
        interpreter.clone()
    } else {
        node_dirname(&interpreter)
    };
    let virtual_environment_root = node_dirname(node_dirname(&interpreter));
    let virtual_environment_config = node_join(&virtual_environment_root, "pyvenv.cfg");
    if !exists_sync(&virtual_environment_config) {
        return Ok(vec![interpreter_mount_path, interpreter_target]);
    }
    let runtime_root = node_dirname(node_dirname(&interpreter_target));
    let configured_home = read_virtual_environment_home(&virtual_environment_config);
    let mut paths = vec![interpreter_mount_path, virtual_environment_config];
    for directory in PYTHON_LIBRARY_DIRECTORIES {
        paths.push(node_join(&virtual_environment_root, directory));
    }
    paths.push(interpreter_target);
    for directory in PYTHON_LIBRARY_DIRECTORIES {
        paths.push(node_join(&runtime_root, directory));
    }
    // Python and the interpreter symlink resolve through the `home` path as written in
    // pyvenv.cfg, which can be a symlinked alias of the canonical runtime (uv does this).
    if let Some(home) = configured_home {
        let home_root = node_dirname(&home);
        paths.push(home);
        for directory in PYTHON_LIBRARY_DIRECTORIES {
            paths.push(node_join(&home_root, directory));
        }
    }
    Ok(paths)
}

/// Reads the absolute `home = <dir>` entry of a pyvenv.cfg file.
fn read_virtual_environment_home(config_path: &JsString) -> Option<JsString> {
    let content = std::fs::read_to_string(encode_node_utf8(config_path)).ok()?;
    content.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        (key.trim() == "home" && value.starts_with('/')).then(|| JsString::from(value))
    })
}

fn read_absolute_shebang_interpreter(path: &JsString) -> Option<JsString> {
    let mut file = std::fs::File::open(encode_node_utf8(path)).ok()?;
    let mut prefix = vec![0u8; SHEBANG_PREFIX_BYTES];
    let bytes_read = file.read(&mut prefix).ok()?;
    let prefix = JsString::from(String::from_utf8_lossy(&prefix[..bytes_read]).into_owned());
    parse_shebang_interpreter(&prefix)
}

pub(super) fn parse_shebang_interpreter(prefix: &JsString) -> Option<JsString> {
    let rest = prefix.strip_prefix("#!")?;
    let start = rest.units().iter().take_while(|unit| matches!(**unit, 32 | 9)).count();
    let end = rest.units()[start..]
        .iter()
        .position(|unit| matches!(*unit, 32 | 9 | 13 | 10))
        .map_or(rest.len(), |end| start + end);
    let interpreter = rest.slice(start, end);
    interpreter.starts_with("/").then_some(interpreter)
}

fn runner_read_only_paths(
    command: &JsString,
    args: &[JsString],
    env: Option<&IndexMap<JsString, JsString>>,
    cwd: &JsString,
) -> Result<Vec<JsString>, JsString> {
    let workspace = absolute_path(cwd)?;
    let mut candidates = read_runner_runtime_paths(command)?;
    if is_absolute(command) {
        candidates.push(command.clone());
    }
    candidates.extend(args.iter().filter(|arg| is_absolute(arg)).cloned());
    if let Some(python_path) = env.and_then(|env| env.get("PYTHONPATH")) {
        candidates.extend(python_path.split(':').filter(|path| !path.is_empty()));
    }
    let mut unique = indexmap::IndexSet::new();
    for candidate in candidates {
        let path = resolve_sandbox_path(&candidate, &workspace)?;
        if !is_sandbox_mount_unnecessary(&path, &workspace) {
            unique.insert(path);
        }
    }
    Ok(unique
        .iter()
        .filter(|path| {
            !unique
                .iter()
                .any(|parent| parent != *path && path.starts_with(parent.clone() + "/"))
        })
        .cloned()
        .collect())
}
