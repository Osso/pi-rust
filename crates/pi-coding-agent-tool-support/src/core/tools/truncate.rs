//! Lossless port of coding-agent `tools/truncate.ts`; byte suffix decoding matches Node Buffer.

use serde::{Deserialize, Serialize};

use pi_agent_core::harness::utils::slice_head;
pub use pi_agent_core::harness::utils::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, GREP_MAX_LINE_LENGTH, TruncatedBy, TruncationOptions, format_size,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8_tail_window, node_utf8_len};
use pi_js_compat::number::js_slice_index;
use pi_js_compat::string::is_js_whitespace_unit;
const LF: u16 = b'\n' as u16;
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

/// Keeps complete lines from the start of the content.
pub fn truncate_head(content: impl Into<JsString>, options: TruncationOptions) -> TruncationResult {
    let content = content.into();
    let totals = Totals::new(&content);
    if totals.fit(options) {
        return untruncated_result(content, totals, options);
    }

    let mut lines = counted_lines(&content).peekable();
    let first_line_bytes = lines.peek().map_or(0, |line| node_utf8_len(line));
    if first_line_bytes as f64 > options.max_bytes {
        return empty_head_byte_result(totals, options);
    }

    let mut output = Vec::new();
    let mut output_bytes = 0;
    let mut truncated_by = TruncatedBy::Lines;
    for (index, line) in lines.enumerate() {
        let within_limit = (index as f64) < options.max_lines;
        if !within_limit {
            break;
        }
        let line_bytes = node_utf8_len(line) + usize::from(index > 0);
        if (output_bytes + line_bytes) as f64 > options.max_bytes {
            truncated_by = TruncatedBy::Bytes;
            break;
        }
        output.push(line);
        output_bytes += line_bytes;
    }

    if output.len() as f64 >= options.max_lines && output_bytes as f64 <= options.max_bytes {
        truncated_by = TruncatedBy::Lines;
    }
    truncated_result(&output, output_bytes, truncated_by, totals, options, false)
}

/// Keeps complete lines from the end of the content, or a byte-safe suffix of the final line.
pub fn truncate_tail(content: impl Into<JsString>, options: TruncationOptions) -> TruncationResult {
    let content = content.into();
    let totals = Totals::new(&content);
    if totals.fit(options) {
        return untruncated_result(content, totals, options);
    }

    select_tail(&content, totals, options)
}

/// Truncates one line by JavaScript UTF-16 slice semantics and appends the source marker.
pub fn truncate_line(line: impl Into<JsString>, max_chars: Option<f64>) -> TruncatedLine {
    let line = line.into();
    let max_chars = max_chars.unwrap_or(GREP_MAX_LINE_LENGTH as f64);
    if line.len() as f64 <= max_chars {
        return TruncatedLine {
            text: line,
            was_truncated: false,
        };
    }
    TruncatedLine {
        text: slice_head(line, max_chars) + TRUNCATION_MARKER,
        was_truncated: true,
    }
}

#[derive(Debug, Clone, Copy)]
struct Totals {
    lines: usize,
    bytes: usize,
    ends_with_lf: bool,
}

impl Totals {
    fn new(content: &JsString) -> Self {
        let ends_with_lf = content.units().last() == Some(&LF);
        let newlines = content.units().iter().filter(|&&unit| unit == LF).count();
        Self {
            lines: newlines + usize::from(!content.is_empty() && !ends_with_lf),
            bytes: node_utf8_len(content.units()),
            ends_with_lf,
        }
    }

    fn fit(self, options: TruncationOptions) -> bool {
        let bytes_without_final_lf = self.bytes.saturating_sub(usize::from(self.ends_with_lf));
        self.lines as f64 <= options.max_lines && bytes_without_final_lf as f64 <= options.max_bytes
    }
}

