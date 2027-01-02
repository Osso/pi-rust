//! `JsString`: UTF-16 string identity, Node UTF-8 encoding and SQLite text binding.

use std::sync::Arc;

use super::*;

/// A JavaScript string: identity and ordering are UTF-16 code-unit based.
/// Clones share one buffer, because a session and each of its requests hold the same long texts;
/// a change to a shared text copies it first.
/// Numeric inputs require explicit UTF-16 construction, never an implicit code-unit conversion.
/// ```compile_fail
/// use pi_js_compat::js_json::JsString;
/// let _: JsString = 1234u16.into();
/// ```
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct JsString(Arc<Vec<u16>>);

impl JsString {
    pub fn from_utf16(units: Vec<u16>) -> Self {
        Self(Arc::new(units))
    }

    fn units_mut(&mut self) -> &mut Vec<u16> {
        Arc::make_mut(&mut self.0)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// JavaScript string length, measured in UTF-16 code units.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn push_str(&mut self, text: impl Into<Self>) {
        let text = text.into();
        match Arc::get_mut(&mut self.0) {
            Some(units) => units.extend_from_slice(text.units()),
            // `make_mut` would copy without room for `text`, then copy again into a buffer of twice the size.
            None => *self = Self::from_utf16([self.units(), text.units()].concat()),
        }
    }

    pub fn push_unit(&mut self, unit: u16) {
        self.units_mut().push(unit);
    }

    pub fn find(&self, text: impl Into<Self>) -> Option<usize> {
        self.find_from(text, 0)
    }

    pub fn find_from(&self, text: impl Into<Self>, start: usize) -> Option<usize> {
        let start = start.min(self.len());
        find_unit_sequence(&self.0[start..], text.into().units()).map(|offset| start + offset)
    }

    pub fn contains(&self, text: impl Into<Self>) -> bool {
        self.find(text).is_some()
    }

    /// JavaScript `slice` with nonnegative unit offsets.
    pub fn slice(&self, start: usize, end: usize) -> Self {
        let start = start.min(self.len());
        let end = end.min(self.len()).max(start);
        Self::from_utf16(self.0[start..end].to_vec())
    }

    /// Literal global replacement, retaining unmatched units in both operands.
    pub fn replace(&self, pattern: impl Into<Self>, replacement: impl Into<Self>) -> Self {
        let pattern = pattern.into();
        let replacement = replacement.into();
        let mut output = Vec::new();
        if pattern.is_empty() {
            for unit in self.units() {
                output.extend_from_slice(replacement.units());
                output.push(*unit);
            }
            output.extend_from_slice(replacement.units());
            return Self::from_utf16(output);
        }
        let mut start = 0;
        for index in nonempty_match_indices(self.units(), pattern.units()) {
            output.extend_from_slice(&self.0[start..index]);
            output.extend_from_slice(replacement.units());
            start = index + pattern.len();
        }
        output.extend_from_slice(&self.0[start..]);
        Self::from_utf16(output)
    }

    pub fn replace_range(&mut self, range: std::ops::Range<usize>, replacement: impl Into<Self>) {
        self.units_mut()
            .splice(range, replacement.into().units().iter().copied());
    }

    pub fn starts_with(&self, text: impl Into<Self>) -> bool {
        self.0.starts_with(text.into().units())
    }
    pub fn ends_with(&self, text: impl Into<Self>) -> bool {
        self.0.ends_with(text.into().units())
    }

    pub fn strip_prefix(&self, prefix: impl Into<Self>) -> Option<Self> {
        let prefix = prefix.into();
        self.0
            .strip_prefix(prefix.units())
            .map(|tail| Self::from_utf16(tail.to_vec()))
    }

    pub fn strip_suffix(&self, suffix: impl Into<Self>) -> Option<Self> {
        let suffix = suffix.into();
        self.0
            .strip_suffix(suffix.units())
            .map(|head| Self::from_utf16(head.to_vec()))
    }

