//! Text-token helpers: path prefix parsing and extraction, quote and separator handling, completion values and fd query escaping.

use super::*;

#[derive(Debug)]
pub(super) struct PathPrefix {
    pub(super) raw_prefix: JsString,
    pub(super) is_at_prefix: bool,
    pub(super) is_quoted_prefix: bool,
}

pub(super) fn parse_path_prefix(prefix: &JsString) -> PathPrefix {
    if let Some(raw_prefix) = prefix.strip_prefix("@\"") {
        return PathPrefix {
            raw_prefix: unescape_quoted_path(&raw_prefix),
            is_at_prefix: true,
            is_quoted_prefix: true,
        };
    }
    if let Some(raw_prefix) = prefix.strip_prefix("\"") {
        return PathPrefix {
            raw_prefix: unescape_quoted_path(&raw_prefix),
            is_at_prefix: false,
            is_quoted_prefix: true,
        };
    }
    if let Some(raw_prefix) = prefix.strip_prefix("@") {
        return PathPrefix {
            raw_prefix,
            is_at_prefix: true,
            is_quoted_prefix: false,
        };
    }
    PathPrefix {
        raw_prefix: prefix.clone(),
        is_at_prefix: false,
        is_quoted_prefix: false,
    }
}

/// Where a completed path is inserted: prompt text, or a `!`/`!!` shell command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompletionTarget {
    Prompt,
    ShellCommand,
}

impl CompletionTarget {
    pub(super) fn for_lines(lines: &[JsString]) -> Self {
        if lines.first().is_some_and(|line| line.trim_start().starts_with("!")) {
            Self::ShellCommand
        } else {
            Self::Prompt
        }
    }
}

/// Reverses the escaping of a completed quoted path (`\x` is `x`), so typing more of a quoted
/// path completes against the real filename.
fn unescape_quoted_path(value: &JsString) -> JsString {
    let backslash = u16::from(b'\\');
    let mut unescaped = JsString::default();
    let mut units = value.units().iter().copied().peekable();
    while let Some(unit) = units.next() {
        match units.peek() {
            Some(&next) if unit == backslash => {
                unescaped.push_unit(next);
                units.next();
            }
            _ => unescaped.push_unit(unit),
        }
    }
    unescaped
}

pub(super) fn completion_needs_quotes(path: &JsString, is_quoted_prefix: bool, target: CompletionTarget) -> bool {
    let shell = target == CompletionTarget::ShellCommand;
    is_quoted_prefix
        || path.contains("\"")
        || scalar_values(path)
            .any(|character| is_autocomplete_separator(character) || (shell && is_shell_special(character)))
}

pub(super) fn build_completion_value(
    path: &JsString,
    is_at_prefix: bool,
    is_quoted_prefix: bool,
    target: CompletionTarget,
) -> JsString {
    let shell = target == CompletionTarget::ShellCommand;
    let needs_quotes = completion_needs_quotes(path, is_quoted_prefix, target);
    let prefix = if is_at_prefix { "@" } else { "" };
    if !needs_quotes {
        return JsString::from(prefix) + path;
    }
    // Inside the quotes `\` and `"` are escaped, so the quotes stay balanced even when the name
    // ends in `\`. A shell also expands `$` and backquotes inside double quotes; escaping them
    // passes the exact path as one argument.
    let mut quoted = path.replace("\\", "\\\\").replace("\"", "\\\"");
    if shell {
        quoted = quoted.replace("$", "\\$").replace("`", "\\`");
    }
    JsString::from(prefix) + "\"" + &quoted + "\""
}

/// Characters a POSIX shell treats specially in an unquoted word. `~` is left out: an unquoted
/// `~/` path keeps home expansion, and a quoted one is expanded before quoting.
fn is_shell_special(character: char) -> bool {
    "$`\\\"';&|<>()*?[]#{}!".contains(character)
}

/// Windows separators shown as `/`. Elsewhere `\` is an ordinary filename character and is kept.
pub(super) fn to_display_path(value: &JsString) -> JsString {
    if cfg!(windows) {
        value.replace("\\", "/")
    } else {
        value.clone()
    }
}

