//! The `<repo_docs_files>` section of the system prompt: the files under the prompt cwd's `docs/`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::node_fs_error;
use std::collections::HashSet;

use crate::utils::paths::{node_join, relative_path};

const EXCLUDED_DOC_DIRS: [&str; 3] = ["claw-specs", "openclaw", "wiki"];
const EXPLICIT_DOC_FILES: [&str; 2] = ["docs/openclaw/README.md", "docs/wiki/README.md"];

fn path_exists(path: &JsString) -> Result<bool, JsString> {
    match std::fs::metadata(encode_node_utf8(path)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(node_fs_error(&error, "stat", path)),
    }
}

/// `path.split(sep).join("/")`.
fn to_portable_path(path: &JsString) -> JsString {
    JsString::join(path.split(std::path::MAIN_SEPARATOR), "/")
}

fn collect_docs_files(cwd: &JsString, current_dir: &JsString, files: &mut Vec<JsString>) -> Result<(), JsString> {
    let entries = std::fs::read_dir(encode_node_utf8(current_dir))
        .map_err(|error| node_fs_error(&error, "scandir", current_dir))?;
    for entry in entries {
        let entry = entry.map_err(|error| JsString::from(error.to_string()))?;
        // `readdir` decodes entry names as UTF-8.
        let name = JsString::from(entry.file_name().to_string_lossy().as_ref());
        let absolute_path = node_join(current_dir.clone(), name.clone());
        let relative = relative_path(cwd, &absolute_path).map_err(|error| error.message().clone())?;
        let file_type = entry.file_type().map_err(|error| JsString::from(error.to_string()))?;
        if file_type.is_dir() {
            if !EXCLUDED_DOC_DIRS.iter().any(|excluded| name == **excluded) {
                collect_docs_files(cwd, &absolute_path, files)?;
            }
        } else if file_type.is_file() {
            files.push(to_portable_path(&relative));
        }
    }
    Ok(())
}

/// The `<repo_docs_files>` section for `cwd`, or `None` without a non-empty `docs/` directory.
pub fn build_docs_context(cwd: &JsString) -> Result<Option<JsString>, JsString> {
    let docs_dir = node_join(cwd.clone(), "docs");
    if !path_exists(&docs_dir)? {
        return Ok(None);
    }

    let mut files = Vec::new();
    collect_docs_files(cwd, &docs_dir, &mut files)?;
    for file in EXPLICIT_DOC_FILES {
        if path_exists(&node_join(cwd.clone(), file))? {
            files.push(file.into());
        }
    }

    // `[...new Set(files)].sort()`: first occurrence wins, then UTF-16 code unit order.
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(file.clone()));
    files.sort_by(|left, right| left.units().cmp(right.units()));
    if files.is_empty() {
        return Ok(None);
    }
    Ok(Some(js_format!(
        "<repo_docs_files>\ndocs/ file tree:\n{}\n</repo_docs_files>",
        JsString::join(files, ", ")
    )))
}
