use std::sync::OnceLock;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::{JsRegex, JsRegexError};

const MAX_PENDING_ANSI_LENGTH: usize = 256;

fn ansi_regex() -> &'static JsRegex {
    static REGEX: OnceLock<JsRegex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // OSC payloads accept every UTF-16 unit until BEL, ESC\\ or C1 ST.
        JsRegex::new(
            r"(?:\x1B\][\s\S]*?(?:\x07|\x1B\\|\u009C))|(?:(?:\x1B\[|\u009B)[<=>]|[\x1B\u009B][\[\]()#;?]*)(?:[0-9]{1,4}(?:[;:][0-9]{0,4})*)?[0-9A-PR-TZcf-nq-uy=><~]",
        )
        .expect("the ANSI compatibility pattern must compile")
    })
}

fn unfinished_ansi_regex() -> Result<&'static JsRegex, JsRegexError> {
    static REGEX: OnceLock<Result<JsRegex, JsRegexError>> = OnceLock::new();
    match REGEX.get_or_init(|| {
        JsRegex::new(
            r"(?:\x1B\](?:[^\x07\u009C\x1B]|\x1B(?!\\))*|(?:(?:\x1B\[|\u009B)[<=>]|[\x1B\u009B][\[\]()#;?]*)(?:[0-9]{1,4}(?:[;:][0-9]{0,4})*)?)$",
        )
    }) {
        Ok(regex) => Ok(regex),
        Err(error) => Err(error.clone()),
    }
}

/// Split off a bounded unfinished ANSI suffix before sanitizing streamed text.
pub fn split_incomplete_ansi_suffix(value: &JsString) -> Result<(JsString, JsString), JsRegexError> {
    let window_start = value.len().saturating_sub(MAX_PENDING_ANSI_LENGTH);
    let window = &value.units()[window_start..];
    if !has_ansi_introducer(window) {
        return Ok((value.clone(), JsString::default()));
    }
    let Some(matched) = unfinished_ansi_regex()?.first_match_range(window) else {
        return Ok((value.clone(), JsString::default()));
    };
    let split_at = window_start + matched.start;
    Ok((value.slice(0, split_at), value.slice(split_at, value.len())))
}

fn has_ansi_introducer(units: &[u16]) -> bool {
    units.iter().any(|unit| matches!(unit, 0x1b | 0x9b))
}

/// Visit the original UTF-16 text between complete ANSI sequences, in order.
pub fn for_each_ansi_free_span(value: &JsString, mut visit: impl FnMut(&[u16])) {
    let units = value.units();
    let mut start = 0;
    if has_ansi_introducer(units) {
        ansi_regex().for_each_match_range(units, |range| {
            if start < range.start {
                visit(&units[start..range.start]);
            }
            start = range.end;
        });
    }
    if start < units.len() {
        visit(&units[start..]);
    }
}

/// Strip ANSI escape sequences without projecting the remaining JS string.
pub fn strip_ansi(value: &JsString) -> JsString {
    let mut output = Vec::new();
    for_each_ansi_free_span(value, |span| output.extend_from_slice(span));
    JsString::from_utf16(output)
}

#[cfg(test)]
mod lossless_tests {
    use super::*;

    #[test]
    fn ansi_removal_preserves_distinct_surrogates_and_pairs() {
        let content = JsString::from_utf16(vec![0xd800, 0xd801, 0xd83d, 0xde00, 0xfffd]);
        let decorated = JsString::from("\x1b[31m") + &content + "\x1b[0m";
        assert_eq!(strip_ansi(&decorated), content);
        let osc = JsString::from("\x1b]0;") + JsString::from_utf16(vec![0xd800]) + "\x07" + &content;
        assert_eq!(strip_ansi(&osc), content);
    }
}
