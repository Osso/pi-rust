//! JavaScript `JSON.parse` / `JSON.stringify` semantics for files shared with the TypeScript runtime.
//!
//! Persistent JSON files (auth, trust, settings, model stores) must be byte-identical between the
//! TypeScript and Rust runtimes, and their read errors embed V8's `JSON.parse` messages. This module
//! reproduces both: V8 error messages with UTF-16 positions, JavaScript number formatting, and the
//! JavaScript object key order (array-index keys first, ascending; then insertion order).

use serde::Deserialize;
use std::fmt;

use crate::number::{js_number_to_string, js_number_value};
use indexmap::IndexMap;

mod value_deserializer;
use serde_json::{Map, Value};

/// A JavaScript string: identity and ordering are UTF-16 code-unit based.
/// Numeric inputs require explicit UTF-16 construction, never an implicit code-unit conversion.
/// ```compile_fail
/// use pi_js_compat::js_json::JsString;
/// let _: JsString = 1234u16.into();
/// ```
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct JsString(Vec<u16>);

impl JsString {
    pub fn from_utf16(units: Vec<u16>) -> Self {
        Self(units)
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
        self.0.extend(text.into().0);
    }

    pub fn push_unit(&mut self, unit: u16) {
        self.0.push(unit);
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
        Self(self.0[start..end].to_vec())
    }

    /// Literal global replacement, retaining unmatched units in both operands.
    pub fn replace(&self, pattern: impl Into<Self>, replacement: impl Into<Self>) -> Self {
        let pattern = pattern.into();
        let replacement = replacement.into();
        let mut output = Vec::new();
        if pattern.is_empty() {
            for unit in &self.0 {
                output.extend_from_slice(replacement.units());
                output.push(*unit);
            }
            output.extend_from_slice(replacement.units());
            return Self(output);
        }
        let mut start = 0;
        for index in nonempty_match_indices(self.units(), pattern.units()) {
            output.extend_from_slice(&self.0[start..index]);
            output.extend_from_slice(replacement.units());
            start = index + pattern.len();
        }
        output.extend_from_slice(&self.0[start..]);
        Self(output)
    }

    pub fn replace_range(&mut self, range: std::ops::Range<usize>, replacement: impl Into<Self>) {
        self.0.splice(range, replacement.into().0);
    }

    pub fn starts_with(&self, text: impl Into<Self>) -> bool {
        self.0.starts_with(text.into().units())
    }
    pub fn ends_with(&self, text: impl Into<Self>) -> bool {
        self.0.ends_with(text.into().units())
    }

    pub fn strip_prefix(&self, prefix: impl Into<Self>) -> Option<Self> {
        let prefix = prefix.into();
        self.0.strip_prefix(prefix.units()).map(|tail| Self(tail.to_vec()))
    }

    pub fn strip_suffix(&self, suffix: impl Into<Self>) -> Option<Self> {
        let suffix = suffix.into();
        self.0.strip_suffix(suffix.units()).map(|head| Self(head.to_vec()))
    }

    pub fn encode_utf16(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.iter().copied()
    }

    /// Splits on a single UTF-16 code unit. Panics for supplementary characters.
    pub fn split(&self, separator: char) -> impl Iterator<Item = Self> + '_ {
        let unit = Self::split_separator_unit(separator);
        self.0.split(move |item| *item == unit).map(|part| Self(part.to_vec()))
    }

    /// Splits inclusively on a single UTF-16 code unit. Panics for supplementary characters.
    pub fn split_inclusive(&self, separator: char) -> impl Iterator<Item = Self> + '_ {
        let unit = Self::split_separator_unit(separator);
        self.0
            .split_inclusive(move |item| *item == unit)
            .map(|part| Self(part.to_vec()))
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
        Self(crate::string::trim_js_units(self.units()).to_vec())
    }

    /// `String.prototype.padEnd(width)`: pads with spaces to `width` UTF-16 units.
    pub fn pad_end(&self, width: usize) -> Self {
        let mut padded = self.clone();
        padded.0.resize(width.max(self.len()), u16::from(b' '));
        padded
    }

    pub fn join(texts: impl IntoIterator<Item = impl Into<Self>>, separator: &str) -> Self {
        let mut texts = texts.into_iter();
        let Some(first) = texts.next() else {
            return Self::default();
        };
        let mut result = first.into();
        for text in texts {
            result.0.extend(separator.encode_utf16());
            result.push_str(text);
        }
        result
    }

    /// JavaScript-style lowercase preserves unmatched UTF-16 units as context boundaries.
    pub fn to_lowercase(&self) -> Self {
        self.map_scalar_runs(str::to_lowercase)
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
        String::from_utf16(&self.0)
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
        let offset = find_unit_sequence_with_prefixes(&text[start..], pattern, &prefixes)?;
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
    find_unit_sequence_with_prefixes(text, pattern, &prefixes)
}

