//! ANSI-aware text measurement, wrapping, truncation, and slicing.
//!
//! Ported from `packages/tui/src/utils.ts`. Grapheme segmentation uses the
//! Unicode 17.0 tables of `unicode-segmentation`; character-property and emoji
//! tables are generated in `unicode_tables.rs` from the same Unicode version.

use crate::paste_control_keys::is_terminal_control_unit;
use crate::text_units::{grapheme_ranges, scalar_values};
use pi_js_compat::js_json::JsString;

use crate::unicode_tables::{east_asian_width, is_cjk_break, is_leading_non_printing, is_rgi_emoji, is_zero_width};
use pi_js_compat::string::is_js_whitespace_char;
use pi_js_compat::unicode::{
    LINE_FEED, LINE_SEPARATOR, PARAGRAPH_SEPARATOR, REGIONAL_INDICATORS, SPACE, TAB, is_high_surrogate,
    is_low_surrogate,
};
use std::ops::RangeInclusive;

// Blocks whose code points may start an emoji presentation sequence.
const SUPPLEMENTARY_SYMBOL_BLOCKS: RangeInclusive<u32> = 0x1F000..=0x1FBFF;
const MISCELLANEOUS_TECHNICAL: RangeInclusive<u32> = 0x2300..=0x23FF;
const MISCELLANEOUS_SYMBOLS_AND_DINGBATS: RangeInclusive<u32> = 0x2600..=0x27BF;
const STARS_AND_LARGE_CIRCLES: RangeInclusive<u32> = 0x2B50..=0x2B55;
const EMOJI_PRESENTATION_SELECTOR: u16 = 0xFE0F;
const HALFWIDTH_AND_FULLWIDTH_FORMS: RangeInclusive<u32> = 0xFF00..=0xFFEF;

// Thai and Lao SARA AM and the two-unit sequences terminals render them as.
const THAI_SARA_AM: u16 = 0x0E33;
const THAI_NIKHAHIT: u16 = 0x0E4D;
const THAI_SARA_AA: u16 = 0x0E32;
const LAO_VOWEL_SIGN_AM: u16 = 0x0EB3;
const LAO_NIGGAHITA: u16 = 0x0ECD;
const LAO_VOWEL_SIGN_AA: u16 = 0x0EB2;

mod ansi_tracker;
mod slice;
mod truncate;
mod wrap;
use ansi_tracker::{
    AnsiCodeTracker, extract_ansi_codes, format_osc8_close, parse_osc8_hyperlink, parse_osc8_url,
    update_tracker_from_text,
};
use slice::parse_sgr_number;

pub use slice::{apply_background_to_line, extract_segments, slice_by_column, slice_with_width};
pub use truncate::{truncate_to_width, truncate_to_width_with};
pub use wrap::wrap_text_with_ansi;
pub(crate) use wrap::wrap_text_with_ansi_signed;

/// An extracted terminal escape sequence and its UTF-16 code-unit length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiCode {
    pub code: JsString,
    pub length: usize,
}

/// Terminal-cell range occupied by a grapheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphemeCellRange {
    pub start: usize,
    pub end: usize,
}

/// Visible text extracted from a column range, plus its width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceWithWidth {
    pub text: JsString,
    pub width: usize,
}

