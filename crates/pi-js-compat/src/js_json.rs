//! JavaScript `JSON.parse` / `JSON.stringify` semantics for persistent JSON.
//!
//! Auth, trust, settings and model stores retain their existing byte representation,
//! and read errors embed V8's `JSON.parse` messages with UTF-16 positions. This module
//! preserves JavaScript number formatting and object key order (array-index keys
//! first, ascending; then insertion order).

use serde::Deserialize;
use std::fmt;

use crate::number::{js_number_to_string, js_number_value};
use indexmap::IndexMap;

mod js_string;
mod parser;
mod value_deserializer;
mod value_ownership;
mod writer;
pub(crate) use js_string::nonempty_match_indices;
pub use js_string::{JsString, encode_node_utf8, encode_node_utf8_tail_window, node_utf8_len};
use parser::Parser;
use serde_json::{Map, Value};
pub use value_ownership::{JS_NULL, JsValueParts};
use writer::{WriteStep, write_json, write_string};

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

const CONTEXT_CHARACTERS: usize = 10;
const SPECIAL_SOURCES: [&str; 4] = ["[object Object]", "undefined", "Infinity", "NaN"];

/// `SyntaxError` thrown by `JSON.parse`, retaining the V8 message's UTF-16 units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonParseError {
    message: JsString,
    line: usize,
    column: usize,
}

impl JsonParseError {
    /// 1-based line and UTF-16 column where parsing failed. Unlike the message, this never
    /// quotes the source, which can hold credentials.
    pub fn line_and_column(&self) -> (usize, usize) {
        (self.line, self.column)
    }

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