fn find_unit_sequence_with_prefixes(text: &[u16], pattern: &[u16], prefixes: &[usize]) -> Option<usize> {
    let mut matched = 0;
    for (index, unit) in text.iter().enumerate() {
        while matched > 0 && *unit != pattern[matched] {
            matched = prefixes[matched - 1];
        }
        if *unit == pattern[matched] {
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
        Self(text.encode_utf16().collect())
    }
}

/// Node encodes a JS string to a UTF-8 stream, path, argument or environment
/// value by replacing unmatched surrogate units with U+FFFD. Use only at that
/// external boundary; JSON serialization must use the lossless writer instead.
pub fn encode_node_utf8(text: &JsString) -> String {
    String::from_utf16_lossy(text.units())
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

/// Insertion-ordered storage. Use `object_entries_lossless` for JavaScript enumeration order.
pub type JsObject = IndexMap<JsString, JsValue>;

/// JSON values retaining UTF-16 strings/keys and JavaScript binary64 numbers.
/// Non-finite numbers and negative zero survive parsing; JSON serialization maps non-finite to null.
/// Clone, equality, drop, parse and stringify are iterative, so nesting depth is bounded by memory
/// rather than the stack.
#[derive(Debug, Default)]
pub enum JsValue {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(JsString),
    Array(Vec<JsValue>),
    Object(JsObject),
}

impl serde::Serialize for JsValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_fragment(stringify_lossless(self), serializer)
    }
}

fn serialize_fragment<S: serde::Serializer>(json: String, serializer: S) -> Result<S::Ok, S::Error> {
    let raw = serde_json::value::RawValue::from_string(json).map_err(serde::ser::Error::custom)?;
    serde::Serialize::serialize(&raw, serializer)
}

/// Requires a serde_json text/bytes deserializer; see [`JsString`]'s serde contract.
impl<'de> serde::Deserialize<'de> for JsValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;
        impl<'de> serde::de::Visitor<'de> for JsonVisitor {
            type Value = JsValue;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a raw JSON value")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<JsValue, M::Error> {
                let key = map.next_key::<String>()?;
                if key.as_deref() != Some("$serde_json::private::RawValue") {
                    return Err(serde::de::Error::custom("expected raw JSON fragment"));
                }
                let raw = map.next_value::<String>()?;
                parse_lossless(&raw).map_err(serde::de::Error::custom)
            }
            fn visit_enum<A: serde::de::EnumAccess<'de>>(self, access: A) -> Result<JsValue, A::Error> {
                value_deserializer::decode_native_value(access)
            }
            // serde_json::Value has already admitted only Unicode scalar strings.
            // This is an exact conversion of that input, not replacement of raw UTF-16.
            fn visit_newtype_struct<D: serde::Deserializer<'de>>(self, d: D) -> Result<JsValue, D::Error> {
                Value::deserialize(d).map(JsValue::from)
            }
        }
        deserializer.deserialize_newtype_struct("$serde_json::private::RawValue", JsonVisitor)
    }
}

/// Serde adapter for object-only fields. Serializing keys individually cannot
/// carry lone surrogates through serde's map-key interface, so emit the whole
/// object through the shared lossless value serializer.
pub fn serialize_object<S: serde::Serializer>(object: &JsObject, serializer: S) -> Result<S::Ok, S::Error> {
    serialize_fragment(stringify_object_lossless(object), serializer)
}

pub fn deserialize_object<'de, D: serde::Deserializer<'de>>(d: D) -> Result<JsObject, D::Error> {
    match JsValue::deserialize(d)?.into_parts() {
        JsValueParts::Object(object) => Ok(object),
        _ => Err(serde::de::Error::custom("expected a JSON object")),
    }
}

