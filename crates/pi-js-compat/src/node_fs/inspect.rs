//! Node `util.inspect` formatting for diagnostics and JSON-shaped console values.

use crate::js_format;
use crate::js_json::{JsObject, JsString, JsValue};
use crate::unicode::{is_high_surrogate, is_low_surrogate, is_surrogate};

// Node util.inspect escapes unpaired units, but keeps valid surrogate pairs.
pub(super) fn inspect_string(value: &JsString) -> JsString {
    let quote = if !value.contains('\'') {
        b'\''
    } else if !value.contains('"') {
        b'"'
    } else if !value.contains('`') && !value.contains("${") {
        b'`'
    } else {
        b'\''
    };
    let mut output = vec![u16::from(quote)];
    let mut units = value.units().iter().copied().peekable();
    while let Some(unit) = units.next() {
        if is_high_surrogate(unit) && units.peek().is_some_and(|next| is_low_surrogate(*next)) {
            output.push(unit);
            output.push(units.next().expect("peeked low surrogate"));
        } else if is_surrogate(unit) {
            output.extend(format!("\\u{unit:04x}").encode_utf16());
        } else if let Some(escape) = inspect_unit_escape(unit, quote) {
            output.extend(escape.encode_utf16());
        } else {
            output.push(unit);
        }
    }
    output.push(u16::from(quote));
    JsString::from_utf16(output)
}

fn inspect_unit_escape(unit: u16, quote: u8) -> Option<String> {
    Some(match unit {
        92 => "\\\\".into(),
        10 => "\\n".into(),
        13 => "\\r".into(),
        9 => "\\t".into(),
        8 => "\\b".into(),
        12 => "\\f".into(),
        11 => "\\x0B".into(),
        unit if unit == u16::from(quote) => format!("\\{}", char::from(quote)),
        0..=31 | 127..=159 => format!("\\x{unit:02X}"),
        _ => return None,
    })
}

// Port of util.inspect's compact string-array layout, with the fixed defaults
// used above. Padding is right-aligned only for numbers, never spawn strings.
fn group_inspect_entries(
    entries: &[JsString],
    has_remaining: bool,
    indentation: usize,
    numbers: bool,
) -> Vec<JsString> {
    let widths: Vec<usize> = entries.iter().map(inspect_entry_width).collect();
    let maximum = widths.iter().copied().max().unwrap_or(0);
    let actual_maximum = maximum + 2;
    let total: usize = widths.iter().map(|width| width + 2).sum();
    if entries.len() <= 6 || actual_maximum * 3 + indentation >= 80 {
        return entries.to_vec();
    }
    if total as f64 / actual_maximum as f64 <= 5.0 && maximum > 6 {
        return entries.to_vec();
    }
    let output_length = entries.len() + usize::from(has_remaining);
    let average_bias = (actual_maximum as f64 - total as f64 / output_length as f64).sqrt();
    let biased_maximum = (actual_maximum as f64 - 3.0 - average_bias).max(1.0);
    let columns = ((2.5 * biased_maximum * entries.len() as f64).sqrt() / biased_maximum).round() as usize;
    let columns = columns
        .min(80_usize.saturating_sub(indentation) / actual_maximum)
        .min(12);
    if columns <= 1 {
        return entries.to_vec();
    }
    let column_widths: Vec<usize> = (0..columns)
        .map(|column| widths.iter().skip(column).step_by(columns).max().unwrap() + 2)
        .collect();
    entries
        .chunks(columns)
        .map(|row| inspect_row(row, &column_widths, numbers))
        .collect()
}

fn inspect_row(row: &[JsString], widths: &[usize], numbers: bool) -> JsString {
    JsString::join(
        row.iter().enumerate().map(|(column, entry)| {
            let padding = widths[column] - inspect_entry_width(entry) - 2;
            let padded = if numbers {
                js_format!("{}{}", " ".repeat(padding), entry)
            } else {
                entry.clone()
            };
            if column + 1 == row.len() {
                padded
            } else if numbers {
                padded + ", "
            } else {
                js_format!("{}, {}", entry, " ".repeat(padding))
            }
        }),
        "",
    )
}

fn inspect_entry_width(entry: &JsString) -> usize {
    char::decode_utf16(remove_colors(entry)).count()
}