    pub fn encode_utf16(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.iter().copied()
    }

    /// Splits on a single UTF-16 code unit. Panics for supplementary characters.
    pub fn split(&self, separator: char) -> impl Iterator<Item = Self> + '_ {
        let unit = Self::split_separator_unit(separator);
        self.0
            .split(move |item| *item == unit)
            .map(|part| Self::from_utf16(part.to_vec()))
    }

    /// Splits inclusively on a single UTF-16 code unit. Panics for supplementary characters.
    pub fn split_inclusive(&self, separator: char) -> impl Iterator<Item = Self> + '_ {
        let unit = Self::split_separator_unit(separator);
        self.0
            .split_inclusive(move |item| *item == unit)
            .map(|part| Self::from_utf16(part.to_vec()))
    }

    fn split_separator_unit(separator: char) -> u16 {
        assert_eq!(separator.len_utf16(), 1, "split requires one UTF-16 code unit");
        separator as u16
    }

    pub fn trim_start(&self) -> Self {
        let start = self
            .0
            .iter()
            .position(|unit| !crate::string::is_js_whitespace_unit(*unit))
            .unwrap_or(self.len());
        self.slice(start, self.len())
    }

    pub fn trim_end(&self) -> Self {
        let end = self
            .0
            .iter()
            .rposition(|unit| !crate::string::is_js_whitespace_unit(*unit))
            .map_or(0, |index| index + 1);
        self.slice(0, end)
    }

    pub fn trim(&self) -> Self {
        Self::from_utf16(crate::string::trim_js_units(self.units()).to_vec())
    }

    /// `String.prototype.padEnd(width)`: pads with spaces to `width` UTF-16 units.
    pub fn pad_end(&self, width: usize) -> Self {
        let mut padded = self.clone();
        padded.units_mut().resize(width.max(self.len()), u16::from(b' '));
        padded
    }

    pub fn join(texts: impl IntoIterator<Item = impl Into<Self>>, separator: &str) -> Self {
        let mut texts = texts.into_iter();
        let Some(first) = texts.next() else {
            return Self::default();
        };
        let mut result = first.into();
        for text in texts {
            result.units_mut().extend(separator.encode_utf16());
            result.push_str(text);
        }
        result
    }

    /// JavaScript-style lowercase preserves unmatched UTF-16 units as context boundaries.
    pub fn to_lowercase(&self) -> Self {
        self.map_scalar_runs(str::to_lowercase)
    }

    /// Match this already normalized pattern against each field's lowercase UTF-16 units.
    /// Reuse the prefix table for all fields. Unicode casing can depend on adjacent characters.
    pub fn lowercase_field_matcher(&self) -> impl Fn(&Self) -> bool + '_ {
        let pattern = self.units();
        let prefixes = build_unit_prefix_table(pattern);
        move |field| {
            if pattern.is_empty() {
                return true;
            }
            if field.units().iter().all(|&unit| unit < 128) {
                let lowercase = field
                    .units()
                    .iter()
                    .map(|&unit| u16::from((unit as u8).to_ascii_lowercase()));
                return find_unit_sequence_with_prefixes(lowercase, pattern, &prefixes).is_some();
            }
            let lowercase = field.to_lowercase();
            find_unit_sequence_with_prefixes(lowercase.units().iter().copied(), pattern, &prefixes).is_some()
        }
    }

    /// JavaScript-style uppercase (full case mapping) preserving unmatched UTF-16 units.
    pub fn to_uppercase(&self) -> Self {
        self.map_scalar_runs(str::to_uppercase)
    }

    /// Applies `map` to each run of valid scalars; lone surrogates pass through and split runs.
    fn map_scalar_runs(&self, map: fn(&str) -> String) -> Self {
        let mut output = Self::default();
        let mut chunk = String::new();
        for decoded in char::decode_utf16(self.0.iter().copied()) {
            match decoded {
                Ok(character) => chunk.push(character),
                Err(error) => {
                    output.push_str(map(&chunk));
                    chunk.clear();
                    output.push_unit(error.unpaired_surrogate());
                }
            }
        }
        output.push_str(map(&chunk));
        output
    }

    /// Checked UTF-8 boundary; lone surrogates are rejected.
    pub fn to_utf8(&self) -> Result<String, std::string::FromUtf16Error> {
        ascii_to_utf8(&self.0).map_or_else(|| String::from_utf16(&self.0), Ok)
    }

    /// Explicit Node UTF-8 encoding boundary, replacing lone surrogates with U+FFFD.
    pub fn to_utf8_lossy(&self) -> String {
        encode_node_utf8(self)
    }
}