/// Deserialize an optional JSON property without conflating explicit null with omission.
/// Use with `#[serde(default, deserialize_with = "deserialize_present")]`.
pub fn deserialize_present<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl JsValue {
    pub fn object(entries: impl IntoIterator<Item = (impl Into<JsString>, JsValue)>) -> Self {
        Self::Object(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Self> {
        self.as_object_mut()?.get_mut(key)
    }

    pub fn as_object_mut(&mut self) -> Option<&mut JsObject> {
        match self {
            Self::Object(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
    pub fn is_object(&self) -> bool {
        matches!(self, Self::Object(_))
    }
    pub fn is_array(&self) -> bool {
        matches!(self, Self::Array(_))
    }
    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()?.get(key)
    }

    pub fn as_object(&self) -> Option<&JsObject> {
        match self {
            Self::Object(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Self>> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_string(&self) -> Option<&JsString> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    /// Nonnegative integral JSON number within Rust's unsigned range.
    pub fn as_u64(&self) -> Option<u64> {
        let value = self.as_f64()?;
        (value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value < 18446744073709551616.0)
            .then_some(value as u64)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Checked adapter requiring Unicode scalar strings and finite JSON numbers.
    /// Lossless public credential storage must not use this adapter.
    pub fn to_serde(&self) -> Result<Value, serde_json::Error> {
        if self.contains_nonfinite_number() {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "nonfinite JavaScript number cannot cross the checked scalar JSON boundary",
            ));
        }
        serde_json::from_str(&stringify_lossless(self))
    }

    fn contains_nonfinite_number(&self) -> bool {
        match self {
            Self::Number(number) => !number.is_finite(),
            Self::Array(items) => items.iter().any(Self::contains_nonfinite_number),
            Self::Object(items) => items.values().any(Self::contains_nonfinite_number),
            _ => false,
        }
    }

    /// Explicit lossy conversion. Key collisions occur in insertion order at this boundary.
    /// This is not legacy `parse`, which replaces strings before duplicate-key handling.
    pub fn into_serde_lossy(self) -> Value {
        match self.into_parts() {
            JsValueParts::Null => Value::Null,
            JsValueParts::Bool(flag) => Value::Bool(flag),
            JsValueParts::Number(number) => js_number_value(number),
            JsValueParts::String(text) => Value::String(text.to_utf8_lossy()),
            JsValueParts::Array(items) => Value::Array(items.into_iter().map(Self::into_serde_lossy).collect()),
            JsValueParts::Object(object) => {
                let mut result = Map::new();
                for (key, value) in object {
                    result.insert(key.to_utf8_lossy(), value.into_serde_lossy());
                }
                Value::Object(result)
            }
        }
    }
}

/// Decode directly from native values: floats retain nonfinite/-0, integer
/// targets reject fractions/range overflow, and string adapters never replace UTF-16.
pub fn from_value<T: serde::de::DeserializeOwned>(value: &JsValue) -> Result<T, serde_json::Error> {
    value_deserializer::from_value(value)
}

/// Convert a serializable record directly to the lossless authority, without an
/// intermediate serde_json::Value (which rejects lone-surrogate string escapes).
pub fn to_value<T: serde::Serialize + ?Sized>(value: &T) -> Result<JsValue, serde_json::Error> {
    let json = serde_json::to_string(value)?;
    parse_lossless(&json).map_err(<serde_json::Error as serde::de::Error>::custom)
}

impl std::ops::Index<&str> for JsValue {
    type Output = JsValue;
    fn index(&self, key: &str) -> &JsValue {
        self.get(key).unwrap_or(&JS_NULL)
    }
}
impl std::ops::Index<usize> for JsValue {
    type Output = JsValue;
    fn index(&self, key: usize) -> &JsValue {
        self.as_array().and_then(|items| items.get(key)).unwrap_or(&JS_NULL)
    }
}
impl std::ops::IndexMut<&str> for JsValue {
    fn index_mut(&mut self, key: &str) -> &mut JsValue {
        if self.is_null() {
            *self = Self::Object(JsObject::new());
        }
        self.as_object_mut()
            .expect("JSON indexing requires an object")
            .entry(key.into())
            .or_default()
    }
}

/// JavaScript Boolean conversion at a lossless JSON boundary.
pub fn is_truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Null => false,
        JsValue::Bool(flag) => *flag,
        JsValue::Number(number) => *number != 0.0 && !number.is_nan(),
        JsValue::String(text) => !text.units().is_empty(),
        JsValue::Array(_) | JsValue::Object(_) => true,
    }
}

/// JavaScript String conversion at a lossless JSON boundary.
/// JSON objects cannot supply callable own methods; a shadowed `toString` therefore throws.
pub fn to_js_string(value: &JsValue) -> Result<JsString, &'static str> {
    match value {
        JsValue::Null => Ok(JsString::from("null")),
        JsValue::Bool(flag) => Ok(JsString::from(if *flag { "true" } else { "false" })),
        JsValue::Number(number) => Ok(JsString::from(js_number_to_string(*number).as_str())),
        JsValue::String(text) => Ok(text.clone()),
        JsValue::Array(items) => {
            let mut units = Vec::new();
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    units.push(u16::from(b','));
                }
                if !matches!(item, JsValue::Null) {
                    units.extend_from_slice(to_js_string(item)?.units());
                }
            }
            Ok(JsString::from_utf16(units))
        }
        JsValue::Object(object) => {
            if object.contains_key(&JsString::from("toString")) {
                Err("Cannot convert object to primitive value")
            } else {
                Ok(JsString::from("[object Object]"))
            }
        }
    }
}

/// JavaScript ToNumber over lossless JSON values, using shared StringToNumber.
/// Objects cannot contain callable conversion methods in this value domain;
/// their ordinary number-hint conversion reaches the same string primitive.
pub fn to_js_number(value: &JsValue) -> Result<f64, &'static str> {
    match value {
        JsValue::Null => Ok(0.0),
        JsValue::Bool(value) => Ok(if *value { 1.0 } else { 0.0 }),
        JsValue::Number(value) => Ok(*value),
        value => {
            let primitive = to_js_string(value)?;
            Ok(match primitive.to_utf8() {
                Ok(text) => crate::number::parse_number(&text),
                // An unpaired unit is never part of StringNumericLiteral.
                Err(_) => f64::NAN,
            })
        }
    }
}

impl From<&JsValue> for JsValue {
    fn from(value: &JsValue) -> Self {
        value.clone()
    }
}

impl From<Value> for JsValue {
    fn from(value: Value) -> Self {
        Self::from(&value)
    }
}

