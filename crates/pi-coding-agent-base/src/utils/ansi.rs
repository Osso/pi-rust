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
    if !value.contains('\u{1b}') && !value.contains('\u{9b}') {
        return Ok((value.clone(), JsString::default()));
    }
    let window_start = value.len().saturating_sub(MAX_PENDING_ANSI_LENGTH);
    let window = value.slice(window_start, value.len());
    let Some(matched) = unfinished_ansi_regex()?.find(window) else {
        return Ok((value.clone(), JsString::default()));
    };
    let split_at = window_start + matched.start();
    Ok((value.slice(0, split_at), value.slice(split_at, value.len())))
}

/// Strip ANSI escape sequences without projecting the remaining JS string.
pub fn strip_ansi(value: &JsString) -> JsString {
    if !value.contains('\u{1b}') && !value.contains('\u{9b}') {
        return value.clone();
    }
    ansi_regex().replace_all(value, "")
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
