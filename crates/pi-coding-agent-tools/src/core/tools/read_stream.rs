//! Bounded line selection for oversized streamed reads.

use pi_js_compat::abort::AbortSignal;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

use super::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncationOptions, TruncationResult, truncate_head};

const STREAM_READ_CHUNK_BYTES: usize = 64 * 1024;

pub(crate) struct StreamReadSelection {
    pub total_file_lines: usize,
    pub end_line: usize,
    pub selected_content: String,
    pub truncation: TruncationResult,
    pub first_line_bytes: usize,
}

pub(crate) async fn select_lines_from_stream<R>(
    reader: &mut R,
    start_line: usize,
    limit: Option<usize>,
    signal: Option<&AbortSignal>,
) -> io::Result<StreamReadSelection>
where
    R: AsyncRead + Unpin + Send + ?Sized,
{
    let mut selector = LineSelector::new(start_line, limit);
    let mut decoder = Utf8Decoder::default();
    let mut buffer = vec![0_u8; STREAM_READ_CHUNK_BYTES];

    loop {
        if signal.is_some_and(AbortSignal::aborted) {
            return Err(io::Error::other("Operation aborted"));
        }
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        selector.select(&decoder.decode(&buffer[..read], false)?);
    }
    selector.select(&decoder.decode(&[], true)?);

    Ok(selector.finish())
}