impl From<&Value> for JsValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(number) => Self::Number(number.as_f64().expect("serde JSON number fits binary64")),
            Value::String(text) => Self::String(JsString::from(text.as_str())),
            Value::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            Value::Object(object) => Self::Object(
                object
                    .iter()
                    .map(|(key, value)| (JsString::from(key.as_str()), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

#[cfg(test)]
#[path = "../tests/support/js_json_error_units.rs"]
mod error_tests;

#[cfg(test)]
mod join_tests {
    use super::JsString;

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

const CONTEXT_CHARACTERS: usize = 10;
const SPECIAL_SOURCES: [&str; 4] = ["[object Object]", "undefined", "Infinity", "NaN"];

/// `SyntaxError` thrown by `JSON.parse`, retaining the V8 message's UTF-16 units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonParseError {
    message: JsString,
}

impl JsonParseError {
    /// Borrow the lossless JavaScript error message.
    pub fn message(&self) -> &JsString {
        &self.message
    }

    /// Consume the error without projecting its message to UTF-8.
    pub fn into_message(self) -> JsString {
        self.message
    }
}

impl fmt::Display for JsonParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for JsonParseError {}

/// `JSON.parse(text)`.
pub fn parse(text: &str) -> Result<Value, JsonParseError> {
    parse_with_string_boundary(JsString::from(text), false).map(JsValue::into_serde_lossy)
}

/// `JSON.parse(text)` retaining every UTF-16 string and key code unit.
pub fn parse_lossless(text: impl Into<JsString>) -> Result<JsValue, JsonParseError> {
    parse_with_string_boundary(text.into(), true)
}

fn parse_with_string_boundary(text: JsString, lossless: bool) -> Result<JsValue, JsonParseError> {
    let mut parser = Parser {
        source: text,
        index: 0,
        lossless,
    };
    parser.skip_whitespace();
    let value = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.peek().is_some() {
        return Err(parser.error_at("Unexpected non-whitespace character after JSON"));
    }
    Ok(value)
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &Value) -> String {
    write_json(WriteStep::Value(&JsValue::from(value), 0), None)
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &Value) -> String {
    write_json(WriteStep::Value(&JsValue::from(value), 0), Some(2))
}

/// `JSON.stringify(value)` retaining lone surrogate escapes.
pub fn stringify_lossless(value: &JsValue) -> String {
    write_json(WriteStep::Value(value, 0), None)
}

/// Compact `JSON.stringify` output for a borrowed object, retaining lone surrogate escapes.
pub fn stringify_object_lossless(object: &JsObject) -> String {
    write_json(WriteStep::Object(object, 0), None)
}

/// Compact `JSON.stringify` output for a borrowed array slice.
pub fn stringify_array_lossless(items: &[JsValue]) -> String {
    write_json(WriteStep::Array(items, 0), None)
}

/// `JSON.stringify(value, null, 2)` retaining lone surrogate escapes.
pub fn stringify_lossless_pretty(value: &JsValue) -> String {
    write_json(WriteStep::Value(value, 0), Some(2))
}

/// `Object.entries(object)` for UTF-16 keys: array indices first, then insertion order.
pub fn object_entries_lossless(object: &JsObject) -> Vec<(&JsString, &JsValue)> {
    entries_in_js_order(object.iter(), |key| array_index_units(key.units().iter().copied()))
}

/// `Object.entries(object)`: array-index keys ascending, then string keys in insertion order.
pub fn object_entries(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    entries_in_js_order(object.iter(), |key| array_index_units(key.encode_utf16()))
}

fn entries_in_js_order<'a, K, V>(
    entries: impl ExactSizeIterator<Item = (&'a K, &'a V)>,
    array_index: impl Fn(&K) -> Option<u32>,
) -> Vec<(&'a K, &'a V)> {
    let mut names = Vec::with_capacity(entries.len());
    let mut indices = Vec::new();
    for entry in entries {
        match array_index(entry.0) {
            Some(index) => indices.push((index, entry)),
            None => names.push(entry),
        }
    }
    if indices.is_empty() {
        return names;
    }
    // Canonical indices are unique object keys. Only the names need insertion order.
    indices.sort_unstable_by_key(|(index, _)| *index);
    indices.into_iter().map(|(_, entry)| entry).chain(names).collect()
}

/// Canonical array index: `0..=2^32-2` without leading zeros.
fn array_index_units(mut units: impl Iterator<Item = u16>) -> Option<u32> {
    let first = units.next()?;
    if first == u16::from(b'0') {
        return units.next().is_none().then_some(0);
    }
    let digit = |unit: u16| {
        unit.checked_sub(u16::from(b'0'))
            .filter(|digit| *digit <= 9)
            .map(u32::from)
    };
    let mut index = digit(first)?;
    for unit in units {
        index = index.checked_mul(10)?.checked_add(digit(unit)?)?;
    }
    (index != u32::MAX).then_some(index)
}

/// An array or object whose closing bracket the parser has not reached; an object keeps the key
/// of the value being parsed.
enum OpenContainer {
    Array(Vec<JsValue>),
    Object(JsObject, JsString),
}

struct Parser {
    source: JsString,
    index: usize,
    lossless: bool,
}

impl Parser {
    fn peek(&self) -> Option<u16> {
        self.source.units().get(self.index).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.index += 1;
        }
    }

    /// Iterative so a deeply nested document (for example a long session tree) cannot exhaust the
    /// stack. Error positions and messages follow V8's `JSON.parse`.
    fn parse_value(&mut self) -> Result<JsValue, JsonParseError> {
        let mut open: Vec<OpenContainer> = Vec::new();
        'value: loop {
            let mut value = match self.peek() {
                Some(0x7b) => {
                    self.index += 1;
                    self.skip_whitespace();
                    match self.peek() {
                        Some(0x7d) => {
                            self.index += 1;
                            JsValue::Object(JsObject::new())
                        }
                        Some(0x22) => {
                            let key = self.parse_property_key()?;
                            open.push(OpenContainer::Object(JsObject::new(), key));
                            continue 'value;
                        }
                        _ => return Err(self.error_at("Expected property name or '}' in JSON")),
                    }
                }
                Some(0x5b) => {
                    self.index += 1;
                    self.skip_whitespace();
                    if self.peek() == Some(0x5d) {
                        self.index += 1;
                        JsValue::Array(Vec::new())
                    } else {
                        open.push(OpenContainer::Array(Vec::new()));
                        continue 'value;
                    }
                }
                Some(0x22) => JsValue::String(self.parse_string()?),
                Some(0x2d | 0x30..=0x39) => self.parse_number()?,
                Some(0x74) => self.parse_literal("true", JsValue::Bool(true))?,
                Some(0x66) => self.parse_literal("false", JsValue::Bool(false))?,
                Some(0x6e) => self.parse_literal("null", JsValue::Null)?,
                _ => return Err(self.unexpected_token()),
            };
            loop {
                let Some(container) = open.last_mut() else {
                    return Ok(value);
                };
                self.skip_whitespace_after(container, value);
                match container {
                    OpenContainer::Array(_) => match self.peek() {
                        Some(0x2c) => {
                            self.index += 1;
                            self.skip_whitespace();
                            continue 'value;
                        }
                        Some(0x5d) => self.index += 1,
                        _ => return Err(self.error_at("Expected ',' or ']' after array element in JSON")),
                    },
                    OpenContainer::Object(_, key) => match self.peek() {
                        Some(0x2c) => {
                            self.index += 1;
                            self.skip_whitespace();
                            if self.peek() != Some(0x22) {
                                return Err(self.error_at("Expected double-quoted property name in JSON"));
                            }
                            *key = self.parse_property_key()?;
                            continue 'value;
                        }
                        Some(0x7d) => self.index += 1,
                        _ => return Err(self.error_at("Expected ',' or '}' after property value in JSON")),
                    },
                }
                value = match open.pop().expect("container is open") {
                    OpenContainer::Array(items) => JsValue::Array(items),
                    OpenContainer::Object(object, _) => JsValue::Object(object),
                };
            }
        }
    }

    /// Adds a completed value to its open container, then skips the whitespace before `,` or the close.
    fn skip_whitespace_after(&mut self, container: &mut OpenContainer, value: JsValue) {
        match container {
            OpenContainer::Array(items) => items.push(value),
            OpenContainer::Object(object, key) => {
                object.insert(std::mem::take(key), value);
            }
        }
        self.skip_whitespace();
    }

    /// Parses `"key"` and the following `:`, leaving the cursor at the property value.
    fn parse_property_key(&mut self) -> Result<JsString, JsonParseError> {
        let key = self.parse_string()?;
        // Legacy keys must collide before insertion; string values are projected at the serde boundary.
        let key = if self.lossless {
            key
        } else {
            JsString::from(key.to_utf8_lossy())
        };
        self.skip_whitespace();
        self.expect(0x3a, "Expected ':' after property name in JSON")?;
        self.skip_whitespace();
        Ok(key)
    }

    fn parse_literal(&mut self, literal: &str, value: JsValue) -> Result<JsValue, JsonParseError> {
        for expected in literal.encode_utf16() {
            if self.peek() != Some(expected) {
                return Err(self.unexpected_token());
            }
            self.index += 1;
        }
        Ok(value)
    }

    fn expect(&mut self, expected: u16, message: &str) -> Result<(), JsonParseError> {
        if self.peek() != Some(expected) {
            return Err(self.error_at(message));
        }
        self.index += 1;
        Ok(())
    }

    fn parse_number(&mut self) -> Result<JsValue, JsonParseError> {
        let start = self.index;
        if self.peek() == Some(0x2d) {
            self.index += 1;
            if !self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
                return Err(self.error_at("No number after minus sign in JSON"));
            }
        }
        if self.peek() == Some(0x30) {
            self.index += 1;
            if self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
                return Err(self.unexpected_token());
            }
        } else {
            self.skip_digits();
        }
        if self.peek() == Some(0x2e) {
            self.index += 1;
            self.require_digits("Unterminated fractional number in JSON")?;
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.index += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.index += 1;
            }
            self.require_digits("Exponent part is missing a number in JSON")?;
        }
        let text = String::from_utf16(&self.source.units()[start..self.index]).expect("JSON numbers are ASCII");
        let value: f64 = text.parse().expect("validated JSON number text must parse");
        Ok(JsValue::Number(value))
    }

    fn require_digits(&mut self, message: &str) -> Result<(), JsonParseError> {
        if !self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
            return Err(self.error_at(message));
        }
        self.skip_digits();
        Ok(())
    }

    fn skip_digits(&mut self) {
        while self.peek().is_some_and(|character| (0x30..=0x39).contains(&character)) {
            self.index += 1;
        }
    }

    fn parse_string(&mut self) -> Result<JsString, JsonParseError> {
        self.index += 1;
        let mut units = Vec::new();
        loop {
            let tail = &self.source.units()[self.index..];
            let Some(end) = tail.iter().position(|unit| matches!(*unit, 0x22 | 0x5c | 0x00..=0x1f)) else {
                self.index = self.source.len();
                return Err(self.error_at("Unterminated string in JSON"));
            };
            units.extend_from_slice(&tail[..end]);
            self.index += end;
            match tail[end] {
                0x22 => {
                    self.index += 1;
                    return Ok(JsString::from_utf16(units));
                }
                0x5c => {
                    self.index += 1;
                    self.parse_escape(&mut units)?;
                }
                _ => return Err(self.error_at("Bad control character in string literal in JSON")),
            }
        }
    }

    fn parse_escape(&mut self, units: &mut Vec<u16>) -> Result<(), JsonParseError> {
        let unit = match self.peek() {
            None => return Err(self.unexpected_token()),
            Some(0x22) => '"' as u16,
            Some(0x5c) => '\\' as u16,
            Some(0x2f) => '/' as u16,
            Some(0x62) => 0x08,
            Some(0x66) => 0x0c,
            Some(0x6e) => '\n' as u16,
            Some(0x72) => '\r' as u16,
            Some(0x74) => '\t' as u16,
            Some(0x75) => return self.parse_unicode_escape(units),
            // V8 escape table covers one-byte units; a wider unit is an unexpected token.
            Some(unit) if unit > 0xff => return Err(self.unexpected_token()),
            Some(_) => return Err(self.error_at("Bad escaped character in JSON")),
        };
        units.push(unit);
        self.index += 1;
        Ok(())
    }

    fn parse_unicode_escape(&mut self, units: &mut Vec<u16>) -> Result<(), JsonParseError> {
        self.index += 1;
        let mut unit: u16 = 0;
        for _ in 0..4 {
            let Some(digit) = self
                .peek()
                .and_then(|unit| char::from_u32(u32::from(unit)))
                .and_then(|character| character.to_digit(16))
            else {
                return Err(self.error_at("Bad Unicode escape in JSON"));
            };
            unit = unit * 16 + digit as u16;
            self.index += 1;
        }
        units.push(unit);
        Ok(())
    }

    /// V8 `ReportUnexpectedToken` for a token without a dedicated message; the offending
    /// character's token class picks the template.
    fn unexpected_token(&self) -> JsonParseError {
        let message = match self.peek() {
            None => JsString::from("Unexpected end of JSON input"),
            Some(0x22) => return self.error_at("Unexpected string in JSON"),
            Some(0x2d | 0x30..=0x39) => return self.error_at("Unexpected number in JSON"),
            Some(_) if SPECIAL_SOURCES.iter().any(|known| self.source == *known) => {
                JsString::from("\"") + &self.source + "\" is not valid JSON"
            }
            Some(token) => self.unexpected_token_with_context(token),
        };
        JsonParseError { message }
    }

    fn unexpected_token_with_context(&self, token: u16) -> JsString {
        // V8 reports one UTF-16 unit, even when that splits a valid surrogate pair.
        let token = JsString::from_utf16(vec![token]);
        let prefix = JsString::from("Unexpected token '") + token + "', ";
        let length = self.source.len();
        let position = self.utf16_position();
        if length <= CONTEXT_CHARACTERS * 2 {
            return prefix + "\"" + &self.source + "\" is not valid JSON";
        }
        if position < CONTEXT_CHARACTERS {
            let context = self.source.slice(0, position + CONTEXT_CHARACTERS);
            prefix + "\"" + context + "\"... is not valid JSON"
        } else if position < length - CONTEXT_CHARACTERS {
            let context = self
                .source
                .slice(position - CONTEXT_CHARACTERS, position + CONTEXT_CHARACTERS);
            prefix + "...\"" + context + "\"... is not valid JSON"
        } else {
            let context = self.source.slice(position - CONTEXT_CHARACTERS, length);
            prefix + "...\"" + context + "\" is not valid JSON"
        }
    }

    /// A V8 message carrying `at position N (line L column C)`; positions count UTF-16 units.
    fn error_at(&self, message: &str) -> JsonParseError {
        let (line, column) = self.line_and_column();
        JsonParseError {
            message: format!(
                "{message} at position {} (line {line} column {column})",
                self.utf16_position()
            )
            .into(),
        }
    }

    fn utf16_position(&self) -> usize {
        self.index
    }

    /// V8 `CalculateFileLocation`: `\r\n`, `\r`, and `\n` each end a line.
    fn line_and_column(&self) -> (usize, usize) {
        let units = &self.source.units()[..self.index];
        let (carriage_return, line_feed) = ('\r' as u16, '\n' as u16);
        let mut line = 1;
        let mut line_start = 0;
        let mut cursor = 0;
        while cursor < units.len() {
            if units[cursor] == carriage_return && units.get(cursor + 1) == Some(&line_feed) {
                cursor += 1;
            }
            if units[cursor] == carriage_return || units[cursor] == line_feed {
                line += 1;
                line_start = cursor + 1;
            }
            cursor += 1;
        }
        (line, 1 + units.len() - line_start)
    }
}

