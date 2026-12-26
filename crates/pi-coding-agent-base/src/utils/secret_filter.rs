//! Replaces known secret values, and text in the format of a secret, with filler of the same length.
//!
//! The length stays the same so that a value can be overwritten in a file that another process
//! appends to, and so that saved offsets into that file stay valid.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use pi_js_compat::js_json::{JsString, JsValue};

mod formats;
mod values_file;

use values_file::read_host_values;
pub use values_file::read_values_file;

const FILE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Shorter values are too likely to occur as ordinary text.
const MIN_VALUE_BYTES: usize = 8;
const SECRET_NAME_PARTS: [&str; 9] = [
    "TOKEN",
    "KEY",
    "APIKEY",
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "SECRET",
    "CREDENTIAL",
    "CREDENTIALS",
];

#[derive(Clone)]
struct Pattern {
    name: String,
    bytes: Vec<u8>,
    units: Vec<u16>,
}

/// The secret values to replace, longest first so that a value inside another one cannot win.
#[derive(Clone, Default)]
pub struct SecretFilter {
    patterns: Vec<Pattern>,
    masks_formats: bool,
}

impl SecretFilter {
    /// The secrets in this process's environment and in the host's values file, and all text in the
    /// format of a secret.
    pub fn from_host() -> Self {
        Self {
            masks_formats: true,
            ..Self::from_variables(pi_js_compat::process_env::vars().into_iter().chain(read_host_values()))
        }
    }

    /// Selects the variables whose name marks a secret and whose value can be replaced safely.
    pub fn from_variables(variables: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut patterns: Vec<Pattern> = variables
            .into_iter()
            .filter(|(name, value)| is_secret_name(name) && is_replaceable_value(value))
            .flat_map(|(name, value)| spellings(&value).map(move |spelling| pattern(&name, &spelling)))
            .collect();
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.bytes.len()));
        Self {
            patterns,
            masks_formats: false,
        }
    }

    pub fn has_name(&self, name: &str) -> bool {
        self.patterns.iter().any(|pattern| pattern.name == name)
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty() && !self.masks_formats
    }

    /// Overwrites every secret at the start of `bytes` that later bytes cannot extend, and returns
    /// the length of that start. `on_match` receives the name and the range of each secret.
    fn mask_settled(
        &self,
        bytes: &mut [u8],
        is_end: bool,
        mut on_match: impl FnMut(&str, std::ops::Range<usize>),
    ) -> usize {
        for pattern in &self.patterns {
            overwrite_matches(bytes, &pattern.bytes, &pattern.name, &mut on_match);
        }
        let settled = if is_end { bytes.len() } else { self.settled_len(bytes) };
        if self.masks_formats {
            formats::mask_formats(&mut bytes[..settled], &mut on_match);
        }
        settled
    }

    pub fn mask_text(&self, text: &JsString) -> JsString {
        let mut units = text.units().to_vec();
        for pattern in &self.patterns {
            overwrite_matches(&mut units, &pattern.units, &pattern.name, &mut |_, _| ());
        }
        if self.masks_formats {
            let mut bytes = one_byte_per_unit(&units);
            formats::mask_formats(&mut bytes, &mut |name, range| write_filler(&mut units[range], name));
        }
        JsString::from_utf16(units)
    }

    /// Masks consecutive parts of one text, so that a secret can have parts in several of them.
    /// Each part keeps its length. `separator` stood between the parts in the original text.
    pub fn mask_parts(&self, parts: &[JsString], separator: &str) -> Vec<JsString> {
        let masked = self.mask_text(&JsString::join(parts, separator));
        let separator_len = separator.encode_utf16().count();
        let mut start = 0;
        parts
            .iter()
            .map(|part| {
                let end = start + part.len();
                let masked_part = JsString::from_utf16(masked.units()[start..end].to_vec());
                start = end + separator_len;
                masked_part
            })
            .collect()
    }

    /// Whether more text after `text` can complete or extend a secret at its end.
    pub fn can_continue(&self, text: &JsString) -> bool {
        let bytes = one_byte_per_unit(text.units());
        self.settled_len(&bytes) < bytes.len()
    }

    /// Masks every string value inside `value`. Object keys are not changed. Consecutive strings of
    /// an array are masked together, because tools save the lines of one text in this way.
    pub fn mask_json(&self, value: &mut JsValue) {
        match value {
            JsValue::String(text) => *text = self.mask_text(text),
            JsValue::Array(items) => {
                for run in items.chunk_by_mut(|left, right| left.is_string() && right.is_string()) {
                    self.mask_array_run(run);
                }
            }
            JsValue::Object(fields) => fields.values_mut().for_each(|field| self.mask_json(field)),
            _ => {}
        }
    }

    /// `run` holds only strings, or one other value.
    fn mask_array_run(&self, run: &mut [JsValue]) {
        let lines: Vec<JsString> = run.iter().filter_map(|item| item.as_string().cloned()).collect();
        if lines.is_empty() {
            run.iter_mut().for_each(|item| self.mask_json(item));
            return;
        }
        for (item, line) in run.iter_mut().zip(self.mask_parts(&lines, "\n")) {
            *item = JsValue::String(line);
        }
    }

    /// Finds every value in the file and calls `on_match` with its variable name. With `overwrite`
    /// it also replaces the values in place; other bytes do not move, so appends can continue.
    pub fn scan_file(&self, path: &Path, overwrite: bool, mut on_match: impl FnMut(&str)) -> io::Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let mut file = File::options().read(true).write(overwrite).open(path)?;
        let mut window = Vec::new();
        let mut window_start = 0_u64;
        loop {
            file.seek(SeekFrom::Start(window_start + window.len() as u64))?;
            let read = (&mut file).take(FILE_CHUNK_BYTES as u64).read_to_end(&mut window)?;
            let is_end = read == 0;
            let mut matches = Vec::new();
            let settled = self.mask_settled(&mut window, is_end, |name, range| {
                on_match(name);
                matches.push(range);
            });
            for range in matches.into_iter().filter(|_| overwrite) {
                file.seek(SeekFrom::Start(window_start + range.start as u64))?;
                file.write_all(&window[range])?;
            }
            if is_end {
                return Ok(());
            }
            // Masked values in the part that stays cannot match again.
            window.drain(..settled);
            window_start += settled as u64;
        }
    }

    fn settled_len(&self, bytes: &[u8]) -> usize {
        let before_value = bytes.len() - self.possible_start_len(bytes);
        if self.masks_formats {
            before_value.min(formats::settled_len(bytes))
        } else {
            before_value
        }
    }

    /// Length of the longest end of `bytes` that can be the start of a value.
    fn possible_start_len(&self, bytes: &[u8]) -> usize {
        self.patterns
            .iter()
            .filter_map(|pattern| {
                let longest = bytes.len().min(pattern.bytes.len() - 1);
                (1..=longest)
                    .rev()
                    .find(|&length| bytes.ends_with(&pattern.bytes[..length]))
            })
            .max()
            .unwrap_or(0)
    }
}

