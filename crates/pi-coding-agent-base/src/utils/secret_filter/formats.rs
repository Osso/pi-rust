//! Finds secrets by their format, for values that are neither in the environment nor in the file.

use std::ops::Range;
use std::sync::LazyLock;

use regex::bytes::Regex;

use super::{is_secret_name, write_filler};

/// The largest unfinished secret that is kept back; a private key is much shorter.
const MAX_HELD_BYTES: usize = 64 * 1024;
const MIN_PRIVATE_KEY_BYTES: usize = 40;

/// Group 1 of each expression is the part to replace.
struct Format {
    name: &'static str,
    regex: Regex,
    is_secret: fn(&[u8]) -> bool,
}

static FORMATS: LazyLock<Vec<Format>> = LazyLock::new(|| {
    let format = |name, regex: &str, is_secret| Format {
        name,
        regex: Regex::new(regex).expect("secret format expression"),
        is_secret,
    };
    vec![
        format(
            "PRIVATE_KEY",
            r"(?-u)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----(?:(?:\s|\\+[nr])*(?:Proc-Type|DEK-Info|Version|Comment): [^\n\\]*)*([A-Za-z0-9+/=\s\\]*)",
            |body| body.len() >= MIN_PRIVATE_KEY_BYTES && looks_random(body),
        ),
        // CSS classes and other hyphenated words also start with `sk-`.
        format("SK_API_KEY", r"(?-u)(sk-[A-Za-z0-9_-]{20,})", looks_random),
        format(
            "GITHUB_TOKEN",
            r"(?-u)(gh[opsur]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})",
            |_| true,
        ),
        format("SLACK_TOKEN", r"(?-u)(xox[a-z]-[A-Za-z0-9-]{20,})", |_| true),
        format(
            "SLACK_WEBHOOK",
            r"(?-u)hooks\.slack\.com\\*/services((?:\\*/[A-Za-z0-9]+){3})",
            |_| true,
        ),
        format("GOOGLE_API_KEY", r"(?-u)(AIza[A-Za-z0-9_-]{35})", |_| true),
        format("AWS_ACCESS_KEY_ID", r"(?-u)(AKIA[A-Z0-9]{16})", |_| true),
        format("GITLAB_TOKEN", r"(?-u)(glpat-[A-Za-z0-9_.-]{20,})", |_| true),
    ]
});

/// The last part of a name, `=` or `:`, and the value in group 1. Quotes can have JSON escapes.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?-u)(?i:token|key|password|passwd|passphrase|secret|credentials?)\\*["']?[ \t]{0,4}[:=][ \t]{0,4}\\*["']?([A-Za-z0-9+/_=.~-]{20,})"#,
    )
    .expect("assignment expression")
});

/// The first characters of the formats and of the last part of a secret name.
const STARTS: [&str; 16] = [
    "sk-",
    "gh",
    "github_pat_",
    "xox",
    "AIza",
    "AKIA",
    "glpat-",
    "hooks.slack.com",
    "-----BEGIN ",
    "token",
    "key",
    "password",
    "passwd",
    "passphrase",
    "secret",
    "credentials",
];

/// A secret that has one of the [`STARTS`] and that more bytes can complete or extend. Separate
/// expressions are faster than one, because each can search for its own first characters.
static UNFINISHED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?:sk-|gh[opsur]_?|github_pat_|xox[a-z]-?|AIza|AKIA|glpat-)[A-Za-z0-9_.-]*",
        r"hooks\.slack\.com[A-Za-z0-9/\\]*",
        r"-----BEGIN [A-Z0-9 ]*-{0,5}",
        // The headers of an encrypted key are in the first bytes; the rest is base64.
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----(?s:.{0,256})[A-Za-z0-9+/=\s\\]*",
        r#"(?i:token|key|password|passwd|passphrase|secret|credentials?)\\*["']?[ \t]{0,4}(?:[:=][ \t]{0,4}\\*["']?[A-Za-z0-9+/_=.~-]*)?"#,
    ]
    .iter()
    .map(|expression| Regex::new(&format!("(?-u)(?:{expression})$")).expect("unfinished secret expression"))
    .collect()
});

