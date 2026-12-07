//! Select text lines from full, range, and stream reads and format their output and metadata.

use pi_agent_core::agent::ToolError;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use pi_js_compat::number::js_slice_index as slice_index;

use super::super::truncate::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, TruncationOptions, TruncationResult, format_size, truncate_head,
};
use super::{ReadInput, ReadOperations, ReadRange, ReadStream};

struct ReadBuffer {
    bytes: Vec<u8>,
    file_stat: Option<f64>,
    range_limited: bool,
    stream_selection: Option<super::read_stream::StreamReadSelection>,
}

async fn read_text_buffer<'a>(
    operations: &'a dyn ReadOperations,
    absolute_path: &'a JsString,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<ReadBuffer, ToolError> {
    let file_stat = operations
        .stat(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let range_read = operations.read_range();
    let has_range_read = range_read.is_some();
    let range_read =
        range_read.filter(|_| can_use_head_range_read(file_stat, has_range_read, input.offset, input.limit));
    if let Some(range_read) = range_read {
        return read_head_range(absolute_path, file_stat, range_read).await;
    }

    let stream = if can_use_stream_read(file_stat, has_range_read, input.offset, input.limit) {
        operations.create_read_stream(absolute_path, signal.cloned())
    } else {
        None
    };
    if let Some(stream) = stream {
        return read_stream_buffer(stream, file_stat, input, signal).await;
    }

    read_full_file(operations, absolute_path, file_stat).await
}

async fn read_head_range<'a>(
    absolute_path: &'a JsString,
    file_stat: Option<f64>,
    range_read: ReadRange<'a>,
) -> Result<ReadBuffer, ToolError> {
    let bytes = range_read(absolute_path, 0.0, (DEFAULT_MAX_BYTES + 1) as f64)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes,
        file_stat,
        range_limited: true,
        stream_selection: None,
    })
}

async fn read_stream_buffer(
    stream: ReadStream<'_>,
    file_stat: Option<f64>,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<ReadBuffer, ToolError> {
    let mut reader = stream
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let selection_result = super::read_stream::select_lines_from_stream(
        reader.as_mut(),
        super::read_stream::stream_start_line(input.offset),
        input.limit.map(|limit| limit as usize),
        signal,
    )
    .await;
    reader
        .close()
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    let selection =
        selection_result.map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes: Vec::new(),
        file_stat,
        range_limited: false,
        stream_selection: Some(selection),
    })
}

async fn read_full_file(
    operations: &dyn ReadOperations,
    absolute_path: &JsString,
    file_stat: Option<f64>,
) -> Result<ReadBuffer, ToolError> {
    let bytes = operations
        .read_file(absolute_path)
        .await
        .map_err(|error| ToolError::new(super::node_fs::operation_error_message(&error)))?;
    Ok(ReadBuffer {
        bytes,
        file_stat,
        range_limited: false,
        stream_selection: None,
    })
}

struct ReadLineState<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
    line_count: usize,
    range_has_more_lines: bool,
    first_line_cut: bool,
}

fn split_read_lines(text: &str, range_limited: bool, buffer_size: usize, file_stat: Option<f64>) -> ReadLineState<'_> {
    let mut line_starts: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(offset, _)| offset + 1))
        .collect();
    let range_has_more_lines = file_stat != Some(buffer_size as f64);
    let first_line_cut = range_limited && line_starts.len() == 1;
    let ends_with_newline = text.ends_with('\n');
    let mut text = text;
    if range_limited && line_starts.len() > 1 && (range_has_more_lines || ends_with_newline) {
        let discarded_start = line_starts.pop().expect("found a final line after LF");
        text = &text[..discarded_start - 1];
    }
    let line_count = line_starts.len() - usize::from(!range_limited && ends_with_newline);
    ReadLineState {
        text,
        line_starts,
        line_count,
        range_has_more_lines,
        first_line_cut,
    }
}

impl<'a> ReadLineState<'a> {
    /// Equivalent to joining the selected lines with LF, including empty lines.
    fn selected_text(&self, start: usize, end: usize) -> &'a str {
        if start == end {
            return "";
        }
        let end_byte = self.line_starts.get(end).map_or(self.text.len(), |next| next - 1);
        &self.text[self.line_starts[start]..end_byte]
    }
}

fn read_start_line(input: &ReadInput, line_count: usize) -> Result<(f64, f64), ToolError> {
    let offset = input.offset.unwrap_or(0.0);
    let start_line = if offset == 0.0 || offset.is_nan() {
        0.0
    } else {
        pi_js_compat::number::js_math_max(0.0, offset - 1.0)
    };
    if start_line >= line_count as f64 {
        return Err(ToolError::new(format!(
            "Offset {} is beyond end of file ({} lines total)",
            pi_js_compat::number::js_number_to_string(offset),
            line_count
        )));
    }
    Ok((start_line, start_line + 1.0))
}