fn escape_regex(value: &JsString) -> JsString {
    let special = JsString::from(".*+?^${}()|[]\\");
    let mut escaped = JsString::default();
    for unit in value.units() {
        if special.units().contains(unit) {
            escaped.push_str("\\");
        }
        escaped.push_unit(*unit);
    }
    escaped
}

pub(super) fn build_fd_path_query(query: &JsString) -> JsString {
    let normalized = to_display_path(query);
    if !normalized.contains("/") {
        return escape_regex(&normalized);
    }

    let has_trailing_separator = normalized.ends_with("/");
    let start = normalized
        .units()
        .iter()
        .position(|unit| *unit != 47)
        .unwrap_or(normalized.len());
    let end = normalized
        .units()
        .iter()
        .rposition(|unit| *unit != 47)
        .map_or(0, |index| index + 1);
    let trimmed = normalized.slice(start, end);
    if trimmed.is_empty() {
        return normalized;
    }

    let separator_pattern = r"[\\/]";
    let segments: Vec<JsString> = trimmed
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|value| escape_regex(&value))
        .collect();
    let mut pattern = JsString::join(segments.iter(), separator_pattern);
    if has_trailing_separator {
        pattern.push_str(separator_pattern);
    }
    pattern
}

fn punctuation_regex() -> &'static Regex {
    static PUNCTUATION: OnceLock<Regex> = OnceLock::new();
    PUNCTUATION.get_or_init(|| Regex::new(r"^\p{Punctuation}$").expect("valid Unicode punctuation regex"))
}

fn is_autocomplete_separator(character: char) -> bool {
    if is_js_whitespace_char(character) || CJK_PUNCTUATION_EXCEPTIONS.contains(character) {
        return true;
    }
    if !is_cjk_break(character) {
        return false;
    }

    let mut encoded = [0; 4];
    punctuation_regex().is_match(character.encode_utf8(&mut encoded))
}

fn is_path_delimiter(character: char) -> bool {
    matches!(character, ' ' | '\t' | '"' | '\'' | '=')
}

fn find_last_delimiter(text: &JsString) -> Option<usize> {
    let mut unit_index = 0;
    let mut last_delimiter = None;
    for decoded in std::char::decode_utf16(text.units().iter().copied()) {
        let Ok(character) = decoded else {
            unit_index += 1;
            continue;
        };
        let width = character.len_utf16();
        if is_path_delimiter(character) || is_autocomplete_separator(character) {
            last_delimiter = Some(unit_index + width - 1);
        }
        unit_index += width;
    }
    last_delimiter
}

fn find_autocomplete_separator_start(text: &JsString) -> Option<usize> {
    let mut unit_index = 0;
    for decoded in std::char::decode_utf16(text.units().iter().copied()) {
        let Ok(character) = decoded else {
            unit_index += 1;
            continue;
        };
        if is_autocomplete_separator(character) {
            return Some(unit_index);
        }
        unit_index += character.len_utf16();
    }
    None
}

fn path_wrapper_closer(unit: u16) -> Option<u16> {
    let opener = char::from_u32(u32::from(unit))?;
    let closer = match opener {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        '`' => '`',
        _ => return None,
    };
    Some(closer as u16)
}

/// Length of the filename
/// suffix already after the cursor, excluding closers of the prose wrappers before the token.
pub(super) fn matching_token_suffix_length(
    value: &JsString,
    after_cursor: &JsString,
    prefix: &JsString,
    before_prefix: &JsString,
) -> usize {
    let quoted = prefix.starts_with("\"") || prefix.starts_with("@\"");
    let end = if quoted {
        closing_quote_end(after_cursor)
    } else {
        find_autocomplete_separator_start(after_cursor).unwrap_or(after_cursor.len())
    };
    let token_rest = after_cursor.slice(0, end);
    let unwrapped_overlap = if value.ends_with(&token_rest) {
        token_rest.len()
    } else {
        0
    };
    if quoted || token_rest.is_empty() {
        return unwrapped_overlap;
    }
    let mut closers = JsString::default();
    for closer in before_prefix
        .units()
        .iter()
        .rev()
        .map_while(|unit| path_wrapper_closer(*unit))
    {
        closers.push_unit(closer);
    }
    if closers.is_empty() || (unwrapped_overlap > 0 && !token_rest.ends_with(&closers)) {
        return unwrapped_overlap;
    }
    // Reserve the closing wrappers even if the selected filename ends in the same punctuation.
    let Some(wrapper_start) = last_index_of_units(token_rest.units(), closers.units()) else {
        return unwrapped_overlap;
    };
    let existing = token_rest.slice(0, wrapper_start);
    if value.ends_with(&existing) || value.starts_with(prefix.clone() + &existing) {
        existing.len()
    } else {
        0
    }
}