/// Masks a byte stream. It keeps back an end that can be the start of a secret until the next chunk.
#[derive(Default)]
pub struct SecretStreamFilter {
    filter: SecretFilter,
    pending: Vec<u8>,
}

impl SecretStreamFilter {
    pub fn new(filter: SecretFilter) -> Self {
        Self {
            filter,
            pending: Vec::new(),
        }
    }

    /// Returns the masked bytes that are safe to publish.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.push_counting(chunk, |_| ())
    }

    /// Like [`Self::push`]; calls `on_match` with the variable name of each replaced value.
    pub fn push_counting(&mut self, chunk: &[u8], mut on_match: impl FnMut(&str)) -> Vec<u8> {
        let mut ready = std::mem::take(&mut self.pending);
        ready.extend_from_slice(chunk);
        let settled = self.filter.mask_settled(&mut ready, false, |name, _| on_match(name));
        self.pending = ready.split_off(settled);
        ready
    }

    /// Returns the masked bytes kept back at the end of the stream.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut rest = std::mem::take(&mut self.pending);
        self.filter.mask_settled(&mut rest, true, |_, _| ());
        rest
    }
}

/// Values never appear in debug output.
impl std::fmt::Debug for SecretStreamFilter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SecretStreamFilter").finish_non_exhaustive()
    }
}

/// Keeps the offsets equal. All formats are ASCII, so other characters need no exact byte.
fn one_byte_per_unit(units: &[u16]) -> Vec<u8> {
    units
        .iter()
        .map(|unit| u8::try_from(*unit).unwrap_or(u8::MAX))
        .collect()
}

fn is_secret_name(name: &str) -> bool {
    let last_part = name.rsplit('_').next().unwrap_or(name);
    SECRET_NAME_PARTS
        .iter()
        .any(|part| last_part.eq_ignore_ascii_case(part))
}

fn is_replaceable_value(value: &str) -> bool {
    value.len() >= MIN_VALUE_BYTES && !Path::new(value).exists()
}

/// The value itself and, when they differ, its spelling in a JSON string and in JSON inside JSON.
fn spellings(value: &str) -> impl Iterator<Item = String> + use<> {
    let in_json = escape_for_json(value);
    let in_nested_json = escape_for_json(&in_json);
    let mut spellings = vec![value.to_owned(), in_json, in_nested_json];
    spellings.dedup();
    spellings.into_iter()
}