pub(super) async fn read_text(
    operations: &dyn ReadOperations,
    absolute_path: &JsString,
    input: &ReadInput,
    signal: Option<&AbortSignal>,
) -> Result<(Vec<TextOrImageContent>, Option<Value>), ToolError> {
    let buffer = read_text_buffer(operations, absolute_path, input, signal).await?;
    if let Some(selection) = buffer.stream_selection {
        let (output_text, details) = render_stream_read_output(input, absolute_path, &selection)?;
        return Ok((vec![TextOrImageContent::Text(TextContent::new(output_text))], details));
    }
    let text_content = String::from_utf8_lossy(&buffer.bytes);
    let lines = split_read_lines(
        &text_content,
        buffer.range_limited,
        buffer.bytes.len(),
        buffer.file_stat,
    );
    let (start_line, start_line_display) = read_start_line(input, lines.line_count)?;
    let selection = select_lines(&lines, start_line, input.limit);
    let truncation = truncate_head(selection.build_truncation_input(), TruncationOptions::default());
    let render_input = ReadRenderInput {
        input_path: &input.path,
        absolute_path,
        start_line_display,
        limit: input.limit,
        lines: &lines,
        selection: &selection,
        truncation: &truncation,
        range_limited: buffer.range_limited,
        file_stat: buffer.file_stat,
    };
    let (output_text, details) = render_read_output(&render_input)?;
    Ok((vec![TextOrImageContent::Text(TextContent::new(output_text))], details))
}

fn can_use_head_range_read(
    file_stat: Option<f64>,
    has_range_read: bool,
    offset: Option<f64>,
    limit: Option<f64>,
) -> bool {
    if !has_range_read {
        return false;
    }
    let Some(size) = file_stat else {
        return false;
    };
    if size <= DEFAULT_MAX_BYTES as f64 {
        return false;
    }
    if offset.is_some_and(|offset| offset > 1.0) {
        return false;
    }
    limit.is_none_or(|limit| limit > DEFAULT_MAX_LINES as f64)
}

fn can_use_stream_read(file_stat: Option<f64>, has_range_read: bool, offset: Option<f64>, limit: Option<f64>) -> bool {
    let is_oversized = file_stat.is_some_and(|size| size > DEFAULT_MAX_BYTES as f64);
    if !is_oversized {
        return false;
    }
    if can_use_head_range_read(file_stat, has_range_read, offset, limit) {
        return false;
    }
    super::read_stream::can_stream_range(offset, limit)
}

struct ReadSelection<'a> {
    content: &'a str,
    end_line: f64,
    ends_on_blank_line: bool,
}

impl ReadSelection<'_> {
    fn build_truncation_input(&self) -> JsString {
        let mut content = JsString::from(self.content);
        if self.ends_on_blank_line {
            content.push_unit(u16::from(b'\n'));
        }
        content
    }
}

const SHELL_SINGLE_QUOTE: u16 = 0x27;

fn shell_path(path: &JsString) -> JsString {
    if !path.is_empty() && path.units().iter().copied().all(is_shell_word_unit) {
        return path.clone();
    }

    let mut quoted = JsString::from("'");
    for &unit in path.units() {
        if unit == SHELL_SINGLE_QUOTE {
            quoted.push_str("'\\''");
        } else {
            quoted.push_unit(unit);
        }
    }
    quoted.push_unit(SHELL_SINGLE_QUOTE);
    quoted
}

const SHELL_WORD_PUNCTUATION: [u16; 4] = [b'_' as u16, b'.' as u16, b'/' as u16, b'-' as u16];

fn is_shell_word_unit(unit: u16) -> bool {
    (u16::from(b'a')..=u16::from(b'z')).contains(&unit)
        || (u16::from(b'A')..=u16::from(b'Z')).contains(&unit)
        || (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
        || SHELL_WORD_PUNCTUATION.contains(&unit)
}

fn select_lines<'a>(lines: &ReadLineState<'a>, start_line: f64, limit: Option<f64>) -> ReadSelection<'a> {
    let len = lines.line_starts.len();
    let start_index = slice_index(start_line, len);
    let end_line = limit.map_or(len as f64, |limit| {
        pi_js_compat::number::js_math_min(start_line + limit, len as f64)
    });
    let end_index = slice_index(end_line, len).max(start_index);
    let ends_on_blank_line = end_line <= lines.line_count as f64
        && start_index < end_index
        && lines.selected_text(end_index - 1, end_index).is_empty();
    ReadSelection {
        content: lines.selected_text(start_index, end_index),
        end_line,
        ends_on_blank_line,
    }
}

