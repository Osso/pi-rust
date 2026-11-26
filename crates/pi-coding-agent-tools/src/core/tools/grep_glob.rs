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
        JsString::from("pigrep:") + name,
        "--type".into(),
        "pigrep".into(),
    ]
}

/// Apply directory-qualified globs to paths relative to the search root.
pub fn matches_grep_glob(relative_path: &JsString, raw_glob: &JsString) -> bool {
    if !has_directory_part(raw_glob) {
        return true;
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