fn select_tail(content: &JsString, totals: Totals, options: TruncationOptions) -> TruncationResult {
    let mut output: Vec<&[u16]> = Vec::new();
    let partial;
    let mut output_bytes = 0;
    let mut truncated_by = TruncatedBy::Lines;
    let mut last_line_partial = false;
    for line in counted_lines(content).rev() {
        let within_limit = (output.len() as f64) < options.max_lines;
        if !within_limit {
            break;
        }
        let line_byte_count = node_utf8_len(line);
        let separator_bytes = usize::from(!output.is_empty());
        let line_bytes = line_byte_count + separator_bytes;
        if (output_bytes + line_bytes) as f64 > options.max_bytes {
            truncated_by = TruncatedBy::Bytes;
            let remaining_bytes = options.max_bytes - output_bytes as f64 - separator_bytes as f64;
            let only_blank_lines_follow = !is_blank(line) && output.iter().all(|after| is_blank(after));
            if output.is_empty() || (only_blank_lines_follow && remaining_bytes > 0.0) {
                let (suffix, suffix_bytes) = truncate_string_to_bytes_from_end(line, line_byte_count, remaining_bytes);
                partial = suffix;
                output_bytes += separator_bytes + suffix_bytes;
                output.push(partial.units());
                last_line_partial = true;
            }
            break;
        }
        output.push(line);
        output_bytes += line_bytes;
    }

    if output.len() as f64 >= options.max_lines && output_bytes as f64 <= options.max_bytes {
        truncated_by = TruncatedBy::Lines;
    }
    output.reverse();
    truncated_result(&output, output_bytes, truncated_by, totals, options, last_line_partial)
}

fn is_blank(line: &[u16]) -> bool {
    line.iter().copied().all(is_js_whitespace_unit)
}

fn counted_lines(content: &JsString) -> impl DoubleEndedIterator<Item = &[u16]> {
    content
        .units()
        .split_inclusive(|unit| *unit == LF)
        .map(|line| line.strip_suffix(&[LF]).unwrap_or(line))
}

fn untruncated_result(content: JsString, totals: Totals, options: TruncationOptions) -> TruncationResult {
    TruncationResult {
        content,
        truncated: false,
        truncated_by: None,
        total_lines: totals.lines,
        total_bytes: totals.bytes,
        output_lines: totals.lines,
        output_bytes: totals.bytes,
        last_line_partial: false,
        first_line_exceeds_limit: false,
        max_lines: options.max_lines,
        max_bytes: options.max_bytes,
    }
}

fn empty_head_byte_result(totals: Totals, options: TruncationOptions) -> TruncationResult {
    TruncationResult {
        content: JsString::default(),
        truncated: true,
        truncated_by: Some(TruncatedBy::Bytes),
        total_lines: totals.lines,
        total_bytes: totals.bytes,
        output_lines: 0,
        output_bytes: 0,
        last_line_partial: false,
        first_line_exceeds_limit: true,
        max_lines: options.max_lines,
        max_bytes: options.max_bytes,
    }
}

fn truncated_result(
    lines: &[&[u16]],
    output_bytes: usize,
    truncated_by: TruncatedBy,
    totals: Totals,
    options: TruncationOptions,
    last_line_partial: bool,
) -> TruncationResult {
    let output_lines = lines.len();
    TruncationResult {
        content: JsString::from_utf16(lines.join(&LF)),
        truncated: true,
        truncated_by: Some(truncated_by),
        total_lines: totals.lines,
        total_bytes: totals.bytes,
        output_lines,
        output_bytes,
        last_line_partial,
        first_line_exceeds_limit: false,
        max_lines: options.max_lines,
        max_bytes: options.max_bytes,
    }
}

fn truncate_string_to_bytes_from_end(value: &[u16], total_bytes: usize, max_bytes: f64) -> (JsString, usize) {
    if total_bytes as f64 <= max_bytes {
        return (JsString::from_utf16(value.to_vec()), total_bytes);
    }
    // Compute the source's Buffer offset before narrowing the encoded window.
    let start = total_bytes as f64 - max_bytes;
    let keep = total_bytes - js_slice_index(start, total_bytes);
    let encoded = encode_node_utf8_tail_window(value, keep);
    let mut offset = encoded.len() - keep;
    if start.fract() == 0.0 {
        while !encoded.is_char_boundary(offset) {
            offset += 1;
        }
    }
    let suffix = String::from_utf8_lossy(&encoded.as_bytes()[offset..]);
    (suffix.as_ref().into(), suffix.len())
}