struct ReadRenderInput<'a> {
    input_path: &'a JsString,
    absolute_path: &'a JsString,
    start_line_display: f64,
    limit: Option<f64>,
    lines: &'a ReadLineState<'a>,
    selection: &'a ReadSelection<'a>,
    truncation: &'a TruncationResult,
    range_limited: bool,
    file_stat: Option<f64>,
}

struct ReadRenderLabels {
    start: String,
    end: String,
    next: String,
    total_lines: String,
}

fn read_render_labels(input: &ReadRenderInput<'_>) -> ReadRenderLabels {
    let end_line = input.start_line_display + input.truncation.output_lines as f64 - 1.0;
    ReadRenderLabels {
        start: pi_js_compat::number::js_number_to_string(input.start_line_display),
        end: pi_js_compat::number::js_number_to_string(end_line),
        next: pi_js_compat::number::js_number_to_string(end_line + 1.0),
        total_lines: if input.range_limited {
            "file".to_owned()
        } else {
            input.lines.line_count.to_string()
        },
    }
}

fn render_read_output(input: &ReadRenderInput<'_>) -> Result<(JsString, Option<Value>), ToolError> {
    let labels = read_render_labels(input);
    if input.truncation.first_line_exceeds_limit || input.lines.first_line_cut {
        return render_oversized_first_line(input, &labels);
    }
    if input.range_limited && input.lines.range_has_more_lines && !input.truncation.truncated {
        return Ok(render_range_continuation(input, &labels));
    }
    if input.truncation.truncated {
        return Ok(render_truncated_read(input, &labels));
    }
    if input.limit.is_some() && input.selection.end_line < input.lines.line_count as f64 {
        return Ok(render_limited_read(input));
    }
    Ok((JsString::from(input.selection.content), None))
}

fn render_oversized_first_line(
    input: &ReadRenderInput<'_>,
    labels: &ReadRenderLabels,
) -> Result<(JsString, Option<Value>), ToolError> {
    let index = input.start_line_display - 1.0;
    let first_line = (index.fract() == 0.0 && index < input.lines.line_starts.len() as f64)
        .then(|| input.lines.selected_text(index as usize, index as usize + 1));
    if first_line.is_none() && !input.lines.first_line_cut {
        return Err(ToolError::new(js_format!(
            "Line {} is missing from {}",
            pi_js_compat::number::js_number_to_string(index),
            input.input_path
        )));
    }
    let first_line_size = if input.lines.first_line_cut {
        format!("more than {}", format_size(DEFAULT_MAX_BYTES as f64))
    } else {
        format_size(first_line.map_or(0, str::len) as f64)
    };
    let output = js_format!(
        "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
        labels.start,
        first_line_size,
        format_size(DEFAULT_MAX_BYTES as f64),
        labels.start,
        shell_path(input.absolute_path),
        DEFAULT_MAX_BYTES,
    );
    let total_bytes = if input.range_limited { input.file_stat } else { None };
    let details = truncation_details(input.truncation, false, total_bytes, None);
    Ok((output, Some(details)))
}

fn render_range_continuation(input: &ReadRenderInput<'_>, labels: &ReadRenderLabels) -> (JsString, Option<Value>) {
    let output = JsString::from(input.selection.content)
        + js_format!(
            "\n\n[Showing lines {}-{} of file ({} limit). Use offset={} to continue.]",
            labels.start,
            labels.end,
            format_size(DEFAULT_MAX_BYTES as f64),
            labels.next,
        );
    let details = truncation_details(input.truncation, true, input.file_stat, Some(input.selection.content));
    (output, Some(details))
}

fn render_truncated_read(input: &ReadRenderInput<'_>, labels: &ReadRenderLabels) -> (JsString, Option<Value>) {
    let mut output = input.truncation.content.clone();
    output.push_str(truncation_notice(input.truncation, labels));
    let total_bytes = if input.range_limited { input.file_stat } else { None };
    let details = truncation_details(input.truncation, input.range_limited, total_bytes, None);
    (output, Some(details))
}

fn truncation_notice(truncation: &TruncationResult, labels: &ReadRenderLabels) -> JsString {
    if truncation.truncated_by == Some(TruncatedBy::Lines) {
        js_format!(
            "\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
            labels.start,
            labels.end,
            labels.total_lines,
            labels.next,
        )
    } else {
        js_format!(
            "\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
            labels.start,
            labels.end,
            labels.total_lines,
            format_size(DEFAULT_MAX_BYTES as f64),
            labels.next,
        )
    }
}

