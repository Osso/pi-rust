//! Iterative `JSON.stringify` output, with optional indentation.

use super::js_string::prefix_before;
use super::*;

/// Iterative so a deeply nested value cannot exhaust the stack; output matches `JSON.stringify`.
pub(super) fn write_json(root: WriteStep<'_>, indent: Option<usize>) -> String {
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
                schedule_object(&mut pending, object, depth, indent);
            }
            WriteStep::Value(JsValue::Array(items), depth) => {
                write_array(&mut output, &mut pending, items, depth, indent)
            }
            WriteStep::Array(items, depth) => write_array(&mut output, &mut pending, items, depth, indent),
            WriteStep::ArrayItems(items, depth) => schedule_item(&mut pending, items, depth, indent),
            WriteStep::ObjectEntries(entries, depth) => schedule_entry(&mut pending, entries, depth, indent),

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

type ObjectEntries<'a> = std::vec::IntoIter<(&'a JsString, &'a JsValue)>;

pub(super) enum WriteStep<'a> {
    Value(&'a JsValue, usize),
    Object(&'a JsObject, usize),
    Array(&'a [JsValue], usize),
    ArrayItems(&'a [JsValue], usize),
    ObjectEntries(ObjectEntries<'a>, usize),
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
    pending.push(WriteStep::Text("]"));
    if !items.is_empty() {
        if let Some(width) = indent {
            pending.push(WriteStep::LineBreak(width * depth));
        }
        schedule_item(pending, items, depth + 1, indent);
    }
}

/// Keep one remaining slice per array instead of a stack entry for every value and comma.
fn schedule_item<'a>(pending: &mut Vec<WriteStep<'a>>, items: &'a [JsValue], depth: usize, indent: Option<usize>) {
    let (item, rest) = items.split_first().expect("nonempty array suffix");
    if !rest.is_empty() {
        pending.push(WriteStep::ArrayItems(rest, depth));
        pending.push(WriteStep::Text(","));
    }
    pending.push(WriteStep::Value(item, depth));
    if let Some(width) = indent {
        pending.push(WriteStep::LineBreak(width * depth));
    }
}

fn schedule_object<'a>(pending: &mut Vec<WriteStep<'a>>, object: &'a JsObject, depth: usize, indent: Option<usize>) {
    pending.push(WriteStep::Text("}"));
    if object.is_empty() {
        return;
    }
    if let Some(width) = indent {
        pending.push(WriteStep::LineBreak(width * depth));
    }
    let entries = object_entries_lossless(object).into_iter();
    schedule_entry(pending, entries, depth + 1, indent);
}

/// Keep the JavaScript enumeration order, but schedule only the next property.
fn schedule_entry<'a>(
    pending: &mut Vec<WriteStep<'a>>,
    mut entries: ObjectEntries<'a>,
    depth: usize,
    indent: Option<usize>,
) {
    let (key, value) = entries.next().expect("nonempty object suffix");
    if entries.len() != 0 {
        pending.push(WriteStep::ObjectEntries(entries, depth));
        pending.push(WriteStep::Text(","));
    }
    pending.push(WriteStep::Value(value, depth));
    pending.push(WriteStep::Key(key));
    if let Some(width) = indent {
        pending.push(WriteStep::LineBreak(width * depth));
    }
}

pub(super) fn write_string(output: &mut String, text: &JsString) {
    output.push('"');
    let mut rest = text.units();
    while !rest.is_empty() {
        let plain = prefix_before(rest, |unit| !is_plain(unit));
        push_ascii(output, &rest[..plain]);
        rest = &rest[plain..];
        // Escapes and other scripts come in groups: write them one by one up to the next plain text.
        let other = rest.iter().position(|unit| is_plain(*unit)).unwrap_or(rest.len());
        write_characters(output, &rest[..other]);
        rest = &rest[other..];
    }
    output.push('"');
}

fn write_characters(output: &mut String, units: &[u16]) {
    for character in char::decode_utf16(units.iter().copied()) {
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
}

/// ASCII that JSON writes as it is.
fn is_plain(unit: u16) -> bool {
    (unit >= 0x20) & (unit < 0x7f) & (unit != 0x22) & (unit != 0x5c)
}

fn push_ascii(output: &mut String, units: &[u16]) {
    for block in units.chunks(256) {
        let mut bytes = [0; 256];
        for (byte, unit) in bytes.iter_mut().zip(block) {
            *byte = *unit as u8;
        }
        output.push_str(std::str::from_utf8(&bytes[..block.len()]).expect("plain units are ASCII"));
    }
}
