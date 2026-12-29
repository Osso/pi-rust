//! Edit failure messages: empty old text, not found, duplicate matches with line contexts, and no change.

use super::*;
use pi_js_compat::string::is_js_whitespace_unit;
use pi_js_compat::unicode::{LINE_FEED, is_high_surrogate, is_low_surrogate};

pub fn empty_old_text_error(path: impl Into<JsString>, edit_index: usize, total_edits: usize) -> EditError {
    let path = path.into();
    let path = &path;

    let prefix = if total_edits == 1 {
        "oldText must not be empty in ".to_owned()
    } else {
        format!("edits[{edit_index}].oldText must not be empty in ")
    };
    EditError::new(JsString::from(prefix) + path + ".")
}

pub(super) fn not_found_error(
    path: &JsString,
    edit_index: usize,
    total_edits: usize,
    content: &JsString,
    old_text: &JsString,
) -> EditError {
    let message = if total_edits == 1 {
        JsString::from("Could not find the exact text in ")
            + path
            + ". The old text must match exactly including all whitespace and newlines."
    } else {
        JsString::from(format!("Could not find edits[{edit_index}] in "))
            + path
            + ". The oldText must match exactly including all whitespace and newlines."
    };
    EditError::new(message + format_reformatted_match(content, old_text))
}

/// The units that a code formatter keeps, with their offsets: no whitespace and no commas.
fn units_kept_by_formatters(text: &JsString) -> (Vec<usize>, Vec<u16>) {
    text.units()
        .iter()
        .enumerate()
        .filter(|(_, unit)| !is_js_whitespace_unit(**unit) && **unit != u16::from(b','))
        .map(|(offset, unit)| (offset, *unit))
        .unzip()
}

/// Shows the current text when the old text occurs once with other whitespace or commas.
fn format_reformatted_match(content: &JsString, old_text: &JsString) -> JsString {
    let (offsets, content_units) = units_kept_by_formatters(content);
    let (_, old_units) = units_kept_by_formatters(old_text);
    if old_units.is_empty() {
        return JsString::default();
    }
    let mut matches = content_units
        .windows(old_units.len())
        .enumerate()
        .filter(|(_, window)| *window == old_units);
    let (Some((first, _)), None) = (matches.next(), matches.next()) else {
        return JsString::default();
    };
    let start = offsets[first];
    let last = offsets[first + old_units.len() - 1];
    let start_line = line_number_at_offset(content, start);
    let end_line = line_number_at_offset(content, last);
    JsString::from(format!(
        "\n\nLines {start_line}-{end_line} have this text with other whitespace or commas:\n"
    )) + format_reformatted_excerpt(content, start, last + 1)
}

fn format_reformatted_excerpt(content: &JsString, start: usize, end: usize) -> JsString {
    let units = content.units();
    let limit = DEFAULT_CONTEXT_LINE_MAX_LENGTH;
    // Inspect one extra unit on each side to detect omitted text and split pairs.
    let left = start.saturating_sub(limit + 1);
    let right = (end + limit + 1).min(units.len());
    let is_line_feed = |&unit: &u16| unit == LINE_FEED;
    let leading = units[left..start].rsplit(is_line_feed).next().unwrap_or_default();
    let trailing = units[end..right].split(is_line_feed).next().unwrap_or_default();
    let omit_leading = leading.len() > limit;
    let omit_trailing = trailing.len() > limit;
    let mut excerpt_start = start - leading.len().min(limit);
    let mut excerpt_end = end + trailing.len().min(limit);
    if omit_leading && splits_surrogate_pair(units, excerpt_start) {
        excerpt_start += 1;
    }
    if omit_trailing && splits_surrogate_pair(units, excerpt_end) {
        excerpt_end -= 1;
    }
    let prefix = if omit_leading { "…" } else { "" };
    let suffix = if omit_trailing { "…" } else { "" };
    JsString::from(prefix) + content.slice(excerpt_start, excerpt_end) + suffix
}

fn splits_surrogate_pair(units: &[u16], boundary: usize) -> bool {
    is_high_surrogate(units[boundary - 1]) && is_low_surrogate(units[boundary])
}