/// "Before" and "after" segments extracted around an overlay region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segments {
    pub before: JsString,
    pub before_width: usize,
    pub after: JsString,
    pub after_width: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Osc8Terminator {
    Bel,
    St,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveHyperlink {
    params: JsString,
    url: JsString,
    terminator: Osc8Terminator,
}

/// Extract an ANSI, OSC, or APC sequence at a UTF-16 unit offset.
pub fn extract_ansi_code(value: impl Into<JsString>, pos: usize) -> Option<AnsiCode> {
    ansi_code_at(&value.into(), pos)
}

pub(crate) fn ansi_code_at(value: &JsString, pos: usize) -> Option<AnsiCode> {
    let end = ansi_end_at(value.units(), pos)?;
    Some(AnsiCode {
        code: value.slice(pos, end),
        length: end - pos,
    })
}

fn ansi_end_at(units: &[u16], pos: usize) -> Option<usize> {
    if units.get(pos) != Some(&0x1b) {
        return None;
    }

    match units.get(pos + 1) {
        Some(0x5b) => {
            let mut end = pos + 2;
            while let Some(byte) = units.get(end) {
                if matches!(byte, 0x6d | 0x47 | 0x4b | 0x48 | 0x4a) {
                    return Some(end + 1);
                }
                end += 1;
            }
            None
        }
        Some(0x5d) | Some(0x5f) => terminated_escape_end(units, pos + 2),
        _ => None,
    }
}

fn terminated_escape_end(units: &[u16], mut end: usize) -> Option<usize> {
    while let Some(byte) = units.get(end) {
        if *byte == 0x07 {
            return Some(end + 1);
        }
        if *byte == 0x1b && units.get(end + 1) == Some(&0x5c) {
            return Some(end + 2);
        }
        end += 1;
    }
    None
}

/// Unrecognized ESC units remain part of the visible text run.
fn text_run_end(units: &[u16], start: usize) -> usize {
    units[start..]
        .iter()
        .enumerate()
        .find(|(offset, unit)| **unit == 0x1b && ansi_end_at(units, start + offset).is_some())
        .map_or(units.len(), |(offset, _)| start + offset)
}

fn next_char_len(value: &JsString, index: usize) -> usize {
    let units = value.units();
    let high = is_high_surrogate(units[index]);
    let low = units.get(index + 1).is_some_and(|unit| is_low_surrogate(*unit));
    if high && low { 2 } else { 1 }
}

fn is_printable_ascii(value: &JsString) -> bool {
    value.units().iter().all(|unit| (0x20..=0x7e).contains(unit))
}

fn is_zero_width_segment(units: &[u16]) -> bool {
    !units.is_empty() && char::decode_utf16(units.iter().copied()).all(|value| value.map_or(true, is_zero_width))
}

fn could_be_emoji(segment: &[u16]) -> bool {
    let Some(first) = char::decode_utf16(segment.iter().copied()).find_map(Result::ok) else {
        return false;
    };
    let code_point = first as u32;
    SUPPLEMENTARY_SYMBOL_BLOCKS.contains(&code_point)
        || MISCELLANEOUS_TECHNICAL.contains(&code_point)
        || MISCELLANEOUS_SYMBOLS_AND_DINGBATS.contains(&code_point)
        || STARS_AND_LARGE_CIRCLES.contains(&code_point)
        || segment.len() > 2
        || segment.contains(&EMOJI_PRESENTATION_SELECTOR)
}

/// Terminal width of one grapheme cluster.
fn grapheme_width(segment: &[u16]) -> usize {
    if matches!(segment, [0x20..=0x7e]) {
        return 1;
    }
    if segment == [u16::from(b'\t')] {
        return 3;
    }

    if is_zero_width_segment(segment) {
        return 0;
    }

    if could_be_emoji(segment) && String::from_utf16(segment).is_ok_and(|scalar| is_rgi_emoji(&scalar)) {
        return 2;
    }

    let mut scalars = char::decode_utf16(segment.iter().copied()).filter_map(Result::ok);
    let Some(first) = scalars.find(|character| !is_leading_non_printing(*character)) else {
        return 0;
    };

    let code_point = first as u32;
    if REGIONAL_INDICATORS.contains(&code_point) {
        return 2;
    }

    let mut width = east_asian_width(first);
    // Slice one UTF-16 unit from the original segment, not its stripped base.
    for value in char::decode_utf16(segment[1..].iter().copied()).filter_map(Result::ok) {
        let next = value as u32;
        if HALFWIDTH_AND_FULLWIDTH_FORMS.contains(&next) {
            width += east_asian_width(value);
        } else if next == u32::from(THAI_SARA_AM) || next == u32::from(LAO_VOWEL_SIGN_AM) {
            width += 1;
        }
    }

    width
}

fn measured_graphemes(units: &[u16]) -> impl Iterator<Item = (&[u16], usize)> {
    grapheme_ranges(units).map(|(start, end)| {
        let segment = &units[start..end];
        (segment, grapheme_width(segment))
    })
}

fn grapheme_widths(units: &[u16]) -> impl Iterator<Item = usize> {
    measured_graphemes(units).map(|(_, width)| width)
}

/// Calculate the visible width of a string in terminal columns.
pub fn visible_width(value: impl Into<JsString>) -> usize {
    let value = value.into();
    if value.is_empty() {
        return 0;
    }
    if is_printable_ascii(&value) {
        return value.len();
    }

    let expanded = if value.units().contains(&u16::from(b'\t')) {
        value.replace("\t", "   ")
    } else {
        value
    };
    let clean = strip_terminal_sequences(expanded);

    grapheme_widths(clean.units()).sum()
}

/// Replace C0, DEL and C1 control characters with spaces, so stored text such as a session name
/// cannot start a terminal control sequence when it is displayed.
pub fn blank_control_characters(value: &JsString) -> JsString {
    blank_controls(value, ControlBlanking::ControlsOnly)
}

/// Like [`blank_control_characters`], but keep line feeds for multi-line text.
pub fn blank_control_characters_keeping_line_feeds(value: &JsString) -> JsString {
    blank_controls(value, ControlBlanking::KeepLineFeeds)
}

/// Like [`blank_control_characters`], but also blank U+2028 and U+2029.
pub fn blank_control_characters_and_line_separators(value: &JsString) -> JsString {
    blank_controls(value, ControlBlanking::IncludeLineSeparators)
}

enum ControlBlanking {
    ControlsOnly,
    KeepLineFeeds,
    IncludeLineSeparators,
}

fn blank_controls(value: &JsString, mode: ControlBlanking) -> JsString {
    JsString::from_utf16(
        value
            .units()
            .iter()
            .map(|&unit| match unit {
                LINE_FEED if matches!(mode, ControlBlanking::KeepLineFeeds) => unit,
                LINE_SEPARATOR | PARAGRAPH_SEPARATOR if matches!(mode, ControlBlanking::IncludeLineSeparators) => SPACE,
                _ if is_terminal_control_unit(unit) => SPACE,
                _ => unit,
            })
            .collect(),
    )
}

/// Remove ANSI, OSC, and APC control sequences while preserving visible text.
pub fn strip_terminal_sequences(value: impl Into<JsString>) -> JsString {
    let value = value.into();
    let units = value.units();
    let mut result = Vec::new();
    let mut scan = 0;
    let mut visible_start = 0;
    while let Some(offset) = units[scan..].iter().position(|&unit| unit == 0x1b) {
        let escape = scan + offset;
        if let Some(end) = ansi_end_at(units, escape) {
            result.extend_from_slice(&units[visible_start..escape]);
            scan = end;
            visible_start = scan;
        } else {
            scan = escape + 1;
        }
    }
    if visible_start == 0 {
        return value;
    }
    result.extend_from_slice(&units[visible_start..]);
    JsString::from_utf16(result)
}

/// Return the terminal-cell range occupied by the grapheme at a visible column.
pub fn get_grapheme_cell_range(line: impl Into<JsString>, column: usize) -> Option<GraphemeCellRange> {
    let line = &line.into();
    let mut current_col = 0;
    let mut index = 0;
    while index < line.len() {
        if let Some(ansi) = ansi_code_at(line, index) {
            index += ansi.length;
            continue;
        }

        let text_end = text_run_end(line.units(), index);

        for width in grapheme_widths(&line.units()[index..text_end]) {
            if width > 0 && column >= current_col && column < current_col + width {
                return Some(GraphemeCellRange {
                    start: current_col,
                    end: current_col + width,
                });
            }
            current_col += width;
        }
        index = text_end;
    }
    None
}

/// Return the OSC 8 hyperlink covering a visible terminal column.
pub fn get_osc8_link_at_column(line: impl Into<JsString>, column: usize) -> Option<JsString> {
    let line = &line.into();
    let mut active_url = None;
    let mut current_col = 0;
    let mut index = 0;
    while index < line.len() {
        if let Some(ansi) = ansi_code_at(line, index) {
            match parse_osc8_url(&ansi.code) {
                Some(Some(url)) => active_url = Some(url),
                Some(None) => active_url = None,
                None => {}
            }
            index += ansi.length;
            continue;
        }

        let text_end = text_run_end(line.units(), index);

        for width in grapheme_widths(&line.units()[index..text_end]) {
            if column >= current_col && column < current_col + width {
                return active_url;
            }
            current_col += width;
        }
        index = text_end;
    }
    None
}

/// Normalize visible text for terminal output without changing ANSI payloads.
pub fn normalize_terminal_output(value: impl Into<JsString>) -> JsString {
    let value = value.into();
    let mut normalized = Vec::with_capacity(value.units().len());
    normalize_terminal_units_into(value.units(), &mut normalized);
    JsString::from_utf16(normalized)
}

/// [`normalize_terminal_output`] for UTF-16 units, appending to `out` without allocating per escape code.
pub(crate) fn normalize_terminal_units_into(units: &[u16], out: &mut Vec<u16>) {
    // Only tabs and Thai/Lao SARA AM change; most lines contain none and copy as is.
    if !units
        .iter()
        .any(|unit| matches!(*unit, TAB | THAI_SARA_AM | LAO_VOWEL_SIGN_AM))
    {
        out.extend_from_slice(units);
        return;
    }
    let mut index = 0;
    while index < units.len() {
        if let Some(end) = ansi_end_at(units, index) {
            out.extend_from_slice(&units[index..end]);
            index = end;
            continue;
        }
        match units[index] {
            TAB => out.extend([SPACE, SPACE, SPACE]),
            THAI_SARA_AM => out.extend([THAI_NIKHAHIT, THAI_SARA_AA]),
            LAO_VOWEL_SIGN_AM => out.extend([LAO_NIGGAHITA, LAO_VOWEL_SIGN_AA]),
            unit => out.push(unit),
        }
        index += 1;
    }
}

/// Check if a character is whitespace (ECMAScript `\s`).
pub fn is_whitespace_char(value: impl Into<JsString>) -> bool {
    let value = &value.into();
    scalar_values(value).any(is_js_whitespace_char)
}

const PUNCTUATION: &str = "(){}[]<>.,;:'\"!?+-=*/\\|&%^$#@~`";

pub(crate) fn is_punctuation_char_value(character: char) -> bool {
    PUNCTUATION.contains(character)
}