#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn decode(&mut self, bytes: &[u8], end_of_input: bool) -> io::Result<String> {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(bytes);
        let mut decoded = String::new();
        self.decode_input(&input, end_of_input, &mut decoded)?;
        Ok(decoded)
    }

    fn decode_input(&mut self, input: &[u8], end_of_input: bool, decoded: &mut String) -> io::Result<()> {
        let mut offset = 0;
        while offset < input.len() {
            match std::str::from_utf8(&input[offset..]) {
                Ok(valid) => {
                    decoded.push_str(valid);
                    break;
                }
                Err(error) => {
                    let valid_end = offset + error.valid_up_to();
                    let valid_prefix = std::str::from_utf8(&input[offset..valid_end]).map_err(io::Error::other)?;
                    decoded.push_str(valid_prefix);
                    offset = valid_end;
                    match error.error_len() {
                        Some(invalid_len) => {
                            decoded.push('\u{FFFD}');
                            offset += invalid_len;
                        }
                        None if end_of_input => {
                            decoded.push('\u{FFFD}');
                            offset = input.len();
                        }
                        None => {
                            self.pending.extend_from_slice(&input[offset..]);
                            offset = input.len();
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

struct LineSelector {
    start_line: usize,
    end_line: Option<usize>,
    stored_lines: Vec<String>,
    stored_bytes: usize,
    stored_past_caps: bool,
    line_index: usize,
    selected_line_count: usize,
    selected_bytes: usize,
    first_line_bytes: usize,
    last_selected_line_empty: bool,
    has_decoded_text: bool,
    file_ends_with_newline: bool,
    pieces: Option<Vec<String>>,
    line_bytes: usize,
    line_has_text: bool,
}

impl LineSelector {
    fn new(start_line: usize, limit: Option<usize>) -> Self {
        Self {
            start_line,
            end_line: limit.map(|limit| start_line.saturating_add(limit)),
            stored_lines: Vec::new(),
            stored_bytes: 0,
            stored_past_caps: false,
            line_index: 0,
            selected_line_count: 0,
            selected_bytes: 0,
            first_line_bytes: 0,
            last_selected_line_empty: true,
            has_decoded_text: false,
            file_ends_with_newline: false,
            pieces: Some(Vec::new()),
            line_bytes: 0,
            line_has_text: false,
        }
    }

    fn select(&mut self, text: &str) {
        if !text.is_empty() {
            self.has_decoded_text = true;
            self.file_ends_with_newline = text.ends_with('\n');
        }

        let mut remaining = text;
        while let Some(newline) = remaining.find('\n') {
            let line = &remaining[..newline];
            if self.is_selected() {
                self.append_to_line(line);
                self.finish_line();
            }
            self.line_index = self.line_index.saturating_add(1);
            remaining = &remaining[newline + 1..];
        }
        if self.is_selected() {
            self.append_to_line(remaining);
        }
    }

    fn finish(&mut self) -> StreamReadSelection {
        if self.is_selected() {
            self.finish_line();
        }
        let split_line_count = self.line_index.saturating_add(1);
        let total_file_lines = self.total_file_lines();
        let end_line = self.end_line.unwrap_or(split_line_count).min(split_line_count);
        let ends_on_blank_line =
            self.selected_line_count > 0 && end_line <= total_file_lines && self.last_selected_line_empty;
        let selected_content = self.stored_lines.join("\n");
        let truncation = self.truncate_selected_content(&selected_content, ends_on_blank_line);

        StreamReadSelection {
            total_file_lines,
            end_line,
            selected_content,
            truncation,
            first_line_bytes: self.first_line_bytes,
        }
    }

    fn total_file_lines(&self) -> usize {
        let has_terminated_text = self.has_decoded_text && self.file_ends_with_newline;
        self.line_index.saturating_add(usize::from(!has_terminated_text)).max(1)
    }

    fn truncate_selected_content(&self, selected_content: &str, ends_on_blank_line: bool) -> TruncationResult {
        let input = if ends_on_blank_line {
            format!("{selected_content}\n")
        } else {
            selected_content.to_owned()
        };
        let mut truncation = truncate_head(input, TruncationOptions::default());
        let ends_with_newline = self.selected_line_count > 1 && self.last_selected_line_empty;
        truncation.total_lines = self
            .selected_line_count
            .saturating_sub(usize::from(ends_with_newline))
            .saturating_add(usize::from(ends_on_blank_line));
        truncation.total_bytes = self.selected_bytes.saturating_add(usize::from(ends_on_blank_line));
        truncation
    }

    fn is_selected(&self) -> bool {
        self.line_index >= self.start_line && self.end_line.is_none_or(|end| self.line_index < end)
    }

    fn append_to_line(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.line_has_text = true;
        self.selected_bytes = self.selected_bytes.saturating_add(text.len());
        if let Some(pieces) = &mut self.pieces
            && self.line_bytes <= DEFAULT_MAX_BYTES
        {
            pieces.push(text.to_owned());
        }
        self.line_bytes = self.line_bytes.saturating_add(text.len());
    }

    fn finish_line(&mut self) {
        if self.selected_line_count > 0 {
            self.selected_bytes = self.selected_bytes.saturating_add(1);
        }
        if self.selected_line_count == 0 {
            self.first_line_bytes = self.line_bytes;
        }
        if let Some(pieces) = &self.pieces {
            if self.stored_lines.len() > DEFAULT_MAX_LINES || self.stored_bytes > DEFAULT_MAX_BYTES {
                self.stored_past_caps = true;
            }
            let line = pieces.concat();
            self.stored_bytes = self
                .stored_bytes
                .saturating_add(line.len())
                .saturating_add(usize::from(!self.stored_lines.is_empty()));
            self.stored_lines.push(line);
        }
        self.selected_line_count = self.selected_line_count.saturating_add(1);
        self.last_selected_line_empty = !self.line_has_text;
        self.pieces = if self.stored_past_caps { None } else { Some(Vec::new()) };
        self.line_bytes = 0;
        self.line_has_text = false;
    }
}

pub(crate) fn stream_start_line(offset: Option<f64>) -> usize {
    let offset = offset.unwrap_or(0.0);
    let start_line = if offset == 0.0 || offset.is_nan() {
        0.0
    } else {
        pi_js_compat::number::js_math_max(0.0, offset - 1.0)
    };
    pi_js_compat::number::js_slice_index(start_line, usize::MAX)
}

pub(crate) fn can_stream_range(offset: Option<f64>, limit: Option<f64>) -> bool {
    offset.is_none_or(is_integer) && limit.is_none_or(is_non_negative_integer)
}

fn is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

fn is_non_negative_integer(value: f64) -> bool {
    is_integer(value) && value >= 0.0
}
