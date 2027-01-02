use std::sync::Mutex;

use pi_js_compat::js_json::JsString;
use pi_js_compat::node_ignore::{Ignore, IgnoreError};

/// Gitignore-style matcher accumulating rules from every visited directory.
pub struct IgnoreMatcher {
    root_dir: JsString,
    state: Mutex<Ignore>,
}

impl IgnoreMatcher {
    pub fn new(root_dir: impl Into<JsString>) -> Self {
        Self {
            root_dir: root_dir.into(),
            state: Mutex::new(Ignore::new()),
        }
    }

    pub fn add(&self, patterns: &[JsString]) {
        let mut matcher = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for pattern in patterns {
            matcher.add(pattern.clone());
        }
    }

    pub fn ignores(&self, path: impl Into<JsString>, is_dir: bool) -> Result<bool, IgnoreError> {
        let mut relative = relative_env_path(&self.root_dir, &path.into());
        if is_dir && !relative.ends_with('/') {
            relative.push_str("/");
        }
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ignores(relative)
    }
}

/// Rebases a gitignore rule while preserving its anchoring, negation, and leading escapes.
pub fn prefix_ignore_pattern(line: impl Into<JsString>, prefix: &JsString) -> Option<JsString> {
    let line = line.into();
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    if prefix.is_empty() {
        return Some(line);
    }

    let negated = line.starts_with('!');
    let pattern = if negated { line.slice(1, line.len()) } else { line };
    let without_trailing_slash = pattern.strip_suffix("/").unwrap_or(pattern.clone());
    let anchored = pattern.starts_with("/") || without_trailing_slash.contains('/');
    let relative_pattern = pattern.strip_prefix("/").unwrap_or(pattern);
    let mut prefixed = escape_ignore_prefix(prefix);
    if !anchored {
        prefixed.push_str("**/");
    }
    prefixed.push_str(relative_pattern);
    Some(if negated {
        JsString::from("!") + prefixed
    } else {
        prefixed
    })
}

fn escape_ignore_prefix(prefix: &JsString) -> JsString {
    const BACKSLASH: u16 = b'\\' as u16;
    const HASH: u16 = b'#' as u16;
    const BANG: u16 = b'!' as u16;
    const STAR: u16 = b'*' as u16;
    const QUESTION: u16 = b'?' as u16;
    const OPEN_BRACKET: u16 = b'[' as u16;
    const CLOSE_BRACKET: u16 = b']' as u16;

    let mut escaped = JsString::default();
    for (index, &unit) in prefix.units().iter().enumerate() {
        let escaped_leading_marker = index == 0 && matches!(unit, HASH | BANG);
        let escaped_glob_character = matches!(unit, BACKSLASH | STAR | QUESTION | OPEN_BRACKET | CLOSE_BRACKET);
        if escaped_leading_marker || escaped_glob_character {
            escaped.push_unit(BACKSLASH);
        }
        escaped.push_unit(unit);
    }
    escaped
}

fn relative_env_path(root: &JsString, path: &JsString) -> JsString {
    let root = root.replace('\\', "/");
    let path = path.replace('\\', "/");
    let root_end = root
        .units()
        .iter()
        .rposition(|unit| *unit != 0x2f)
        .map_or(0, |index| index + 1);
    let path_end = path
        .units()
        .iter()
        .rposition(|unit| *unit != 0x2f)
        .map_or(0, |index| index + 1);
    let root = root.slice(0, root_end);
    let path = path.slice(0, path_end);
    if path == root {
        return JsString::default();
    }
    if let Some(rest) = path.strip_prefix(&root)
        && rest.starts_with('/')
    {
        return rest.slice(1, rest.len());
    }
    let start = path.units().iter().position(|unit| *unit != 0x2f).unwrap_or(path.len());
    path.slice(start, path.len())
}