fn build_unit_prefix_table(pattern: &[u16]) -> Vec<usize> {
    let mut prefixes = vec![0; pattern.len()];
    let mut matched = 0;
    for index in 1..pattern.len() {
        while matched > 0 && pattern[index] != pattern[matched] {
            matched = prefixes[matched - 1];
        }
        if pattern[index] == pattern[matched] {
            matched += 1;
        }
        prefixes[index] = matched;
    }
    prefixes
}

/// Offsets of non-overlapping matches in the original UTF-16 input.
pub(crate) fn nonempty_match_indices<'a>(text: &'a [u16], pattern: &'a [u16]) -> impl Iterator<Item = usize> + 'a {
    assert!(!pattern.is_empty());
    let prefixes = build_unit_prefix_table(pattern);
    let mut start = 0;
    std::iter::from_fn(move || {
        let offset = find_unit_sequence_with_prefixes(text[start..].iter().copied(), pattern, &prefixes)?;
        let index = start + offset;
        start = index + pattern.len();
        Some(index)
    })
}

fn find_unit_sequence(text: &[u16], pattern: &[u16]) -> Option<usize> {
    if pattern.is_empty() {
        return Some(0);
    }
    let prefixes = build_unit_prefix_table(pattern);
    find_unit_sequence_with_prefixes(text.iter().copied(), pattern, &prefixes)
}

fn find_unit_sequence_with_prefixes(
    text: impl Iterator<Item = u16>,
    pattern: &[u16],
    prefixes: &[usize],
) -> Option<usize> {
    let mut matched = 0;
    for (index, unit) in text.enumerate() {
        while matched > 0 && unit != pattern[matched] {
            matched = prefixes[matched - 1];
        }
        if unit == pattern[matched] {
            matched += 1;
        }
        if matched == pattern.len() {
            return Some(index + 1 - matched);
        }
    }
    None
}

/// Lossless JSON serde uses serde_json's raw-fragment protocol. Deserialize from JSON
/// text/bytes, not from `serde_json::Value` or serde's buffered untagged-enum content.
/// Other serde formats are unsupported: their string model cannot represent lone surrogates.
impl serde::Serialize for JsString {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut output = String::new();
        write_string(&mut output, self);
        serialize_fragment(output, serializer)
    }
}

impl<'de> serde::Deserialize<'de> for JsString {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match JsValue::deserialize(deserializer)?.into_parts() {
            JsValueParts::String(text) => Ok(text),
            _ => Err(serde::de::Error::custom("expected a JSON string")),
        }
    }
}

impl std::hash::Hash for JsString {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self.to_utf8() {
            Ok(text) => text.hash(state),
            Err(_) => self.0.hash(state),
        }
    }
}

// Exact UTF-8 key lookup in a UTF-16 object, without allocating a temporary key.
impl indexmap::Equivalent<JsString> for str {
    fn equivalent(&self, key: &JsString) -> bool {
        key == self
    }
}
impl indexmap::Equivalent<JsString> for String {
    fn equivalent(&self, key: &JsString) -> bool {
        key == self
    }
}

impl<T: Into<JsString>> std::ops::Add<T> for JsString {
    type Output = JsString;
    fn add(mut self, tail: T) -> JsString {
        self.push_str(tail);
        self
    }
}

