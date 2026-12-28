//! Pictures that a question or an option shows, passed on as absolute paths.

use std::io::Read as _;

use super::*;
use crate::core::tools::path_utils::resolve_read_path;
use crate::utils::mime::detect_supported_image_mime_type;

/// The size limit for one file that a client reads from a session.
pub const MAX_SESSION_FILE_BYTES: u64 = 20 * 1024 * 1024;
const SNIFF_BYTES: u64 = 4_100;
const SHOWN_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Replaces each picture path with its absolute path; fails on the first file that a client cannot show.
pub fn resolve_question_pictures(params: &JsValue, cwd: &JsString) -> Result<JsValue, ToolError> {
    let mut params = params.clone();
    for question in params["questions"].as_array_mut().into_iter().flatten() {
        resolve_picture(question, cwd)?;
        let options = question.get_mut("options").and_then(JsValue::as_array_mut);
        for option in options.into_iter().flatten() {
            resolve_picture(option, cwd)?;
        }
    }
    Ok(params)
}

fn resolve_picture(owner: &mut JsValue, cwd: &JsString) -> Result<(), ToolError> {
    let Some(path) = owner.get("image").and_then(JsValue::as_string).cloned() else {
        return Ok(());
    };
    let resolved = resolve_read_path(path, cwd.clone()).map_err(|error| ToolError::new(error.to_string()))?;
    check_picture(&encode_node_utf8(&resolved))
        .map_err(|cause| ToolError::new(js_format!("Cannot show the picture {}: {}", resolved, cause)))?;
    owner["image"] = JsValue::String(resolved);
    Ok(())
}

fn check_picture(path: &str) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    // Opening a pipe would wait for a writer.
    if !metadata.is_file() {
        return Err("not a regular file".to_owned());
    }
    if metadata.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "the file has {} bytes; the limit is {MAX_SESSION_FILE_BYTES} bytes",
            metadata.len()
        ));
    }
    let mut start = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(SNIFF_BYTES).read_to_end(&mut start))
        .map_err(|error| error.to_string())?;
    // The detector skips animated PNG files, which models do not accept but clients show.
    let shown = start.starts_with(b"\x89PNG\r\n\x1a\n")
        || detect_supported_image_mime_type(&start).is_some_and(|mime| SHOWN_TYPES.contains(&mime.as_str()));
    if shown {
        Ok(())
    } else {
        Err("not a PNG, JPEG, GIF or WebP file".to_owned())
    }
}