/// Overwrites every secret in `bytes`; `on_match` receives its name and range.
pub(super) fn mask_formats(bytes: &mut [u8], on_match: &mut impl FnMut(&str, Range<usize>)) {
    for format in FORMATS.iter() {
        for (whole, secret) in matches(&format.regex, bytes) {
            if word_start(bytes, whole.start) == whole.start && (format.is_secret)(&bytes[secret.clone()]) {
                write_filler(&mut bytes[secret.clone()], format.name);
                on_match(format.name, secret);
            }
        }
    }
    for (assignment, value) in matches(&ASSIGNMENT, bytes) {
        let name = assigned_name(bytes, assignment.start);
        if is_secret_name(&name) && looks_random(&bytes[value.clone()]) {
            write_filler(&mut bytes[value.clone()], &name);
            on_match(&name, value);
        }
    }
}

/// Length of the start of `bytes` in which later bytes cannot complete or extend a secret.
pub(super) fn settled_len(bytes: &[u8]) -> usize {
    UNFINISHED
        .iter()
        .filter_map(|regex| regex.find(bytes))
        .map(|found| word_start(bytes, found.start()))
        .min()
        .unwrap_or(bytes.len())
        .min(bytes.len() - possible_start_len(bytes))
        .max(bytes.len().saturating_sub(MAX_HELD_BYTES))
}

/// Length of the longest end of `bytes` that is the first part of one of the [`STARTS`].
fn possible_start_len(bytes: &[u8]) -> usize {
    let is_possible_start = |length: usize| {
        let (before, end) = bytes.split_at(bytes.len() - length);
        let continues_word =
            before.last().is_some_and(u8::is_ascii_alphanumeric) && word_start(bytes, before.len()) != before.len();
        !continues_word
            && STARTS
                .iter()
                .any(|start| start.len() >= length && start.as_bytes()[..length].eq_ignore_ascii_case(end))
    };
    let longest = STARTS.iter().map(|start| start.len()).max().unwrap_or(0);
    (1..=longest.min(bytes.len()))
        .rev()
        .find(|&length| is_possible_start(length))
        .unwrap_or(0)
}

/// The ranges of each whole match and of its group 1.
fn matches(regex: &Regex, bytes: &[u8]) -> Vec<(Range<usize>, Range<usize>)> {
    regex
        .captures_iter(bytes)
        .filter_map(|found| Some((found.get(0)?.range(), found.get(1)?.range())))
        .collect()
}

/// Random text has a long part without separators; names and hyphenated words do not.
fn looks_random(value: &[u8]) -> bool {
    value.split(|byte| !byte.is_ascii_alphanumeric()).any(|part| {
        let has = |is_kind: fn(&u8) -> bool| part.iter().any(is_kind);
        let has_both_cases = has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase);
        has(u8::is_ascii_digit) && (part.len() >= 16 || (part.len() >= 10 && has_both_cases))
    })
}

fn assigned_name(bytes: &[u8], last_part: usize) -> String {
    let name_end = bytes[last_part..]
        .iter()
        .position(|byte| !is_word_byte(byte))
        .map_or(bytes.len(), |length| last_part + length);
    String::from_utf8_lossy(&bytes[word_start(bytes, last_part)..name_end]).into_owned()
}

/// Start of the word around `at`. The letter of a JSON escape (`\n`) or of a terminal color
/// (`[32m`) directly before the word is not a part of it.
fn word_start(bytes: &[u8], at: usize) -> usize {
    let start = bytes[..at]
        .iter()
        .rposition(|byte| !is_word_byte(byte))
        .map_or(0, |before| before + 1);
    let word = &bytes[start..at];
    let prefix = match start.checked_sub(1).map(|before| bytes[before]) {
        Some(b'\\') if matches!(word.first(), Some(b'n' | b'r' | b't')) => 1,
        Some(b'[' | b';') => {
            let digits = word.iter().take_while(|byte| byte.is_ascii_digit()).count();
            if word.get(digits) == Some(&b'm') { digits + 1 } else { 0 }
        }
        _ => 0,
    };
    start + prefix
}

fn is_word_byte(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}