/// Iterative so a deeply nested value cannot exhaust the stack; output matches `JSON.stringify`.
fn write_json(root: WriteStep<'_>, indent: Option<usize>) -> String {
    let mut output = String::new();
    let separator = if indent.is_some() { ": " } else { ":" };
    let mut pending = vec![root];
    while let Some(step) = pending.pop() {
        match step {
            WriteStep::Text(text) => output.push_str(text),
            WriteStep::LineBreak(spaces) => {
                output.push('\n');
                output.extend(std::iter::repeat_n(' ', spaces));
            }
            WriteStep::Key(key) => {
                write_string(&mut output, key);
                output.push_str(separator);
            }
            WriteStep::Object(object, depth) | WriteStep::Value(JsValue::Object(object), depth) => {
                output.push('{');
                let entries = object_entries_lossless(object)
                    .into_iter()
                    .map(|(key, value)| (Some(key), value));
                schedule_members(&mut pending, entries, "}", depth, indent);
            }
            WriteStep::Value(JsValue::Array(items), depth) => {
                write_array(&mut output, &mut pending, items, depth, indent)
            }
            WriteStep::Array(items, depth) => write_array(&mut output, &mut pending, items, depth, indent),

            WriteStep::Value(JsValue::Null, _) => output.push_str("null"),
            WriteStep::Value(JsValue::Bool(flag), _) => output.push_str(if *flag { "true" } else { "false" }),
            WriteStep::Value(JsValue::Number(number), _) if number.is_finite() => {
                output.push_str(&js_number_to_string(*number))
            }
            WriteStep::Value(JsValue::Number(_), _) => output.push_str("null"),
            WriteStep::Value(JsValue::String(text), _) => write_string(&mut output, text),
        }
    }
    output
}

