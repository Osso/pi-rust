//! Owner-only files with `NAME=VALUE` lines. No message contains a value or a line's text.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use pi_js_compat::js_json::encode_node_utf8;

use super::{is_replaceable_value, is_secret_name};

/// Holds secrets that are not in the environment, such as old values after a rotation.
const HOST_VALUES_FILE: &str = "secret-values";

#[derive(Default)]
pub struct ValuesFile {
    pub variables: Vec<(String, String)>,
    pub problems: Vec<String>,
}

/// The values in the state directory's file. A problem must not stop a tool call or switch the
/// usable lines off, so it goes to stderr.
pub(super) fn read_host_values() -> Vec<(String, String)> {
    let path = match crate::config::get_user_state_root() {
        Ok(directory) => PathBuf::from(encode_node_utf8(&directory)).join(HOST_VALUES_FILE),
        Err(error) => {
            eprintln!(
                "Cannot find the secret values file: {}",
                encode_node_utf8(error.message())
            );
            return Vec::new();
        }
    };
    let file = match read_values_file(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => ValuesFile {
            problems: vec![error.to_string()],
            ..ValuesFile::default()
        },
        Ok(file) => file,
    };
    for problem in &file.problems {
        eprintln!("{}: {problem}", path.display());
    }
    file.variables
}

/// Reads every usable line. A name can occur more than once.
pub fn read_values_file(path: &Path) -> io::Result<ValuesFile> {
    let mut file = ValuesFile::default();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            file.problems
                .push("other users can read this file; set mode 600".to_owned());
        }
    }
    let bytes = fs::read(path)?;
    for (index, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match line.split_once('=') {
            Some((name, value)) if is_secret_name(name) && is_replaceable_value(value) => {
                file.variables.push((name.to_owned(), value.to_owned()));
            }
            Some(_) => file.problems.push(format!(
                "line {}: the name does not mark a secret, or the value is too short or a path",
                index + 1
            )),
            None => file.problems.push(format!("line {} is not NAME=VALUE", index + 1)),
        }
    }
    Ok(file)
}
