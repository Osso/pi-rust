//! Argument validation clones arguments, runs `Value.Convert`, applies
//! plain-schema coercion, then validates. Explicit optional nulls participate
//! in conversion and validation rather than being deleted.
//!
//! TypeBox 1.1.38 builders use hidden `~kind` strings, not
//! `Symbol.for("TypeBox.Kind")`, so plain-schema coercion also runs after
//! their conversion. `Tool::typebox_kind` gates the conversion pass; it cannot
//! represent distinct nested node kinds.

use std::fmt;
use std::ops::RangeInclusive;

use pi_js_compat::unicode::{REGIONAL_INDICATORS, ZERO_WIDTH_JOINER, is_high_surrogate};

use super::validation_regex::JsRegex as Regex;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value, stringify_lossless_pretty};

use crate::types::{Tool, ToolCall};
use pi_js_compat::number::js_number_to_string;

mod coerce;
mod convert;
mod issues;

use coerce::coerce;
use convert::{Conversion, apply_conversion, convert};
pub use issues::schema_error_lines;
use issues::{Issue, check, collect_issues};

/// TypeBox's default `Settings.maxErrors`.
const MAX_ERRORS: usize = 8;

/// Failure of [`validate_tool_arguments`] or [`validate_tool_call`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    message: JsString,
}

impl ValidationError {
    pub fn message(&self) -> &JsString {
        &self.message
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.message.to_utf8() {
            Ok(text) => formatter.write_str(&text),
            Err(_) => formatter.write_str(&pi_js_compat::js_json::stringify_lossless(&Value::String(
                self.message.clone(),
            ))),
        }
    }
}

impl std::error::Error for ValidationError {}

/// Finds a tool by name and validates the tool call arguments against its schema.
pub fn validate_tool_call(tools: &[Tool], tool_call: &ToolCall) -> Result<Value, ValidationError> {
    let tool = tools
        .iter()
        .find(|tool| tool.name == tool_call.name)
        .ok_or_else(|| ValidationError {
            message: format!("Tool \"{}\" not found", tool_call.name).into(),
        })?;
    validate_tool_arguments(tool, tool_call)
}

/// Validates tool call arguments against the tool's schema.
pub fn validate_tool_arguments(tool: &Tool, tool_call: &ToolCall) -> Result<Value, ValidationError> {
    if let Some(arguments_error) = tool_call.arguments_error.as_ref().filter(|error| !error.is_empty()) {
        return Err(ValidationError {
            message: JsString::join(
                [
                    JsString::from(format!("Invalid arguments for tool \"{}\": ", tool_call.name)),
                    arguments_error.as_ref().clone(),
                ],
                "",
            ),
        });
    }
    validate_arguments(
        &Value::from(&tool.parameters),
        &Value::Object(tool_call.arguments.clone()),
        tool.typebox_kind,
        &tool_call.name,
    )
}

/// Lossless authority. Clones arguments without crossing a Unicode-scalar boundary.
pub fn validate_arguments(
    schema: &Value,
    arguments: &Value,
    typebox_kind: bool,
    tool_name: &str,
) -> Result<Value, ValidationError> {
    let schema = clone_in_js_order(schema);
    let schema = &schema;
    let mut args = clone_in_js_order(arguments);
    if typebox_kind {
        let _ = convert(schema, &mut args, &JsObject::new());
    }
    let coerced = coerce(schema, args.clone());
    if coerced != args {
        if args.is_object() && coerced.is_object() {
            args = coerced;
        } else {
            return Ok(if check(schema, &coerced) { coerced } else { args });
        }
    }
    let issues = collect_issues(schema, &args);
    if issues.is_empty() {
        return Ok(args);
    }
    let errors = JsString::join(issues.items.iter().map(Issue::line), "\n");
    let message = JsString::join(
        [
            JsString::from(format!("Validation failed for tool \"{tool_name}\":\n")),
            errors,
            JsString::from("\n\nReceived arguments:\n"),
            JsString::from(stringify_lossless_pretty(arguments)),
        ],
        "",
    );
    Err(ValidationError { message })
}

// ---------------------------------------------------------------------------
// Schema accessors
// ---------------------------------------------------------------------------

fn string_field(schema: &Value, key: &str) -> Option<String> {
    schema.get(key).and_then(schema_text)
}

