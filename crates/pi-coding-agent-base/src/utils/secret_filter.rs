//! Replaces the values of secret environment variables with filler of the same length.
//!
//! The length stays the same so that a value can be overwritten in a file that another process
//! appends to, and so that saved offsets into that file stay valid.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use pi_js_compat::js_json::{JsString, JsValue};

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
}

impl SecretFilter {
    /// The secrets in this process's environment and in the host's values file.
    pub fn from_host() -> Self {
        Self::from_variables(pi_js_compat::process_env::vars().into_iter().chain(read_host_values()))
    }

    /// Selects the variables whose name marks a secret and whose value can be replaced safely.
    pub fn from_variables(variables: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut patterns: Vec<Pattern> = variables
            .into_iter()
            .filter(|(name, value)| is_secret_name(name) && is_replaceable_value(value))
            .flat_map(|(name, value)| spellings(&value).map(move |spelling| pattern(&name, &spelling)))
            .collect();
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.bytes.len()));
        Self { patterns }
    }

    pub fn has_name(&self, name: &str) -> bool {
        self.patterns.iter().any(|pattern| pattern.name == name)
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Overwrites every value in `bytes`; `on_match` receives the variable name and the range.
    pub fn mask_bytes(&self, bytes: &mut [u8], mut on_match: impl FnMut(&str, std::ops::Range<usize>)) {
        for pattern in &self.patterns {
            overwrite_matches(bytes, &pattern.bytes, &pattern.name, &mut on_match);
        }
    }

    pub fn mask_text(&self, text: &JsString) -> JsString {
        let mut units = text.units().to_vec();
        for pattern in &self.patterns {
            overwrite_matches(&mut units, &pattern.units, &pattern.name, &mut |_, _| ());
        }
        JsString::from_utf16(units)
    }

    /// Masks every string value inside `value`. Object keys are not changed.
    pub fn mask_json(&self, value: &mut JsValue) {
        match value {
            JsValue::String(text) => *text = self.mask_text(text),
            JsValue::Array(items) => items.iter_mut().for_each(|item| self.mask_json(item)),
            JsValue::Object(fields) => fields.values_mut().for_each(|field| self.mask_json(field)),
            _ => {}
        }
    }

    /// Finds every value in the file and calls `on_match` with its variable name. With `overwrite`
    /// it also replaces the values in place; other bytes do not move, so appends can continue.
    pub fn scan_file(&self, path: &Path, overwrite: bool, mut on_match: impl FnMut(&str)) -> io::Result<()> {
        let Some(longest) = self.patterns.first().map(|pattern| pattern.bytes.len()) else {
            return Ok(());
        };
        let mut file = File::options().read(true).write(overwrite).open(path)?;
        let mut window = Vec::new();
        let mut window_start = 0_u64;
        loop {
            file.seek(SeekFrom::Start(window_start + window.len() as u64))?;
            let read = (&mut file).take(FILE_CHUNK_BYTES as u64).read_to_end(&mut window)?;
            if read == 0 {
                return Ok(());
            }
            let mut matches = Vec::new();
            self.mask_bytes(&mut window, |name, range| {
                on_match(name);
                matches.push(range);
            });
            for range in matches.into_iter().filter(|_| overwrite) {
                file.seek(SeekFrom::Start(window_start + range.start as u64))?;
                file.write_all(&window[range])?;
            }
            // Keep an end that can hold the start of a value; masked bytes in it cannot match again.
            let finished = window.len().saturating_sub(longest - 1);
            window.drain(..finished);
            window_start += finished as u64;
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

/// Masks a byte stream. It keeps back an end that can be the start of a value until the next chunk.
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
        self.filter.mask_bytes(&mut ready, |name, _| on_match(name));
        self.pending = ready.split_off(ready.len() - self.filter.possible_start_len(&ready));
        ready
    }

    /// Returns the bytes kept back at the end of the stream.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

/// Values never appear in debug output.
impl std::fmt::Debug for SecretStreamFilter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SecretStreamFilter").finish_non_exhaustive()
    }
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
            filter.mask_bytes(&mut bytes, |name, _| names.push(name.to_owned()));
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
}
