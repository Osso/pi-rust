//! Windows and POSIX root, dirname and basename helpers used to compare package-manager paths.

use super::*;

/// Minimal `path.posix` / `path.win32` helpers for the package-manager path shapes.
pub(super) struct PathFlavor {
    pub(super) windows: bool,
}

impl PathFlavor {
    pub(super) fn dirname(&self, path: &str) -> String {
        if self.windows {
            windows_dirname(path)
        } else {
            encode_node_utf8(&node_dirname(path))
        }
    }

    pub(super) fn basename(&self, path: &str) -> String {
        if self.windows {
            windows_basename(path)
        } else {
            encode_node_utf8(&node_basename(path))
        }
    }
}

fn is_windows_separator(byte: u8) -> bool {
    matches!(byte, b'/' | b'\\')
}

fn has_windows_drive(path: &[u8]) -> bool {
    path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':'
}

fn windows_unc_root_end(path: &[u8]) -> Option<usize> {
    if path.len() < 2 || !is_windows_separator(path[1]) {
        return None;
    }
    let server_end = (2..path.len()).find(|index| is_windows_separator(path[*index]))?;
    if server_end == 2 {
        return None;
    }
    let share_start = (server_end..path.len()).find(|index| !is_windows_separator(path[*index]))?;
    let share_end = (share_start..path.len()).find(|index| is_windows_separator(path[*index]));
    Some(share_end.map_or(path.len(), |index| index + 1))
}

fn windows_root_end(path: &[u8]) -> Option<usize> {
    if path.first().is_some_and(|byte| is_windows_separator(*byte)) {
        windows_unc_root_end(path).or(Some(1))
    } else if has_windows_drive(path) {
        Some(if path.get(2).is_some_and(|byte| is_windows_separator(*byte)) {
            3
        } else {
            2
        })
    } else {
        None
    }
}

/// Node win32 dirname preserves original separator spelling, device roots and UNC shares.
/// ASCII separator offsets are UTF-8 boundaries, including in Unicode native path facts.
fn windows_dirname(path: &str) -> String {
    let bytes = path.as_bytes();
    let root = windows_root_end(bytes);
    let mut matched_separator = true;
    for index in (root.unwrap_or(0)..bytes.len()).rev() {
        if is_windows_separator(bytes[index]) {
            if !matched_separator {
                return path[..index].to_owned();
            }
        } else {
            matched_separator = false;
        }
    }
    root.map_or_else(|| ".".to_owned(), |end| path[..end].to_owned())
}

fn windows_basename(path: &str) -> String {
    let start = if has_windows_drive(path.as_bytes()) { 2 } else { 0 };
    let trimmed = path[start..].trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_owned()
}