fn render_limited_read(input: &ReadRenderInput<'_>) -> (JsString, Option<Value>) {
    let remaining = pi_js_compat::number::js_number_to_string(input.lines.line_count as f64 - input.selection.end_line);
    let next = pi_js_compat::number::js_number_to_string(input.selection.end_line + 1.0);
    let output = JsString::from(input.selection.content)
        + format!("\n\n[{remaining} more lines in file. Use offset={next} to continue.]");
    (output, None)
}

fn render_stream_read_output(
    input: &ReadInput,
    absolute_path: &JsString,
    selection: &super::read_stream::StreamReadSelection,
) -> Result<(JsString, Option<Value>), ToolError> {
    let (_, start_line_display) = read_start_line(input, selection.total_file_lines)?;
    if selection.truncation.first_line_exceeds_limit {
        return Ok(render_stream_oversized_line(
            absolute_path,
            selection,
            start_line_display,
        ));
    }
    if selection.truncation.truncated {
        return Ok(render_stream_truncated_page(selection, start_line_display));
    }
    if input.limit.is_some() && selection.end_line < selection.total_file_lines {
        return Ok(render_stream_limited_page(selection));
    }
    Ok((JsString::from(selection.selected_content.as_str()), None))
}

fn render_stream_oversized_line(
    absolute_path: &JsString,
    selection: &super::read_stream::StreamReadSelection,
    start_line_display: f64,
) -> (JsString, Option<Value>) {
    let line_number = pi_js_compat::number::js_number_to_string(start_line_display);
    let output = js_format!(
        "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
        line_number,
        format_size(selection.first_line_bytes as f64),
        format_size(DEFAULT_MAX_BYTES as f64),
        line_number,
        shell_path(absolute_path),
        DEFAULT_MAX_BYTES,
    );
    (
        output,
        Some(truncation_details(&selection.truncation, false, None, None)),
    )
}

fn render_stream_truncated_page(
    selection: &super::read_stream::StreamReadSelection,
    start_line_display: f64,
) -> (JsString, Option<Value>) {
    let truncation = &selection.truncation;
    let end_line_display = start_line_display + truncation.output_lines as f64 - 1.0;
    let start = pi_js_compat::number::js_number_to_string(start_line_display);
    let end = pi_js_compat::number::js_number_to_string(end_line_display);
    let next_offset = pi_js_compat::number::js_number_to_string(end_line_display + 1.0);
    let notice = stream_truncation_notice(selection, &start, &end, &next_offset);
    (
        truncation.content.clone() + notice,
        Some(truncation_details(truncation, false, None, None)),
    )
}

fn stream_truncation_notice(
    selection: &super::read_stream::StreamReadSelection,
    start: &str,
    end: &str,
    next_offset: &str,
) -> JsString {
    if selection.truncation.truncated_by == Some(TruncatedBy::Lines) {
        js_format!(
            "\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
            start,
            end,
            selection.total_file_lines,
            next_offset,
        )
    } else {
        js_format!(
            "\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
            start,
            end,
            selection.total_file_lines,
            format_size(DEFAULT_MAX_BYTES as f64),
            next_offset,
        )
    }
}

fn render_stream_limited_page(selection: &super::read_stream::StreamReadSelection) -> (JsString, Option<Value>) {
    let remaining = selection.total_file_lines - selection.end_line;
    let next_offset = selection.end_line.saturating_add(1);
    let output = JsString::from(selection.selected_content.as_str())
        + format!("\n\n[{remaining} more lines in file. Use offset={next_offset} to continue.]");
    (output, None)
}

fn truncation_details(
    truncation: &TruncationResult,
    force_bytes: bool,
    total_bytes: Option<f64>,
    content: Option<&str>,
) -> Value {
    let mut value = pi_js_compat::js_json::to_value(truncation).expect("truncation metadata must serialize");
    if let Value::Object(details) = &mut value {
        if force_bytes {
            details.insert("truncated".into(), Value::Bool(true));
            details.insert("truncatedBy".into(), json!("bytes"));
        }
        if let Some(total_bytes) = total_bytes {
            details.insert("totalBytes".into(), Value::Number(total_bytes));
        }
        if let Some(content) = content {
            details.insert("content".into(), json!(content));
            details.insert("outputBytes".into(), json!(content.len()));
        }
    }
    Value::Object([("truncation".into(), value)].into_iter().collect())
}
