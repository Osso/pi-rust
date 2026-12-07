//! Glob argument and result filtering used by the grep tool.

use pi_js_compat::js_json::JsString;
use pi_js_compat::minimatch::{MinimatchOptions, minimatch};

/// Build ripgrep filters that do not override its `.gitignore` handling.
pub fn grep_glob_args(raw_glob: &JsString) -> Vec<JsString> {
    let glob = without_dot_slash(raw_glob);
    let has_directory_part = has_directory_part(raw_glob);
    if glob.starts_with('!') {
        return if has_directory_part {
            Vec::new()
        } else {
            vec!["--glob".into(), glob]
        };
    }

    let name = glob.slice(last_top_level_slash(&glob).map_or(0, |slash| slash + 1), glob.len());
    if name.units().contains(&u16::from(b'/')) {
        return Vec::new();
    }

    vec![
        "--type-add".into(),
        JsString::from("pigrep:") + colons_as_wildcards(&name),
        "--type".into(),
        "pigrep".into(),
    ]
}

/// ripgrep splits a type definition on `:`, so a filename glob cannot contain one. Each colon
/// (escaped or not) becomes `?`; [`matches_grep_glob`] then applies the exact glob to the results.
fn colons_as_wildcards(name: &JsString) -> JsString {
    let colon = u16::from(b':');
    let backslash = u16::from(b'\\');
    let units = name.units();
    let mut result = Vec::with_capacity(units.len());
    let mut index = 0usize;
    while index < units.len() {
        let escaped_colon = units[index] == backslash && units.get(index + 1) == Some(&colon);
        if units[index] == colon || escaped_colon {
            result.push(u16::from(b'?'));
            index += if escaped_colon { 2 } else { 1 };
            continue;
        }
        result.push(units[index]);
        if units[index] == backslash
            && let Some(next) = units.get(index + 1)
        {
            result.push(*next);
            index += 1;
        }
        index += 1;
    }
    JsString::from_utf16(result)
}

fn has_colon(glob: &JsString) -> bool {
    glob.units().contains(&u16::from(b':'))
}

/// Apply directory-qualified globs to paths relative to the search root.
pub fn matches_grep_glob(relative_path: &JsString, raw_glob: &JsString) -> bool {
    if !has_directory_part(raw_glob) {
        return raw_glob.starts_with('!') || !has_colon(raw_glob) || matches_file_name(relative_path, raw_glob);
    }

    let glob = without_dot_slash(raw_glob);
    let excluded = glob.starts_with('!');
    let pattern = strip_negation_and_root(&glob);
    let options = MinimatchOptions {
        dot: true,
        nocomment: true,
        ..MinimatchOptions::default()
    };
    minimatch(relative_path, pattern, &options) != excluded
}

/// Matches the final path component, as ripgrep type globs do.
fn matches_file_name(relative_path: &JsString, glob: &JsString) -> bool {
    let units = relative_path.units();
    let start = units
        .iter()
        .rposition(|unit| *unit == u16::from(b'/'))
        .map_or(0, |slash| slash + 1);
    let options = MinimatchOptions {
        dot: true,
        nocomment: true,
        ..MinimatchOptions::default()
    };
    minimatch(
        relative_path.slice(start, relative_path.len()),
        without_dot_slash(glob),
        &options,
    )
}

fn has_directory_part(glob: &JsString) -> bool {
    glob.units().contains(&u16::from(b'/'))
}

fn without_dot_slash(glob: &JsString) -> JsString {
    let units = glob.units();
    let mut cursor = usize::from(units.first() == Some(&u16::from(b'!')));
    let start = cursor;
    while units.get(cursor) == Some(&u16::from(b'.')) && units.get(cursor + 1) == Some(&u16::from(b'/')) {
        cursor = cursor.saturating_add(2);
    }
    if cursor == start {
        return glob.clone();
    }

    let prefix = if start == 1 { "!" } else { "" };
    JsString::from(prefix) + glob.slice(cursor, glob.len())
}

fn last_top_level_slash(glob: &JsString) -> Option<usize> {
    let units = glob.units();
    let mut depth = 0usize;
    let mut last = None;
    let mut index = 0usize;
    while index < units.len() {
        match units[index] {
            unit if unit == u16::from(b'\\') => {
                index = index.saturating_add(2);
                continue;
            }
            unit if unit == u16::from(b'{') => depth = depth.saturating_add(1),
            unit if unit == u16::from(b'}') => depth = depth.saturating_sub(1),
            unit if unit == u16::from(b'/') && depth == 0 => last = Some(index),
            _ => {}
        }
        index = index.saturating_add(1);
    }
    last
}

fn strip_negation_and_root(glob: &JsString) -> JsString {
    let units = glob.units();
    let mut cursor = usize::from(units.first() == Some(&u16::from(b'!')));
    if units.get(cursor) == Some(&u16::from(b'/')) {
        cursor = cursor.saturating_add(1);
    }
    glob.slice(cursor, glob.len())
}
