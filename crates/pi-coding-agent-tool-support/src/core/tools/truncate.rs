//! Lossless port of coding-agent `tools/truncate.ts`; byte suffix decoding matches Node Buffer.

use serde::{Deserialize, Serialize};

use pi_agent_core::harness::utils::slice_head;
pub use pi_agent_core::harness::utils::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, GREP_MAX_LINE_LENGTH, TruncatedBy, TruncationOptions, format_size,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::number::js_slice_index;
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
    let first_line_bytes = lines.peek().map_or(0, |line| encode_node_utf8(line).len());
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
        let line_bytes = encode_node_utf8(&line).len() + usize::from(index > 0);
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
    let output_lines = output.len();
    truncated_result(
        JsString::join(output, "\n"),
        output_lines,
        truncated_by,
        totals,
        options,
        false,
        false,
    )
}

/// Keeps complete lines from the end of the content, or a byte-safe suffix of the final line.
pub fn truncate_tail(content: impl Into<JsString>, options: TruncationOptions) -> TruncationResult {
    let content = content.into();
    let totals = Totals::new(&content);
    if totals.fit(options) {
        return untruncated_result(content, totals, options);
    }

    let selection = collect_tail_lines(&content, options);
    let output_lines = selection.lines.len();
    truncated_result(
        JsString::join(selection.lines, "\n"),
        output_lines,
        selection.truncated_by,
        totals,
        options,
        selection.last_line_partial,
        false,
    )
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
        text: slice_head(&line, max_chars) + TRUNCATION_MARKER,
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
        let ends_with_lf = content.ends_with('\n');
        let newlines = content.units().iter().filter(|&&unit| unit == u16::from(b'\n')).count();
        Self {
            lines: newlines + usize::from(!content.is_empty() && !ends_with_lf),
            bytes: encode_node_utf8(content).len(),
            ends_with_lf,
        }
    }

    fn fit(self, options: TruncationOptions) -> bool {
        let bytes_without_final_lf = self.bytes.saturating_sub(usize::from(self.ends_with_lf));
        self.lines as f64 <= options.max_lines && bytes_without_final_lf as f64 <= options.max_bytes
    }
}

struct TailSelection {
    lines: Vec<JsString>,
    truncated_by: TruncatedBy,
    last_line_partial: bool,
}

fn collect_tail_lines(content: &JsString, options: TruncationOptions) -> TailSelection {
    let mut output: Vec<JsString> = Vec::new();
    let mut output_bytes = 0;
    let mut truncated_by = TruncatedBy::Lines;
    let mut last_line_partial = false;
    for line in counted_lines(content).rev() {
        let within_limit = (output.len() as f64) < options.max_lines;
        if !within_limit {
            break;
        }
        let line_byte_count = encode_node_utf8(&line).len();
        let separator_bytes = usize::from(!output.is_empty());
        let line_bytes = line_byte_count + separator_bytes;
        if (output_bytes + line_bytes) as f64 > options.max_bytes {
            truncated_by = TruncatedBy::Bytes;
            let remaining_bytes = options.max_bytes - output_bytes as f64 - separator_bytes as f64;
            let only_blank_lines_follow = !line.trim().is_empty() && output.iter().all(|after| after.trim().is_empty());
            if output.is_empty() || (only_blank_lines_follow && remaining_bytes > 0.0) {
                let partial = truncate_string_to_bytes_from_end(&line, remaining_bytes);
                let partial_bytes = encode_node_utf8(&partial).len();
                output_bytes += line_bytes - line_byte_count + partial_bytes;
                output.push(partial);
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
    TailSelection {
        lines: output,
        truncated_by,
        last_line_partial,
    }
}

fn counted_lines(content: &JsString) -> impl DoubleEndedIterator<Item = JsString> + '_ {
    let lf = u16::from(b'\n');
    content
        .units()
        .split_inclusive(move |unit| *unit == lf)
        .map(move |line| JsString::from_utf16(line.strip_suffix(&[lf]).unwrap_or(line).to_vec()))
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
    content: JsString,
    output_lines: usize,
    truncated_by: TruncatedBy,
    totals: Totals,
    options: TruncationOptions,
    last_line_partial: bool,
    first_line_exceeds_limit: bool,
) -> TruncationResult {
    let output_bytes = encode_node_utf8(&content).len();
    TruncationResult {
        content,
        truncated: true,
        truncated_by: Some(truncated_by),
        total_lines: totals.lines,
        total_bytes: totals.bytes,
        output_lines,
        output_bytes,
        last_line_partial,
        first_line_exceeds_limit,
        max_lines: options.max_lines,
        max_bytes: options.max_bytes,
    }
}

fn truncate_string_to_bytes_from_end(value: &JsString, max_bytes: f64) -> JsString {
    let encoded = encode_node_utf8(value);
    let buffer = encoded.as_bytes();
    if buffer.len() as f64 <= max_bytes {
        return value.clone();
    }
    let mut start = buffer.len() as f64 - max_bytes;
    // Fractional Buffer properties are undefined; only slice coerces the offset.
    while start < buffer.len() as f64 && start.fract() == 0.0 && (buffer[start as usize] & 0xC0) == 0x80 {
        start += 1.0;
    }
    let offset = js_slice_index(start, buffer.len());
    String::from_utf8_lossy(&buffer[offset..]).into_owned().into()
}
