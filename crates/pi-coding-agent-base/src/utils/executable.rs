//! POSIX executable availability (`utils/executable.ts`).

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use serde::Deserialize;

use super::paths::{node_join, node_resolve};

#[cfg(unix)]
const DEFAULT_PATH: &str = "/usr/bin:/bin";
#[cfg(windows)]
const DEFAULT_PATH: &str = "";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExecutableAvailabilityOptions {
    pub cwd: Option<JsString>,
    /// Preserve property order: the first case-insensitive PATH key wins, even if undefined.
    pub env: Option<IndexMap<JsString, Option<JsString>>>,
}

pub fn is_executable_available(
    command: &JsString,
    options: &ExecutableAvailabilityOptions,
) -> Result<bool, Box<NativeNodeError>> {
    if command.is_empty() {
        return Ok(false);
    }
    let cwd = match &options.cwd {
        Some(cwd) => cwd.clone(),
        None => read_process_cwd()?,
    };
    if command.contains('/') || cfg!(windows) && command.contains('\\') {
        let path = resolve_executable_path(&cwd, command)?;
        return Ok(is_executable_file(&path));
    }
    let environment = options.env.clone().unwrap_or_else(read_process_environment);
    Ok(find_on_path(&environment, &cwd, command).is_some())
}

/// Path of a command on the process PATH. Starting a program by its path lets the standard library
/// use `posix_spawn`; a bare name with a replaced environment makes it `fork` the whole process.
pub fn find_executable(command: &JsString) -> Option<JsString> {
    find_on_path(&read_process_environment(), &".".into(), command)
}

fn find_on_path(
    environment: &IndexMap<JsString, Option<JsString>>,
    cwd: &JsString,
    command: &JsString,
) -> Option<JsString> {
    let search_path = read_environment_value(environment, "PATH").unwrap_or_else(|| DEFAULT_PATH.into());
    let separator = if cfg!(windows) { ';' } else { ':' };
    search_path
        .split(separator)
        .map(|directory| {
            let directory = if directory.is_empty() { cwd.clone() } else { directory };
            node_join(directory, command)
        })
        .find(is_executable_file)
}

fn read_environment_value(environment: &IndexMap<JsString, Option<JsString>>, name: &str) -> Option<JsString> {
    let name = JsString::from(name).to_lowercase();
    environment
        .iter()
        .find(|(key, _)| key.to_lowercase() == name)
        .and_then(|(_, value)| value.clone())
}

fn read_process_environment() -> IndexMap<JsString, Option<JsString>> {
    pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), Some(value.into())))
        .collect()
}

fn read_process_cwd() -> Result<JsString, Box<NativeNodeError>> {
    pi_js_compat::process_cwd::cwd().map_err(Box::new)
}

fn resolve_executable_path(cwd: &JsString, command: &JsString) -> Result<JsString, Box<NativeNodeError>> {
    let base = if super::paths::node_is_absolute(command) || super::paths::node_is_absolute(cwd) {
        cwd.clone()
    } else {
        node_join(read_process_cwd()?, cwd)
    };
    node_resolve(base, command).map_err(|error| Box::new(NativeNodeError::new("Error", error.message().clone())))
}

#[cfg(windows)]
fn is_executable_file(path: &JsString) -> bool {
    let path = std::path::PathBuf::from(encode_node_utf8(path));
    match path.extension() {
        None => path.with_extension("exe").is_file(),
        Some(extension) => extension.eq_ignore_ascii_case("exe") && path.is_file(),
    }
}

#[cfg(unix)]
fn is_executable_file(path: &JsString) -> bool {
    let path = encode_node_utf8(path);
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => rustix::fs::access(&path, rustix::fs::Access::EXEC_OK).is_ok(),
        _ => false,
    }
}