fn object_field<'a>(schema: &'a Value, key: &str) -> Option<&'a JsObject> {
    schema.get(key).and_then(Value::as_object)
}

fn array_field<'a>(schema: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    schema.get(key).and_then(Value::as_array)
}

fn object_string<'a>(object: &'a JsObject, key: &str) -> Option<&'a JsString> {
    object.get(key).and_then(Value::as_string)
}

fn object_array<'a>(object: &'a JsObject, key: &str) -> Option<&'a Vec<Value>> {
    object.get(key).and_then(Value::as_array)
}

fn object_number(object: &JsObject, key: &str) -> Option<f64> {
    object.get(key).and_then(Value::as_f64)
}

fn is_schema(value: &Value) -> bool {
    value.is_object() || value.as_bool().is_some()
}

// ---------------------------------------------------------------------------
// JavaScript value semantics
// ---------------------------------------------------------------------------

/// JavaScript `===` for JSON values, with `JSON.stringify`-compatible numbers.
fn js_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left == right,
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => deep_equal(left, right),
        _ => left == right,
    }
}

/// TypeBox `Guard.IsDeepEqual`.
fn deep_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(left, right)| js_equal(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(key, left)| right.get(key).is_some_and(|right| js_equal(left, right)))
        }
        (Value::Number(left), Value::Number(right)) => left == right,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Reference resolution (TypeBox `Stack.Ref` / `Resolve.Ref`)
// ---------------------------------------------------------------------------

fn resolve_ref<'a>(root: &'a Value, base: &'a Value, reference: &str) -> Option<&'a Value> {
    if reference == "#" {
        return Some(base);
    }
    if let Some(fragment) = reference.strip_prefix('#') {
        if fragment.starts_with('/') {
            return pointer_get(base, fragment);
        }
        return find_anchor(base, fragment);
    }
    find_id(root, reference)
}

fn find_id<'a>(schema: &'a Value, reference: &str) -> Option<&'a Value> {
    if url_field(schema, "$id").as_deref() == Some(reference) {
        return Some(schema);
    }
    match schema {
        Value::Object(map) => map.values().find_map(|value| find_id(value, reference)),
        Value::Array(items) => items.iter().find_map(|item| find_id(item, reference)),
        _ => None,
    }
}

fn find_anchor<'a>(schema: &'a Value, anchor: &str) -> Option<&'a Value> {
    if url_field(schema, "$anchor").as_deref() == Some(anchor)
        || url_field(schema, "$dynamicAnchor").as_deref() == Some(anchor)
    {
        return Some(schema);
    }
    match schema {
        Value::Object(map) => map.values().find_map(|value| find_anchor(value, anchor)),
        Value::Array(items) => items.iter().find_map(|item| find_anchor(item, anchor)),
        _ => None,
    }
}

