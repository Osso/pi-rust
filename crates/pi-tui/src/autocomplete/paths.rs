//! Path helpers: relative completion paths, suggestion ordering, slice clamping, normalization, POSIX join/dirname/basename and project scope.

use super::*;

pub(super) fn relative_completion_path(display_prefix: &JsString, name: &JsString) -> JsString {
    if display_prefix.ends_with("/") {
        return display_prefix.clone() + name;
    }
    if display_prefix.contains("/") || display_prefix.contains('\\') {
        return completion_path_with_directory(display_prefix, name);
    }
    if display_prefix.starts_with("~") {
        return JsString::from("~/") + name;
    }
    name.clone()
}

fn completion_path_with_directory(display_prefix: &JsString, name: &JsString) -> JsString {
    if let Some(home_relative_dir) = display_prefix.strip_prefix("~/") {
        let dir = posix_dirname(home_relative_dir);
        return if dir == "." {
            JsString::from("~/") + name
        } else {
            JsString::from("~/") + posix_join(&[dir, name.clone()])
        };
    }
    if display_prefix.starts_with("/") {
        let dir = posix_dirname(display_prefix);
        return if dir == "/" {
            JsString::from("/") + name
        } else {
            dir + "/" + name
        };
    }
    let relative_path = posix_join(&[posix_dirname(display_prefix), name.clone()]);
    if display_prefix.starts_with("./") && !relative_path.starts_with("./") {
        JsString::from("./") + relative_path
    } else {
        relative_path
    }
}

pub(super) fn compare_suggestions(left: &AutocompleteItem, right: &AutocompleteItem) -> std::cmp::Ordering {
    let left_is_dir = left.label.ends_with("/");
    let right_is_dir = right.label.ends_with("/");
    if left_is_dir != right_is_dir {
        return right_is_dir.cmp(&left_is_dir);
    }
    locale_compare_utf16(left.label.units(), right.label.units())
}

pub(super) fn clamp_boundary(text: &JsString, index: usize) -> usize {
    index.min(text.len())
}

pub(super) fn normalize_slice_index(length: usize, index: i128) -> usize {
    let offset = if index < 0 { length as i128 + index } else { index };
    offset.clamp(0, length as i128) as usize
}

fn normalize_path(path: &JsString) -> JsString {
    if path.is_empty() {
        return JsString::from(".");
    }
    let is_absolute = path.starts_with("/");
    let trailing_separator = path.ends_with("/");
    let segments = normalize_path_segments(path, is_absolute);
    let mut normalized = JsString::join(segments.iter(), "/");
    if normalized.is_empty() {
        if is_absolute {
            return JsString::from("/");
        }
        return JsString::from(if trailing_separator { "./" } else { "." });
    }
    if trailing_separator {
        normalized.push_str("/");
    }
    if is_absolute {
        JsString::from("/") + normalized
    } else {
        normalized
    }
}

fn normalize_path_segments(path: &JsString, is_absolute: bool) -> Vec<JsString> {
    let mut segments: Vec<JsString> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            match segments.last() {
                Some(last) if last != ".." => {
                    segments.pop();
                }
                Some(_) => segments.push(JsString::from("..")),
                None if !is_absolute => segments.push(JsString::from("..")),
                None => {}
            }
        } else {
            segments.push(segment);
        }
    }
    segments
}

pub(super) fn posix_join(parts: &[JsString]) -> JsString {
    normalize_path(&JsString::join(parts.iter(), "/"))
}

pub fn posix_dirname(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    if path.is_empty() {
        return JsString::from(".");
    }
    let has_root = path.starts_with("/");
    let bytes = path.units();
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    for index in (1..bytes.len()).rev() {
        if bytes[index] == u16::from(b'/') {
            if !matched_slash {
                end = Some(index);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => JsString::from("/"),
        None => JsString::from("."),
        Some(1) if has_root => JsString::from("//"),
        Some(index) => path.slice(0, index),
    }
}

pub fn posix_basename(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    if path.is_empty() {
        return JsString::default();
    }
    let bytes = path.units();
    let mut start = 0;
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    for index in (0..bytes.len()).rev() {
        if bytes[index] == u16::from(b'/') {
            if !matched_slash {
                start = index + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(index + 1);
        }
    }
    match end {
        None => JsString::default(),
        Some(end) => path.slice(start, end),
    }
}

pub(super) fn relative_project_scope(project_dir: &JsString, base_dir: &JsString) -> Option<JsString> {
    let project = normalize_path(project_dir);
    let base = normalize_path(base_dir);
    let project_text = encode_node_utf8(&project);
    let base_text = encode_node_utf8(&base);
    let project_path = Path::new(&project_text);
    let base_path = Path::new(&base_text);
    let relative = base_path.strip_prefix(project_path).ok()?;
    Some(JsString::from(relative.to_string_lossy().replace('\\', "/")))
}