impl PartialEq<str> for JsString {
    fn eq(&self, other: &str) -> bool {
        self.0.iter().copied().eq(other.encode_utf16())
    }
}
impl PartialEq<&str> for JsString {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}
impl PartialEq<String> for JsString {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

impl From<&JsString> for JsString {
    fn from(text: &JsString) -> Self {
        text.clone()
    }
}

impl From<String> for JsString {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&String> for JsString {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<char> for JsString {
    fn from(character: char) -> Self {
        Self::from(character.to_string())
    }
}

impl From<&str> for JsString {
    fn from(text: &str) -> Self {
        // Reserved up front and widened as a block for ASCII: most texts are ASCII, and `encode_utf16`
        // alone grows the buffer several times.
        let mut units = Vec::with_capacity(text.len());
        if text.is_ascii() {
            units.extend(text.bytes().map(u16::from));
        } else {
            units.extend(text.encode_utf16());
        }
        Self::from_utf16(units)
    }
}

/// Length of the prefix before the first `special` unit, tested in blocks that the compiler vectorizes.
pub(super) fn prefix_before(units: &[u16], special: impl Fn(u16) -> bool) -> usize {
    let (blocks, _) = units.as_chunks::<16>();
    let whole = 16
        * blocks
            .iter()
            .take_while(|block| !block.iter().fold(false, |found, unit| found | special(*unit)))
            .count();
    let rest = &units[whole..];
    whole + rest.iter().position(|unit| special(*unit)).unwrap_or(rest.len())
}

/// Narrows the units as a block if all are ASCII.
fn ascii_to_utf8(units: &[u16]) -> Option<String> {
    if units.iter().fold(0, |seen, unit| seen | unit) > 0x7f {
        return None;
    }
    String::from_utf8(units.iter().map(|unit| *unit as u8).collect()).ok()
}

/// Node encodes a JS string to a UTF-8 stream, path, argument or environment
/// value by replacing unmatched surrogate units with U+FFFD. Use only at that
/// external boundary; JSON serialization must use the lossless writer instead.
pub fn encode_node_utf8(text: &JsString) -> String {
    ascii_to_utf8(text.units()).unwrap_or_else(|| String::from_utf16_lossy(text.units()))
}

/// Encode enough trailing UTF-16 units to inspect the final `max_bytes` of Node's UTF-8 output.
/// Each unit contributes at least one byte on average, including the two units of a surrogate pair.
/// The extra unit keeps a split pair's leading replacement outside the byte window.
pub fn encode_node_utf8_tail_window(units: &[u16], max_bytes: usize) -> String {
    let start = units.len().saturating_sub(max_bytes.saturating_add(1));
    String::from_utf16_lossy(&units[start..])
}

/// Counts Node UTF-8 bytes without allocating, including replacements for lone surrogates.
pub fn node_utf8_len(units: &[u16]) -> usize {
    char::decode_utf16(units.iter().copied())
        .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
        .sum()
}

/// `node:sqlite` binds a JavaScript string as UTF-8 TEXT, replacing unpaired surrogates with U+FFFD.
#[cfg(feature = "rusqlite")]
impl rusqlite::ToSql for JsString {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(rusqlite::types::ToSqlOutput::from(encode_node_utf8(self)))
    }
}

/// `node:sqlite` reads TEXT through V8's UTF-8 decoder, replacing invalid sequences with U+FFFD.
#[cfg(feature = "rusqlite")]
impl rusqlite::types::FromSql for JsString {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        match value {
            rusqlite::types::ValueRef::Text(bytes) => Ok(JsString::from(String::from_utf8_lossy(bytes).as_ref())),
            _ => Err(rusqlite::types::FromSqlError::InvalidType),
        }
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::JsString;
    use crate::js_json::{JsValue, parse_lossless, stringify_lossless};