fn escape_for_json(text: &str) -> String {
    let quoted = serde_json::Value::from(text).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

fn pattern(name: &str, spelling: &str) -> Pattern {
    Pattern {
        name: name.to_owned(),
        bytes: spelling.as_bytes().to_vec(),
        units: spelling.encode_utf16().collect(),
    }
}

fn overwrite_matches<T: Copy + PartialEq + From<u8>>(
    data: &mut [T],
    value: &[T],
    name: &str,
    on_match: &mut impl FnMut(&str, std::ops::Range<usize>),
) {
    let mut from = 0;
    while let Some(start) = find(&data[from..], value).map(|offset| from + offset) {
        let range = start..start + value.len();
        write_filler(&mut data[range.clone()], name);
        from = range.end;
        on_match(name, range);
    }
}

fn find<T: Copy + PartialEq>(data: &[T], value: &[T]) -> Option<usize> {
    let mut from = 0;
    loop {
        let candidate = from + data[from..].iter().position(|unit| *unit == value[0])?;
        if data[candidate..].starts_with(value) {
            return Some(candidate);
        }
        from = candidate + 1;
    }
}

/// `[secret:NAME]`, cut or extended with `*` to the length of the value.
fn write_filler<T: From<u8>>(target: &mut [T], name: &str) {
    let label = format!("[secret:{name}]");
    let filler = label.bytes().chain(std::iter::repeat(b'*'));
    for (unit, byte) in target.iter_mut().zip(filler) {
        *unit = T::from(byte);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALUE: &str = "tok-3f9a1c7e5b2d4068-example";

    fn filter(variables: &[(&str, &str)]) -> SecretFilter {
        SecretFilter::from_variables(
            variables
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        )
    }

    fn masked(filter: &SecretFilter, text: &str) -> String {
        filter.mask_text(&text.into()).to_utf8_lossy()
    }

    #[test]
    fn replaces_a_secret_with_filler_of_the_same_length() {
        let filter = filter(&[("JIRA_API_TOKEN", VALUE)]);
        let text = format!("A={VALUE}\nB={VALUE}");
        let result = masked(&filter, &text);
        assert_eq!(result, "A=[secret:JIRA_API_TOKEN]*****\nB=[secret:JIRA_API_TOKEN]*****");
        assert_eq!(result.len(), text.len());
    }

    #[test]
    fn keeps_ordinary_variables_short_values_and_existing_paths() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();
        let filter = filter(&[
            ("HOME_DIRECTORY", VALUE),
            ("KEYBOARD", VALUE),
            ("DB_PASSWORD", "postgre"),
            ("SIGNING_KEY", path),
        ]);
        assert!(filter.is_empty());
    }

    #[test]
    fn a_longer_secret_wins_over_one_that_it_contains() {
        let longer = format!("{VALUE}-with-suffix");
        let filter = filter(&[("SHORT_KEY", VALUE), ("LONG_KEY", &longer)]);
        assert_eq!(masked(&filter, &longer), format!("[secret:LONG_KEY]{}", "*".repeat(23)));
    }

    #[test]
    fn finds_values_with_json_escapes_in_plain_and_nested_json() {
        let value = "pa\"ss\\word-123456";
        let filter = filter(&[("DB_PASSWORD", value)]);
        let json = serde_json::json!({"output": value}).to_string();
        for text in [
            value.to_owned(),
            json.clone(),
            serde_json::json!({ "line": json }).to_string(),
        ] {
            let mut bytes = text.clone().into_bytes();
            let mut names = Vec::new();
            filter.mask_settled(&mut bytes, true, |name, _| names.push(name.to_owned()));
            assert_eq!(names, ["DB_PASSWORD"], "{text}");
            assert_eq!(bytes.len(), text.len());
            assert!(!String::from_utf8(bytes).unwrap().contains("word-123456"));
        }
    }

    #[test]
    fn a_file_scan_finds_values_across_chunks_and_overwrites_only_on_request() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut original = vec![b'x'; FILE_CHUNK_BYTES - 5];
        original.extend_from_slice(format!("{VALUE} and {VALUE}\n").as_bytes());
        std::fs::write(file.path(), &original).unwrap();
        let filter = filter(&[("API_KEY", VALUE)]);
        let count = |overwrite| {
            let mut found = 0;
            filter
                .scan_file(file.path(), overwrite, |name| {
                    assert_eq!(name, "API_KEY");
                    found += 1;
                })
                .unwrap();
            found
        };
        assert_eq!(count(false), 2);
        assert_eq!(std::fs::read(file.path()).unwrap(), original);
        assert_eq!(count(true), 2);
        assert_eq!(count(false), 0);
        let cleaned = std::fs::read(file.path()).unwrap();
        assert_eq!(cleaned.len(), original.len());
        assert!(cleaned.ends_with(b"[secret:API_KEY]************ and [secret:API_KEY]************\n"));
    }

    #[test]
    fn a_stream_masks_a_value_split_at_any_position() {
        let text = format!("before {VALUE} after to");
        for split in 0..=text.len() {
            let mut stream = SecretStreamFilter::new(filter(&[("API_KEY", VALUE)]));
            let first = stream.push(&text.as_bytes()[..split]);
            assert!(!String::from_utf8_lossy(&first).contains("tok-3"), "split {split}");
            let output = [first, stream.push(&text.as_bytes()[split..]), stream.finish()].concat();
            assert_eq!(
                String::from_utf8(output).unwrap(),
                "before [secret:API_KEY]************ after to"
            );
        }
    }

    const RANDOM: &str = "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7";

    fn format_filter() -> SecretFilter {
        SecretFilter {
            masks_formats: true,
            ..SecretFilter::default()
        }
    }

    /// One dummy secret of each format, as a line of a file.
    fn dummy_secret_lines() -> Vec<String> {
        let private_key = format!("{RANDOM}{RANDOM}\n{RANDOM}\n");
        vec![
            format!("a sk-{RANDOM} b"),
            format!("a sk-ant-api03-{RANDOM} b"),
            format!("a sk-or-v1-{RANDOM} b"),
            format!("a ghp_{RANDOM} b"),
            format!("a gho_{RANDOM} b"),
            format!("a ghs_{RANDOM} b"),
            format!("a github_pat_{RANDOM}_{RANDOM} b"),
            format!("a xoxb-1234-{RANDOM} b"),
            format!("a AIza{} b", &RANDOM[..35]),
            format!("a AKIA{} b", &RANDOM.to_uppercase()[..16]),
            format!("a glpat-{RANDOM} b"),
            format!(
                "a https://hooks.slack.com/services/T0{}/B0{}/{RANDOM} b",
                &RANDOM[..8],
                &RANDOM[..8]
            ),
            format!("-----BEGIN PRIVATE KEY-----\n{private_key}-----END PRIVATE KEY-----"),
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES,0\n\n{private_key}-----END RSA PRIVATE KEY-----"
            ),
            format!("CLIENT_SECRET={RANDOM}"),
            format!("password: '{RANDOM}'"),
            format!("{{\"api_key\": \"{RANDOM}\"}}"),
        ]
    }

    /// The first characters of the random part; a mask must not leave any of them.
    fn shows_secret(text: &str) -> bool {
        text.to_uppercase().contains(&RANDOM.to_uppercase()[..8])
    }

    #[test]
    fn masks_each_secret_format_in_plain_and_nested_json_text() {
        for line in dummy_secret_lines() {
            let text = format!("é\u{1F511}\n{line}\nend \u{1b}[1;32m{line}");
            let json = serde_json::json!({ "text": text }).to_string();
            let nested = serde_json::json!({ "line": json }).to_string();
            for text in [text, json, nested] {
                let masked = masked(&format_filter(), &text);
                assert!(!shows_secret(&masked), "{masked}");
                assert_eq!(masked.matches("[secret:").count(), 2, "{masked}");
                assert_eq!(masked.len(), text.len());
            }
        }
    }

    #[test]
    fn masks_a_private_key_that_json_holds_as_an_array_of_lines() {
        let mut value = pi_js_compat::js_json!({"console": [
            "before", "-----BEGIN PRIVATE KEY-----", format!("{RANDOM}{RANDOM}"), RANDOM, "-----END PRIVATE KEY-----",
            "", 7, {"lines": [format!("sk-{RANDOM}")]}, "after"
        ]});
        format_filter().mask_json(&mut value);
        let console = &value["console"];
        assert!(
            !shows_secret(&pi_js_compat::js_json::stringify_lossless(&value)),
            "{value:?}"
        );
        assert_eq!(console[2].as_string().unwrap().len(), RANDOM.len() * 2);
        assert_eq!(console[3].as_string().unwrap().len(), RANDOM.len());
        assert_eq!(console[1], JsValue::String("-----BEGIN PRIVATE KEY-----".into()));
        assert_eq!(console[4], JsValue::String("-----END PRIVATE KEY-----".into()));
        assert_eq!(console[8], JsValue::String("after".into()));
    }

    #[test]
    fn names_the_format_or_the_assigned_variable() {
        assert_eq!(
            masked(&format_filter(), &format!("sk-{RANDOM} MY_TOKEN=\"{RANDOM}\"")),
            format!(
                "[secret:SK_API_KEY]{} MY_TOKEN=\"[secret:MY_TOKEN]{}\"",
                "*".repeat(20),
                "*".repeat(19)
            )
        );
    }

    #[test]
    fn keeps_source_code_short_dummies_and_ordinary_text() {
        for text in [
            "sk-test-key ghp_example xoxb-test AIzaDummy glpat-dummy AKIA",
            "class=\"sk-folding-cube-animation-container-2x sk-loading-spinner-large\"",
            "task-aB3dE5fG7hJ9kL2mN4pQ6rS8tU1v",
            "let api_key = std::env::var(\"OPENAI_API_KEY\");",
            "const EC_KEY = NID_X9_62_id_ecPublicKey_long;",
            "API_KEY=dummy-value-for-the-test password: correct-horse-battery-staple",
            "session_key: 01a28a75-50a2-7982-a9f3-b64623353831",
            "checksum = \"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08\"",
            "if text.contains(\"-----BEGIN PRIVATE KEY-----\") { return Err(1234567890123456789); }",
            "The line -----BEGIN PRIVATE KEY----- starts a key and more words follow after it",
        ] {
            assert_eq!(masked(&format_filter(), text), text);
        }
    }

    #[test]
    fn a_stream_masks_each_format_split_at_any_position() {
        for line in dummy_secret_lines() {
            let text = format!("first\n{line}\nlast");
            for split in 0..=text.len() {
                let mut stream = SecretStreamFilter::new(format_filter());
                let output = [
                    stream.push(&text.as_bytes()[..split]),
                    stream.push(&text.as_bytes()[split..]),
                    stream.finish(),
                ]
                .concat();
                let output = String::from_utf8(output).unwrap();
                assert!(!shows_secret(&output), "split {split}: {output}");
                assert_eq!(output.matches("[secret:").count(), 1, "split {split}: {output}");
                assert_eq!(output.len(), text.len());
            }
        }
    }

    #[test]
    fn a_stream_shows_ordinary_text_without_a_wait_for_the_end_of_the_line() {
        for text in ["ab", "....", "Compiling 3/14", "xxxxxxxx", "a line\n"] {
            let mut stream = SecretStreamFilter::new(format_filter());
            assert_eq!(stream.push(text.as_bytes()), text.as_bytes());
        }
    }

    #[test]
    fn a_stream_masks_secrets_that_arrive_in_small_chunks() {
        let text = dummy_secret_lines().join("\n");
        for chunk_size in [1, 7, 100] {
            let mut stream = SecretStreamFilter::new(format_filter());
            let mut output: Vec<u8> = text
                .as_bytes()
                .chunks(chunk_size)
                .flat_map(|chunk| stream.push(chunk))
                .collect();
            output.extend(stream.finish());
            let output = String::from_utf8(output).unwrap();
            assert!(!shows_secret(&output), "chunk size {chunk_size}: {output}");
            assert_eq!(output.len(), text.len());
        }
    }

    #[test]
    fn a_file_scan_masks_a_private_key_across_chunks() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let key = format!("-----BEGIN PRIVATE KEY-----\n{RANDOM}\n{RANDOM}\n-----END PRIVATE KEY-----\n");
        let text = format!("{}\n{key}", "x".repeat(FILE_CHUNK_BYTES - 50));
        std::fs::write(file.path(), &text).unwrap();
        let mut names = Vec::new();
        format_filter()
            .scan_file(file.path(), true, |name| names.push(name.to_owned()))
            .unwrap();
        assert_eq!(names, ["PRIVATE_KEY"]);
        let cleaned = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(cleaned.len(), text.len());
        assert!(!shows_secret(&cleaned));
    }

    /// Run with `--ignored --nocapture` in a release build to see the speed.
    #[test]
    #[ignore = "measurement"]
    fn measures_the_speed_on_source_text() {
        let source = include_str!("secret_filter.rs").repeat(2_000);
        let text = JsString::from(source.as_str());
        let started = std::time::Instant::now();
        format_filter().mask_text(&text);
        println!("text: {} MB in {:?}", source.len() / 1_000_000, started.elapsed());
        let started = std::time::Instant::now();
        let mut stream = SecretStreamFilter::new(format_filter());
        for chunk in source.as_bytes().chunks(8_192) {
            stream.push(chunk);
        }
        println!("stream: {} MB in {:?}", source.len() / 1_000_000, started.elapsed());
    }
}
