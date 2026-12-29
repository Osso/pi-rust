//! Truncation: UTF-16 text, Node UTF-8 byte accounting.

use serde::{Deserialize, Serialize};

/// Default maximum number of output lines.
pub const DEFAULT_MAX_LINES: usize = 2_000;
/// Default maximum number of output bytes.
pub const DEFAULT_MAX_BYTES: usize = 10 * 1024;
/// Default UTF-16 code-unit limit for a grep match line.
pub const GREP_MAX_LINE_LENGTH: usize = 500;

const KIBIBYTE: usize = 1024;
const MEBIBYTE: usize = KIBIBYTE * KIBIBYTE;
const HIGH_SURROGATE_START: u16 = 0xd800;
const HIGH_SURROGATE_END: u16 = 0xdbff;

/// Line and byte limits applied by head and tail truncation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruncationOptions {
    pub max_lines: f64,
    pub max_bytes: f64,
}

impl Default for TruncationOptions {
    fn default() -> Self {
        Self {
            max_lines: DEFAULT_MAX_LINES as f64,
            max_bytes: DEFAULT_MAX_BYTES as f64,
        }
    }
}

/// Identifies the limit that truncated output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TruncatedBy {
    Lines,
    Bytes,
}

use pi_js_compat::js_json::{JsString, encode_node_utf8_tail_window, node_utf8_len};
const TRUNCATION_MARKER: &str = "... [truncated]";

/// Truncated output and source-compatible metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TruncationResult {
    pub content: JsString,
    pub truncated: bool,
    pub truncated_by: Option<TruncatedBy>,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub output_lines: usize,
    pub output_bytes: usize,
    pub last_line_partial: bool,
    pub first_line_exceeds_limit: bool,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub max_lines: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub max_bytes: f64,
}

/// Single-line truncation result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedLine {
    pub text: JsString,
    pub was_truncated: bool,
}

impl TruncatedLine {
    /// Marks an excerpt that omits part of the original line.
    pub fn with_omission(text: JsString) -> Self {
        Self {
            text: text + TRUNCATION_MARKER,
            was_truncated: true,
        }
    }
}

/// Formats the full JavaScript number domain.
pub fn format_size(bytes: f64) -> String {
    use pi_js_compat::number::{js_number_to_string, to_fixed};
    if bytes < KIBIBYTE as f64 {
        return format!("{}B", js_number_to_string(bytes));
    }
    if bytes < MEBIBYTE as f64 {
        return format!("{}KB", to_fixed(bytes / KIBIBYTE as f64, 1));
    }
    format!("{}MB", to_fixed(bytes / MEBIBYTE as f64, 1))
}

/// Keeps complete lines from the start of the content.
pub fn truncate_head(content: impl Into<JsString>, options: TruncationOptions) -> TruncationResult {
    let content = content.into();
    let totals = Totals::new(&content);
    if totals.fits_limits(&content, options) {
        return TruncationResult::untruncated(content, totals.lines, totals.bytes, options);
    }
    let mut lines = counted_lines(&content).peekable();
    if lines.peek().map_or(0, |line| node_utf8_len(line)) as f64 > options.max_bytes {
        return TruncationResult::first_line_exceeds_bytes(totals.lines, totals.bytes, options);
    }
    let selected = select_lines(lines, options);
    let prefix = content.slice(0, selected.units);
    selected.into_result(prefix, totals, options)
}

/// Keeps complete lines from the end of the content, or a byte-safe suffix of the final line.
pub fn truncate_tail(content: impl Into<JsString>, options: TruncationOptions) -> TruncationResult {
    let content = content.into();
    let totals = Totals::new(&content);
    if totals.fits_limits(&content, options) {
        return TruncationResult::untruncated(content, totals.lines, totals.bytes, options);
    }
    let mut lines = counted_lines(&content).rev().peekable();
    let last_line = lines.peek().copied();
    let mut selected = select_lines(lines, options);
    if selected.lines == 0 && selected.truncated_by == TruncatedBy::Bytes {
        let line = last_line.expect("byte overflow requires a line");
        let (partial, bytes) = truncate_string_to_bytes_from_end(line, options.max_bytes);
        selected.lines = 1;
        selected.bytes = bytes;
        selected.last_line_partial = true;
        return selected.into_result(partial, totals, options);
    }
    let end = content.len() - usize::from(content.units().last() == Some(&LF));
    let suffix = content.slice(end - selected.units, end);
    selected.into_result(suffix, totals, options)
}

/// Applies the source UTF-16 slice limit and appends the truncation marker.
pub fn truncate_line(line: impl Into<JsString>, max_chars: Option<f64>) -> TruncatedLine {
    let line = line.into();
    let max_chars = max_chars.unwrap_or(GREP_MAX_LINE_LENGTH as f64);
    if line.len() as f64 <= max_chars {
        return TruncatedLine {
            text: line,
            was_truncated: false,
        };
    }
    TruncatedLine::with_omission(slice_head(line, max_chars))
}

/// Returns the first `max_units` UTF-16 units without splitting a valid surrogate pair.
pub fn slice_head(text: impl Into<JsString>, max_units: f64) -> JsString {
    let text = text.into();
    let end = slice_head_end(&text, max_units);
    text.slice(0, slice_end(text.len(), end))
}