const DEFAULT_DUPLICATE_CONTEXT_MATCHES: usize = 5;
const DEFAULT_DUPLICATE_CONTEXT_LINES: usize = 2;
const DEFAULT_CONTEXT_LINE_MAX_LENGTH: usize = 160;

fn line_number_at_offset(content: &JsString, offset: usize) -> usize {
    content.units()[..offset.min(content.len())]
        .iter()
        .filter(|unit| **unit == LINE_FEED)
        .count()
        + 1
}

fn truncate_context_line(line: &JsString) -> JsString {
    if line.len() <= DEFAULT_CONTEXT_LINE_MAX_LENGTH {
        line.clone()
    } else {
        line.slice(0, DEFAULT_CONTEXT_LINE_MAX_LENGTH - 1) + "…"
    }
}

fn pad_left(value: usize, width: usize) -> String {
    format!("{value:>width$}")
}

fn format_duplicate_match_block(
    content: &JsString,
    lines: &[JsString],
    ordinal: usize,
    index: usize,
    length: usize,
) -> JsString {
    let start_line = line_number_at_offset(content, index);
    let end_line = line_number_at_offset(content, index + length.saturating_sub(1));
    let first_context_line = start_line.saturating_sub(DEFAULT_DUPLICATE_CONTEXT_LINES).max(1);
    let last_context_line = (end_line + DEFAULT_DUPLICATE_CONTEXT_LINES).min(lines.len());
    let line_number_width = lines.len().to_string().len();
    let context = (first_context_line..=last_context_line).map(|line_number| {
        let marker = if line_number >= start_line && line_number <= end_line {
            ">"
        } else {
            " "
        };
        let padded = pad_left(line_number, line_number_width);
        let text = lines.get(line_number - 1).cloned().unwrap_or_default();
        JsString::from(format!("{marker} {padded}: ")) + truncate_context_line(&text)
    });
    JsString::from(format!("{}) line {start_line}\n", ordinal + 1)) + JsString::join(context, "\n")
}

fn format_duplicate_match_contexts(content: &JsString, old_text: &JsString) -> JsString {
    let occurrences = find_text_occurrences(content, old_text);
    if occurrences.is_empty() {
        return JsString::default();
    }
    let mut lines = content.split('\n').collect::<Vec<_>>();
    if lines.len() > 1 && lines.last().is_some_and(JsString::is_empty) {
        lines.pop();
    }
    let blocks = occurrences
        .iter()
        .take(DEFAULT_DUPLICATE_CONTEXT_MATCHES)
        .enumerate()
        .map(|(ordinal, (index, length))| format_duplicate_match_block(content, &lines, ordinal, *index, *length));
    let omitted_count = occurrences.len().saturating_sub(DEFAULT_DUPLICATE_CONTEXT_MATCHES);
    let omitted = if omitted_count > 0 {
        format!("\n... {omitted_count} more match(es) omitted.")
    } else {
        String::new()
    };
    JsString::from("\n\nDuplicate match context:\n") + JsString::join(blocks, "\n\n") + omitted
}

pub(super) fn duplicate_error(
    path: &JsString,
    edit_index: usize,
    total_edits: usize,
    occurrences: usize,
    content: &JsString,
    old_text: &JsString,
) -> EditError {
    let context = format_duplicate_match_contexts(content, old_text);
    if total_edits == 1 {
        EditError::new(
            JsString::from(format!("Found {occurrences} occurrences of the text in "))
                + path
                + ". The text must be unique. Please provide more context to make it unique."
                + context,
        )
    } else {
        EditError::new(
            JsString::from(format!("Found {occurrences} occurrences of edits[{edit_index}] in "))
                + path
                + ". Each oldText must be unique. Please provide more context to make it unique."
                + context,
        )
    }
}

pub fn no_change_error(path: impl Into<JsString>, total_edits: usize) -> EditError {
    let path = path.into();
    let path = &path;

    if total_edits == 1 {
        EditError::new(
            JsString::from("No changes made to ")
                + path
                + ". The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected.",
        )
    } else {
        EditError::new(JsString::from("No changes made to ") + path + ". The replacements produced identical content.")
    }
}