fn pointer_get<'a>(schema: &'a Value, pointer: &str) -> Option<&'a Value> {
    let decoded = percent_decode(pointer);
    let mut current = schema;
    for token in decoded.trim_start_matches('/').split('/') {
        let token = token.replace("~1", "/").replace("~0", "~");
        current = match current {
            Value::Object(map) => map.get(&token)?,
            Value::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                decoded.push(value);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

// ---------------------------------------------------------------------------
// Grapheme counting (TypeBox `guard/string`)
// ---------------------------------------------------------------------------

const VARIATION_SELECTORS: RangeInclusive<u32> = 0xFE00..=0xFE0F;
const COMBINING_DIACRITICAL_MARKS: RangeInclusive<u32> = 0x0300..=0x036F;
const COMBINING_DIACRITICAL_MARKS_EXTENDED: RangeInclusive<u32> = 0x1AB0..=0x1AFF;
const COMBINING_DIACRITICAL_MARKS_SUPPLEMENT: RangeInclusive<u32> = 0x1DC0..=0x1DFF;
const COMBINING_HALF_MARKS: RangeInclusive<u32> = 0xFE20..=0xFE2F;

fn is_zero_width_joiner(value: u32) -> bool {
    value == ZERO_WIDTH_JOINER
}

fn is_regional_indicator(value: u32) -> bool {
    REGIONAL_INDICATORS.contains(&value)
}

fn is_variation_selector(value: u32) -> bool {
    VARIATION_SELECTORS.contains(&value)
}

fn is_combining_mark(value: u32) -> bool {
    COMBINING_DIACRITICAL_MARKS.contains(&value)
        || COMBINING_DIACRITICAL_MARKS_EXTENDED.contains(&value)
        || COMBINING_DIACRITICAL_MARKS_SUPPLEMENT.contains(&value)
        || COMBINING_HALF_MARKS.contains(&value)
}

/// Number of UTF-16 units that encode `value`.
fn code_point_length(value: u32) -> usize {
    if value > u32::from(u16::MAX) { 2 } else { 1 }
}

/// Code point starting at `index`; an unpaired surrogate yields its own unit value.
fn code_point_at(units: &[u16], index: usize) -> u32 {
    char::decode_utf16(units[index..].iter().copied())
        .next()
        .expect("index is within units")
        .map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from)
}

fn consume_modifiers(units: &[u16], mut index: usize) -> usize {
    while index < units.len() {
        let point = code_point_at(units, index);
        if is_combining_mark(point) || is_variation_selector(point) {
            index += code_point_length(point);
        } else {
            break;
        }
    }
    index
}

fn next_grapheme_cluster_index(units: &[u16], cluster_start: usize) -> usize {
    let start_point = code_point_at(units, cluster_start);
    let mut cluster_end = cluster_start + code_point_length(start_point);
    cluster_end = consume_modifiers(units, cluster_end);
    while cluster_end + 1 < units.len() && is_zero_width_joiner(u32::from(units[cluster_end])) {
        let next_point = code_point_at(units, cluster_end + 1);
        cluster_end += 1 + code_point_length(next_point);
        cluster_end = consume_modifiers(units, cluster_end);
    }
    if is_regional_indicator(start_point)
        && cluster_end < units.len()
        && is_regional_indicator(code_point_at(units, cluster_end))
    {
        cluster_end += code_point_length(code_point_at(units, cluster_end));
    }
    cluster_end
}

fn is_grapheme_code_point(unit: u16) -> bool {
    let value = u32::from(unit);
    is_high_surrogate(unit) || is_combining_mark(value) || is_variation_selector(value) || is_zero_width_joiner(value)
}

fn is_min_length(units: &[u16], minimum: f64) -> bool {
    if minimum == 0.0 {
        return true;
    }
    let mut count = 0;
    let mut index = 0;
    while index < units.len() {
        index = next_grapheme_cluster_index(units, index);
        count += 1;
        if count as f64 >= minimum {
            return true;
        }
    }
    false
}

fn is_max_length(units: &[u16], maximum: f64) -> bool {
    let mut count = 0;
    let mut index = 0;
    while index < units.len() {
        index = next_grapheme_cluster_index(units, index);
        count += 1;
        if count as f64 > maximum {
            return false;
        }
    }
    true
}

fn is_min_length_fast(units: &[u16], minimum: f64) -> bool {
    if minimum == 0.0 {
        return true;
    }
    let mut index = 0;
    while index < units.len() {
        if is_grapheme_code_point(units[index]) {
            return is_min_length(units, minimum);
        }
        index += 1;
        if index as f64 >= minimum {
            return true;
        }
    }
    false
}

fn is_max_length_fast(units: &[u16], maximum: f64) -> bool {
    let mut index = 0;
    while index < units.len() {
        if is_grapheme_code_point(units[index]) {
            return is_max_length(units, maximum);
        }
        index += 1;
        if index as f64 > maximum {
            return false;
        }
    }
    true
}

/// JS objects enumerate array-index keys first, independently of insertion order.
fn clone_in_js_order(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            pi_js_compat::js_json::object_entries_lossless(object)
                .into_iter()
                .map(|(key, value)| (key.clone(), clone_in_js_order(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(clone_in_js_order).collect()),
        _ => value.clone(),
    }
}

fn url_field(schema: &Value, key: &str) -> Option<String> {
    schema
        .get(key)?
        .as_string()
        .map(pi_js_compat::js_json::encode_node_utf8)
}

fn schema_text(value: &Value) -> Option<String> {
    value.as_string()?.to_utf8().ok()
}
fn parse_number(text: &JsString) -> f64 {
    text.to_utf8()
        .map_or(f64::NAN, |text| pi_js_compat::number::parse_number(&text))
}