/// Node `removeColors` (`/\u001b\[\d\d?m/g`) for layout widths. Uncolored inspection
/// never contains a raw ESC: `strEscape` writes it as `\x1B`.
fn remove_colors(entry: &JsString) -> Vec<u16> {
    let units = entry.units();
    let mut visible = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let sequence = color_sequence_length(&units[index..]);
        if sequence == 0 {
            visible.push(units[index]);
            index += 1;
        } else {
            index += sequence;
        }
    }
    visible
}

fn color_sequence_length(units: &[u16]) -> usize {
    let digit = |index: usize| units.get(index).is_some_and(|unit| (48..=57).contains(unit));
    if units.first() != Some(&0x1b) || units.get(1) != Some(&u16::from(b'[')) || !digit(2) {
        return 0;
    }
    let end = if digit(3) { 4 } else { 3 };
    if units.get(end) == Some(&u16::from(b'm')) {
        end + 1
    } else {
        0
    }
}

/// util.inspect `stylize` style names used by JSON-shaped console values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectStyle {
    Special,
    Number,
    Boolean,
    Undefined,
    Null,
    String,
}

/// Node `stylizeWithColor` with the default `inspect.styles`; identity without colors.
pub fn stylize(text: impl Into<JsString>, style: InspectStyle, colors: bool) -> JsString {
    let text = text.into();
    if !colors {
        return text;
    }
    let (open, close) = match style {
        InspectStyle::Special => (36, 39),
        InspectStyle::Number | InspectStyle::Boolean => (33, 39),
        InspectStyle::Undefined => (90, 39),
        InspectStyle::Null => (1, 22),
        InspectStyle::String => (32, 39),
    };
    js_format!("\u{1b}[{}m{}\u{1b}[{}m", open, text, close)
}

/// Default, non-colored util.inspect for JSON-shaped SDK console arguments.
/// Shares quoting and compact-array layout with Node IO/argument diagnostics.
pub fn inspect_console_value(value: &crate::js_json::JsValue) -> JsString {
    inspect_console_value_with_colors(value, false)
}

/// util.inspect for a console argument; `colors` follows the console stream
/// (see [`crate::node_tty::stdout_should_colorize`]).
pub fn inspect_console_value_with_colors(value: &crate::js_json::JsValue, colors: bool) -> JsString {
    inspect_console_value_at(value, 0, 0, colors)
}

/// Keep the multiline property block from Node's error inspector without the stack frames.
pub(crate) fn inspect_console_error(headline: JsString, properties: &JsObject) -> JsString {
    if properties.is_empty() {
        return headline;
    }
    let rows: Vec<_> = properties
        .iter()
        .map(|(key, value)| {
            let key = inspect_console_key(key, false);
            let value = match value {
                JsValue::Array(values) => inspect_console_array(values, 2, 1, key.len(), false),
                _ => inspect_console_value_at(value, 2, 1, false),
            };
            js_format!("{}: {}", key, value)
        })
        .collect();
    headline + " " + inspect_console_container(("{", "}"), &rows, 0, false)
}

fn inspect_console_value_at(
    value: &crate::js_json::JsValue,
    indentation: usize,
    depth: usize,
    colors: bool,
) -> JsString {
    use crate::js_json::JsValue;
    match value {
        JsValue::Null => stylize("null", InspectStyle::Null, colors),
        JsValue::Bool(value) => stylize(value.to_string().as_str(), InspectStyle::Boolean, colors),
        JsValue::Number(value) => stylize(inspect_number(*value).as_str(), InspectStyle::Number, colors),
        JsValue::String(value) => inspect_console_string(value, indentation, colors),
        JsValue::Array(values) => inspect_console_array(values, indentation, depth, 0, colors),
        JsValue::Object(values) => inspect_console_object(values, indentation, depth, colors),
    }
}

/// Node `formatNumber`: `-0` keeps its sign.
fn inspect_number(value: f64) -> String {
    if value == 0.0 && value.is_sign_negative() {
        "-0".into()
    } else {
        crate::number::js_number_to_string(value)
    }
}