    /// Each special text at each place around the block borders of the fast paths.
    #[test]
    fn block_conversion_equals_conversion_by_character() {
        for special in ["", "é", "😀", "\"", "\\", "\n", "\u{1}", "\u{7f}", "\"\\\n"] {
            for before in [0, 1, 15, 16, 17, 255, 256, 257] {
                for after in [0, 1, 16, 300] {
                    let text = "a".repeat(before) + special + &"b".repeat(after);
                    let js = JsString::from(text.as_str());
                    assert_eq!(js.units(), text.encode_utf16().collect::<Vec<_>>());
                    assert_eq!(js.to_utf8_lossy(), text);
                    assert_eq!(js.to_utf8().unwrap(), text);
                    let json = stringify_lossless(&JsValue::String(js.clone()));
                    assert_eq!(json, serde_json::to_string(&text).unwrap());
                    assert_eq!(parse_lossless(json.as_str()).unwrap(), JsValue::String(js));
                }
            }
        }
    }

    #[test]
    fn an_unpaired_surrogate_after_plain_text_is_replaced_or_escaped() {
        let mut units: Vec<u16> = "a".repeat(20).encode_utf16().collect();
        units.push(0xd800);
        let text = JsString::from_utf16(units);
        assert_eq!(text.to_utf8_lossy(), "a".repeat(20) + "\u{fffd}");
        assert!(text.to_utf8().is_err());
        let json = stringify_lossless(&JsValue::String(text));
        assert_eq!(json, format!("\"{}\\ud800\"", "a".repeat(20)));
    }
}

#[cfg(test)]
mod join_tests {
    use super::JsString;

    #[test]
    fn clones_share_their_text_until_one_changes() {
        let original = JsString::from("prompt");
        let mut changed = original.clone();
        assert_eq!(original.units().as_ptr(), changed.units().as_ptr());
        changed.push_str("!");
        assert_eq!(changed.0.capacity(), 7);
        assert_eq!((original, changed), ("prompt".into(), "prompt!".into()));
    }

    #[test]
    fn join_empty_and_sole_item() {
        assert!(JsString::join(std::iter::empty::<JsString>(), "🚀").is_empty());
        let sole = JsString::from_utf16(vec![0xd800, 0x0061, 0xdc00]);
        assert_eq!(JsString::join([sole], "🚀").units(), &[0xd800, 0x0061, 0xdc00]);
    }

    #[test]
    fn join_preserves_raw_units_and_empty_items() {
        let high = JsString::from_utf16(vec![0xd800]);
        let low = JsString::from_utf16(vec![0xdc00]);
        assert_eq!(
            JsString::join([high.clone(), JsString::default(), low.clone()], "").units(),
            &[0xd800, 0xdc00]
        );
        assert_eq!(
            JsString::join([JsString::default(), high, low, JsString::default()], "🚀").units(),
            &[0xd83d, 0xde80, 0xd800, 0xd83d, 0xde80, 0xdc00, 0xd83d, 0xde80]
        );
    }
}

#[cfg(all(test, feature = "rusqlite"))]
mod sqlite_tests {
    use super::JsString;

    #[test]
    fn binds_text_like_node_sqlite() {
        let db = rusqlite::Connection::open_in_memory().expect("database");
        let text = JsString::from_utf16(vec![0x61, 0xd800, 0xd83d, 0xde00]);
        let stored: String = db.query_row("SELECT ?", [&text], |row| row.get(0)).expect("bound text");
        assert_eq!(stored, "a\u{fffd}\u{1f600}");
    }

    #[test]
    fn reads_text_like_node_sqlite() {
        let db = rusqlite::Connection::open_in_memory().expect("database");
        let read: JsString = db
            .query_row("SELECT CAST(x'61ff62' AS TEXT)", [], |row| row.get(0))
            .expect("read text");
        assert_eq!(read, "a\u{fffd}b");
        let integer = db.query_row("SELECT 1", [], |row| row.get::<_, JsString>(0));
        assert!(matches!(integer, Err(rusqlite::Error::InvalidColumnType(..))));
    }
}