/// Length up to and including the first unescaped `"` (0 when there is none).
fn closing_quote_end(text: &JsString) -> usize {
    let mut units = text.units().iter().copied().enumerate();
    while let Some((index, unit)) = units.next() {
        if unit == u16::from(b'\\') {
            units.next();
        } else if unit == u16::from(b'"') {
            return index + 1;
        }
    }
    0
}

fn last_index_of_units(haystack: &[u16], needle: &[u16]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|window| window == needle)
}

fn strip_leading_wrappers(token: &JsString) -> JsString {
    let mut result = token.clone();
    loop {
        let Some(first) = result.units().first().copied() else {
            return result;
        };
        let Some(closer) = path_wrapper_closer(first) else {
            return result;
        };
        if result.units().iter().skip(1).any(|unit| *unit == closer) {
            return result;
        }
        result = result.slice(1, result.len());
    }
}

fn ends_at_token_start(text: &JsString) -> bool {
    text.is_empty() || scalar_values(text).last().is_some_and(is_autocomplete_separator)
}

/// Start of a `"` quote still open at the end of `text`. Inside quotes `\` escapes the next
/// character, as completion writes it, so an escaped `\"` does not close the quote.
fn find_unclosed_quote_start(text: &JsString) -> Option<usize> {
    let mut quote_start = None;
    let mut units = text.units().iter().copied().enumerate();
    while let Some((index, unit)) = units.next() {
        if quote_start.is_some() && unit == u16::from(b'\\') {
            units.next();
        } else if unit == u16::from(b'"') {
            quote_start = if quote_start.is_some() { None } else { Some(index) };
        }
    }
    quote_start
}

fn is_token_start(text: &JsString, index: usize) -> bool {
    let mut start = index;
    while start > 0 && path_wrapper_closer(text.units()[start - 1]).is_some() {
        start -= 1;
    }
    let previous_is_path_delimiter = start > 0
        && text
            .units()
            .get(start - 1)
            .is_some_and(|unit| matches!(char::from_u32(u32::from(*unit)), Some(' ' | '\t' | '"' | '\'' | '=')));
    previous_is_path_delimiter || ends_at_token_start(&text.slice(0, start))
}

fn extract_quoted_prefix(text: &JsString) -> Option<JsString> {
    let quote_start = find_unclosed_quote_start(text)?;
    if quote_start > 0 && text.slice(0, quote_start).ends_with("@") {
        if !is_token_start(text, quote_start - 1) {
            return None;
        }
        return Some(text.slice(quote_start - 1, text.len()));
    }
    if !is_token_start(text, quote_start) {
        return None;
    }
    Some(text.slice(quote_start, text.len()))
}

pub(super) fn extract_at_prefix(text: &JsString) -> Option<JsString> {
    if let Some(quoted_prefix) = extract_quoted_prefix(text)
        && quoted_prefix.starts_with("@\"")
    {
        return Some(quoted_prefix);
    }

    let token_start = find_last_delimiter(text).map_or(0, |index| index + 1);
    let token = strip_leading_wrappers(&text.slice(token_start, text.len()));
    if token.starts_with("@") {
        return Some(token);
    }
    None
}

pub(super) fn extract_path_prefix(text: &JsString, force_extract: bool) -> Option<JsString> {
    if let Some(quoted_prefix) = extract_quoted_prefix(text) {
        return Some(quoted_prefix);
    }

    let path_prefix = match find_last_delimiter(text) {
        Some(index) => text.slice(index + 1, text.len()),
        None => text.clone(),
    };
    let path_prefix = strip_leading_wrappers(&path_prefix);

    if force_extract {
        return Some(path_prefix);
    }
    if path_prefix.contains("/") || path_prefix.starts_with(".") || path_prefix.starts_with("~/") {
        return Some(path_prefix);
    }
    if path_prefix.is_empty() && !text.is_empty() && ends_at_token_start(text) {
        return Some(path_prefix);
    }
    None
}