/// Node `formatPrimitive`: a string longer than `breakLength - indentationLvl - 4` (and 16)
/// is split after each newline into quoted segments joined by ` +` line breaks.
fn inspect_console_string(value: &JsString, indentation: usize, colors: bool) -> JsString {
    let visible = value.slice(0, 10000);
    let inspected = if visible.len() > 16 && visible.len() + indentation + 4 > 80 {
        let separator = " +\n".to_owned() + " ".repeat(indentation + 2).as_str();
        let segments = visible
            .split_inclusive('\n')
            .map(|segment| stylize(inspect_string(&segment), InspectStyle::String, colors));
        JsString::join(segments, &separator)
    } else {
        stylize(inspect_string(&visible), InspectStyle::String, colors)
    };
    if value.len() <= 10000 {
        return inspected;
    }
    let remaining = value.len() - 10000;
    let suffix = if remaining == 1 { "character" } else { "characters" };
    js_format!("{}... {} more {}", inspected, remaining, suffix)
}

fn inspect_console_array(
    values: &[crate::js_json::JsValue],
    indentation: usize,
    depth: usize,
    key_width: usize,
    colors: bool,
) -> JsString {
    use crate::js_json::JsValue;
    if values.is_empty() {
        return "[]".into();
    }
    if depth > 2 {
        return stylize("[Array]", InspectStyle::Special, colors);
    }
    let mut entries: Vec<_> = values
        .iter()
        .take(100)
        .map(|value| inspect_console_value_at(value, indentation + 2, depth + 1, colors))
        .collect();
    let primitive = values
        .iter()
        .take(100)
        .all(|value| !matches!(value, JsValue::Object(_) | JsValue::Array(_)));
    let numbers = values.iter().take(100).all(|value| matches!(value, JsValue::Number(_)));
    let mut grouped = if primitive {
        group_inspect_entries(&entries, values.len() > 100, indentation, numbers)
    } else {
        entries.clone()
    };
    let grouped_rows = grouped.len() != entries.len();
    if values.len() > 100 {
        let remaining = values.len() - 100;
        let suffix = if remaining == 1 { "item" } else { "items" };
        let tail = js_format!("... {} more {}", remaining, suffix);
        grouped.push(tail.clone());
        entries.push(tail);
    }
    let inline = can_inspect_inline(&entries, indentation + key_width, grouped_rows);
    inspect_console_container(("[", "]"), &grouped, indentation, inline)
}

fn inspect_console_object(
    values: &crate::js_json::JsObject,
    indentation: usize,
    depth: usize,
    colors: bool,
) -> JsString {
    if values.is_empty() {
        return "{}".into();
    }
    if depth > 2 {
        return stylize("[Object]", InspectStyle::Special, colors);
    }
    let entries: Vec<_> = values
        .iter()
        .map(|(key, value)| {
            js_format!(
                "{}: {}",
                inspect_console_key(key, colors),
                inspect_console_value_at(value, indentation + 2, depth + 1, colors)
            )
        })
        .collect();
    let inline = can_inspect_inline(&entries, indentation, false);
    inspect_console_container(("{", "}"), &entries, indentation, inline)
}

fn inspect_console_key(key: &JsString, colors: bool) -> JsString {
    if is_inspect_identifier(key) {
        key.clone()
    } else {
        stylize(inspect_string(key), InspectStyle::String, colors)
    }
}

fn is_inspect_identifier(value: &JsString) -> bool {
    value
        .units()
        .iter()
        .enumerate()
        .all(|(index, unit)| matches!(*unit, 95 | 65..=90 | 97..=122) || (index > 0 && matches!(*unit, 48..=57)))
        && !value.is_empty()
}

fn can_inspect_inline(entries: &[JsString], indentation: usize, grouped: bool) -> bool {
    let width =
        entries.iter().map(|entry| remove_colors(entry).len()).sum::<usize>() + entries.len() * 2 + 2 + indentation;
    !grouped && width <= 80 && entries.iter().all(|entry| !entry.contains('\n'))
}

fn inspect_console_container(braces: (&str, &str), rows: &[JsString], indentation: usize, inline: bool) -> JsString {
    let (open, close) = braces;
    if inline {
        return js_format!("{} {} {}", open, JsString::join(rows, ", "), close);
    }
    let inner_indent = " ".repeat(indentation + 2);
    js_format!(
        "{}\n{}{}\n{}{}",
        open,
        inner_indent,
        JsString::join(rows, &format!(",\n{inner_indent}")),
        " ".repeat(indentation),
        close
    )
}