fn slice_head_end(text: &JsString, max_units: f64) -> f64 {
    if !max_units.is_finite() || max_units < 1.0 || max_units.fract() != 0.0 {
        return max_units;
    }

    let last_included_unit = (max_units as usize).saturating_sub(1);
    let cuts_after_high_surrogate = text
        .units()
        .get(last_included_unit)
        .is_some_and(|unit| (HIGH_SURROGATE_START..=HIGH_SURROGATE_END).contains(unit));
    if cuts_after_high_surrogate {
        max_units - 1.0
    } else {
        max_units
    }
}

#[derive(Debug, Clone, Copy)]
struct Totals {
    lines: usize,
    bytes: usize,
}

impl Totals {
    fn new(content: &JsString) -> Self {
        let newlines = content.units().iter().filter(|&&unit| unit == LF).count();
        Self {
            lines: newlines + usize::from(!content.is_empty() && content.units().last() != Some(&LF)),
            bytes: node_utf8_len(content.units()),
        }
    }

    fn fits_limits(self, content: &JsString, options: TruncationOptions) -> bool {
        let bytes_without_final_newline = if content.units().last() == Some(&u16::from(b'\n')) {
            self.bytes.saturating_sub(1)
        } else {
            self.bytes
        };
        self.lines as f64 <= options.max_lines && bytes_without_final_newline as f64 <= options.max_bytes
    }
}

const LF: u16 = b'\n' as u16;

/// Splits content into lines without their LF terminators; a final LF does not start another line.
pub fn counted_lines(content: &JsString) -> impl DoubleEndedIterator<Item = &[u16]> {
    content
        .units()
        .split_inclusive(|unit| *unit == LF)
        .map(|line| line.strip_suffix(&[LF]).unwrap_or(line))
}

struct LineSelection {
    lines: usize,
    units: usize,
    bytes: usize,
    truncated_by: TruncatedBy,
    last_line_partial: bool,
}

fn select_lines<'a>(lines: impl Iterator<Item = &'a [u16]>, options: TruncationOptions) -> LineSelection {
    let mut selected = LineSelection {
        lines: 0,
        units: 0,
        bytes: 0,
        truncated_by: TruncatedBy::Lines,
        last_line_partial: false,
    };
    for line in lines {
        if selected.lines as f64 >= options.max_lines {
            break;
        }
        let separator = usize::from(selected.lines != 0);
        let bytes = node_utf8_len(line) + separator;
        if (selected.bytes + bytes) as f64 > options.max_bytes {
            selected.truncated_by = TruncatedBy::Bytes;
            break;
        }
        selected.bytes += bytes;
        selected.units += line.len() + separator;
        selected.lines += 1;
    }
    selected
}

impl LineSelection {
    fn into_result(self, content: JsString, totals: Totals, options: TruncationOptions) -> TruncationResult {
        let truncated_by = if self.lines as f64 >= options.max_lines && self.bytes as f64 <= options.max_bytes {
            TruncatedBy::Lines
        } else {
            self.truncated_by
        };
        TruncationResult {
            content,
            truncated: true,
            truncated_by: Some(truncated_by),
            total_lines: totals.lines,
            total_bytes: totals.bytes,
            output_lines: self.lines,
            output_bytes: self.bytes,
            last_line_partial: self.last_line_partial,
            first_line_exceeds_limit: false,
            max_lines: options.max_lines,
            max_bytes: options.max_bytes,
        }
    }
}

impl TruncationResult {
    /// Result for content that fits both limits.
    pub fn untruncated(content: JsString, total_lines: usize, total_bytes: usize, options: TruncationOptions) -> Self {
        Self {
            content,
            truncated: false,
            truncated_by: None,
            total_lines,
            total_bytes,
            output_lines: total_lines,
            output_bytes: total_bytes,
            last_line_partial: false,
            first_line_exceeds_limit: false,
            max_lines: options.max_lines,
            max_bytes: options.max_bytes,
        }
    }

    /// Empty head result when the first line alone exceeds the byte limit.
    pub fn first_line_exceeds_bytes(total_lines: usize, total_bytes: usize, options: TruncationOptions) -> Self {
        Self {
            content: JsString::default(),
            truncated: true,
            truncated_by: Some(TruncatedBy::Bytes),
            total_lines,
            total_bytes,
            output_lines: 0,
            output_bytes: 0,
            last_line_partial: false,
            first_line_exceeds_limit: true,
            max_lines: options.max_lines,
            max_bytes: options.max_bytes,
        }
    }
}

fn slice_end(length: usize, end: f64) -> usize {
    let integer = end.trunc();
    if integer < 0.0 {
        length.saturating_sub((-integer) as usize)
    } else {
        (integer as usize).min(length)
    }
}

fn truncate_string_to_bytes_from_end(value: &[u16], max_bytes: f64) -> (JsString, usize) {
    if max_bytes <= 0.0 {
        return (JsString::default(), 0);
    }
    let max_bytes = max_bytes as usize;
    let encoded = encode_node_utf8_tail_window(value, max_bytes);
    if encoded.len() <= max_bytes {
        return (JsString::from_utf16(value.to_vec()), encoded.len());
    }
    let mut start = encoded.len() - max_bytes;
    while start < encoded.len() && !encoded.is_char_boundary(start) {
        start += 1;
    }
    (encoded[start..].into(), encoded.len() - start)
}