enum WriteStep<'a> {
    Value(&'a JsValue, usize),
    Object(&'a JsObject, usize),
    Array(&'a [JsValue], usize),
    Key(&'a JsString),
    Text(&'static str),
    LineBreak(usize),
}

fn write_array<'a>(
    output: &mut String,
    pending: &mut Vec<WriteStep<'a>>,
    items: &'a [JsValue],
    depth: usize,
    indent: Option<usize>,
) {
    output.push('[');
    schedule_members(pending, items.iter().map(|item| (None, item)), "]", depth, indent);
}

fn schedule_members<'a>(
    pending: &mut Vec<WriteStep<'a>>,
    members: impl DoubleEndedIterator<Item = (Option<&'a JsString>, &'a JsValue)> + ExactSizeIterator,
    close: &'static str,
    depth: usize,
    indent: Option<usize>,
) {
    pending.push(WriteStep::Text(close));
    if members.len() == 0 {
        return;
    }
    if let Some(width) = indent {
        pending.push(WriteStep::LineBreak(width * depth));
    }
    for (position, (key, value)) in members.enumerate().rev() {
        pending.push(WriteStep::Value(value, depth + 1));
        if let Some(key) = key {
            pending.push(WriteStep::Key(key));
        }
        if let Some(width) = indent {
            pending.push(WriteStep::LineBreak(width * (depth + 1)));
        }
        if position != 0 {
            pending.push(WriteStep::Text(","));
        }
    }
}

fn write_string(output: &mut String, text: &JsString) {
    output.push('"');
    for character in char::decode_utf16(text.units().iter().copied()) {
        let character = match character {
            Ok(character) => character,
            Err(error) => {
                output.push_str(&format!("\\u{:04x}", error.unpaired_surrogate()));
                continue;
            }
        };
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{8}' => output.push_str("\\b"),
            '\u{c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{0}'..='\u{1f}' => output.push_str(&format!("\\u{:04x}", character as u32)),
            _ => output.push(character),
        }
    }
    output.push('"');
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

/// Drops nested arrays and objects iteratively, so a deeply nested value (for example a long
/// session tree) cannot exhaust the stack the way the derived recursive drop does.
impl Drop for JsValue {
    fn drop(&mut self) {
        let has_nested_container = match self {
            JsValue::Array(items) => items.iter().any(JsValue::is_nonempty_container),
            JsValue::Object(object) => object.values().any(JsValue::is_nonempty_container),
            _ => false,
        };
        if !has_nested_container {
            return;
        }
        let mut pending = vec![std::mem::take(self)];
        while let Some(mut value) = pending.pop() {
            match &mut value {
                JsValue::Array(items) => pending.append(items),
                JsValue::Object(object) => pending.extend(object.drain(..).map(|(_, child)| child)),
                _ => {}
            }
        }
    }
}

impl JsValue {
    fn is_nonempty_container(&self) -> bool {
        match self {
            JsValue::Array(items) => !items.is_empty(),
            JsValue::Object(object) => !object.is_empty(),
            _ => false,
        }
    }
}

impl Clone for JsValue {
    fn clone(&self) -> Self {
        let mut open: Vec<CloneFrame<'_>> = Vec::new();
        let mut next = self;
        loop {
            let mut finished = match next {
                JsValue::Null => Some(JsValue::Null),
                JsValue::Bool(flag) => Some(JsValue::Bool(*flag)),
                JsValue::Number(number) => Some(JsValue::Number(*number)),
                JsValue::String(text) => Some(JsValue::String(text.clone())),
                JsValue::Array(items) => {
                    open.push(CloneFrame::Array(items.iter(), Vec::with_capacity(items.len())));
                    None
                }
                JsValue::Object(object) => {
                    let copy = JsObject::with_capacity(object.len());
                    open.push(CloneFrame::Object(object.iter(), copy, JsString::default()));
                    None
                }
            };
            loop {
                let Some(frame) = open.last_mut() else {
                    return finished.expect("the root value is finished");
                };
                if let Some(value) = finished.take() {
                    frame.push(value);
                }
                if let Some(child) = frame.next_child() {
                    next = child;
                    break;
                }
                finished = open.pop().map(CloneFrame::finish);
            }
        }
    }
}

/// A container being cloned: its remaining source members and the copied members so far.
enum CloneFrame<'a> {
    Array(std::slice::Iter<'a, JsValue>, Vec<JsValue>),
    Object(indexmap::map::Iter<'a, JsString, JsValue>, JsObject, JsString),
}

impl<'a> CloneFrame<'a> {
    fn next_child(&mut self) -> Option<&'a JsValue> {
        match self {
            CloneFrame::Array(source, _) => source.next(),
            CloneFrame::Object(source, _, key) => source.next().map(|(next_key, child)| {
                *key = next_key.clone();
                child
            }),
        }
    }

    fn push(&mut self, value: JsValue) {
        match self {
            CloneFrame::Array(_, items) => items.push(value),
            CloneFrame::Object(_, object, key) => {
                object.insert(std::mem::take(key), value);
            }
        }
    }

    fn finish(self) -> JsValue {
        match self {
            CloneFrame::Array(_, items) => JsValue::Array(items),
            CloneFrame::Object(_, object, _) => JsValue::Object(object),
        }
    }
}

impl PartialEq for JsValue {
    fn eq(&self, other: &Self) -> bool {
        let mut pending = vec![(self, other)];
        while let Some(pair) = pending.pop() {
            match pair {
                (JsValue::Null, JsValue::Null) => {}
                (JsValue::Bool(left), JsValue::Bool(right)) if left == right => {}
                (JsValue::Number(left), JsValue::Number(right)) if left == right => {}
                (JsValue::String(left), JsValue::String(right)) if left == right => {}
                (JsValue::Array(left), JsValue::Array(right)) if left.len() == right.len() => {
                    pending.extend(left.iter().zip(right));
                }
                (JsValue::Object(left), JsValue::Object(right)) if left.len() == right.len() => {
                    for (key, left) in left {
                        let Some(right) = right.get(key) else {
                            return false;
                        };
                        pending.push((left, right));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

/// Shared `null` for index lookups; `JsValue` has a `Drop` impl, so `&JsValue::Null` cannot be
/// promoted to a static reference.
pub static JS_NULL: JsValue = JsValue::Null;

/// The variants of a [`JsValue`], moved out of it. `JsValue` implements `Drop`, so its fields
/// cannot be moved out by pattern matching; match on `value.into_parts()` instead.
#[derive(Debug)]
pub enum JsValueParts {
    Null,
    Bool(bool),
    Number(f64),
    String(JsString),
    Array(Vec<JsValue>),
    Object(JsObject),
}

impl JsValueParts {
    pub fn into_value(self) -> JsValue {
        match self {
            JsValueParts::Null => JsValue::Null,
            JsValueParts::Bool(flag) => JsValue::Bool(flag),
            JsValueParts::Number(number) => JsValue::Number(number),
            JsValueParts::String(text) => JsValue::String(text),
            JsValueParts::Array(items) => JsValue::Array(items),
            JsValueParts::Object(object) => JsValue::Object(object),
        }
    }
}

impl JsValue {
    pub fn into_object(self) -> Option<JsObject> {
        match self.into_parts() {
            JsValueParts::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn into_array(self) -> Option<Vec<JsValue>> {
        match self.into_parts() {
            JsValueParts::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn into_js_string(self) -> Option<JsString> {
        match self.into_parts() {
            JsValueParts::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn into_parts(mut self) -> JsValueParts {
        match &mut self {
            JsValue::Null => JsValueParts::Null,
            JsValue::Bool(flag) => JsValueParts::Bool(*flag),
            JsValue::Number(number) => JsValueParts::Number(*number),
            JsValue::String(text) => JsValueParts::String(std::mem::take(text)),
            JsValue::Array(items) => JsValueParts::Array(std::mem::take(items)),
            JsValue::Object(object) => JsValueParts::Object(std::mem::take(object)),
        }
    }
}
