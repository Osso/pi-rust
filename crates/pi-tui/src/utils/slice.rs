//! Column slicing, segment extraction around an overlay, and background application to a line.

use super::*;

/// Extract a range of visible columns from a line. Handles ANSI codes and wide chars.
pub fn slice_by_column(line: impl Into<JsString>, start_col: usize, length: usize, strict: bool) -> JsString {
    slice_with_width(line, start_col, length, strict).text
}

/// Like `slice_by_column` but also returns the actual visible width of the result.
pub fn slice_with_width(line: impl Into<JsString>, start_col: usize, length: usize, strict: bool) -> SliceWithWidth {
    let line = &line.into();
    slice_text_with_width(line, start_col, length, strict)
}

fn slice_text_with_width(line: &JsString, start_col: usize, length: usize, strict: bool) -> SliceWithWidth {
    if length == 0 {
        return SliceWithWidth {
            text: JsString::default(),
            width: 0,
        };
    }
    let end_col = start_col + length;
    let mut result = Vec::new();
    let mut result_width = 0;
    let mut current_col = 0;
    let mut index = 0;
    let mut pending_ansi = Vec::new();

    while index < line.len() {
        if let Some(ansi) = ansi_code_at(line, index) {
            if current_col >= start_col && current_col < end_col {
                result.append(&mut pending_ansi);
                result.extend_from_slice(ansi.code.units());
            } else if current_col < start_col && !is_apc_sequence(&ansi.code) {
                pending_ansi.extend_from_slice(ansi.code.units());
            }
            index += ansi.length;
            continue;
        }

        let text_end = text_run_end(line.units(), index);

        for (segment, width) in measured_graphemes(&line.units()[index..text_end]) {
            let in_range = current_col >= start_col && current_col < end_col;
            let fits = !strict || current_col + width <= end_col;
            if in_range && fits {
                result.append(&mut pending_ansi);
                result.extend_from_slice(segment);
                result_width += width;
            }
            current_col += width;
            if current_col >= end_col {
                break;
            }
        }
        index = text_end;
        if current_col >= end_col {
            break;
        }
    }

    SliceWithWidth {
        text: JsString::from_utf16(result),
        width: result_width,
    }
}

fn is_apc_sequence(code: &JsString) -> bool {
    code.units().get(1) == Some(&(b'_' as u16))
}

/// Extract "before" and "after" segments from a line in a single pass.
pub fn extract_segments(
    line: impl Into<JsString>,
    before_end: usize,
    after_start: usize,
    after_len: usize,
    strict_after: bool,
) -> Segments {
    let line = &line.into();
    let after_end = after_start + after_len;
    let stop_col = if after_len == 0 { before_end } else { after_end };
    let mut collector = SegmentCollector {
        before_end,
        after_range: after_start..after_end,
        strict_after,
        ..SegmentCollector::default()
    };
    let mut current_col = 0;
    let mut index = 0;

    while index < line.len() {
        if let Some(ansi) = ansi_code_at(line, index) {
            collector.push_ansi(current_col, &ansi.code);
            index += ansi.length;
            continue;
        }

        let text_end = text_run_end(line.units(), index);

        for (segment, width) in measured_graphemes(&line.units()[index..text_end]) {
            collector.push_grapheme(current_col, segment, width);
            current_col += width;
            if current_col >= stop_col {
                break;
            }
        }
        index = text_end;
        if current_col >= stop_col {
            break;
        }
    }

    collector.into_segments()
}

#[derive(Default)]
struct SegmentCollector {
    before_end: usize,
    after_range: std::ops::Range<usize>,
    strict_after: bool,
    before: Vec<u16>,
    before_width: usize,
    after: Vec<u16>,
    after_width: usize,
    pending_ansi_before: Vec<u16>,
    after_started: bool,
    tracker: AnsiCodeTracker,
}

impl SegmentCollector {
    fn push_ansi(&mut self, col: usize, code: &JsString) {
        self.tracker.process(code);
        if col < self.before_end {
            self.pending_ansi_before.extend_from_slice(code.units());
        } else if self.after_range.contains(&col) && (self.after_started || is_apc_sequence(code)) {
            self.after.extend_from_slice(code.units());
        }
    }

    fn push_grapheme(&mut self, col: usize, segment: &[u16], width: usize) {
        let end = col + width;
        if col < self.before_end && end <= self.before_end {
            self.before.append(&mut self.pending_ansi_before);
            self.before.extend_from_slice(segment);
            self.before_width += width;
            return;
        }
        let crosses_after_start = col < self.after_range.start && end > self.after_range.start;
        let has_after = self.after_range.start != self.after_range.end;
        if crosses_after_start && has_after {
            let overlap_width = end - self.after_range.start;
            self.after.extend(std::iter::repeat_n(u16::from(b' '), overlap_width));
            self.after_width += overlap_width;
            return;
        }
        let fits = !self.strict_after || end <= self.after_range.end;
        if self.after_range.contains(&col) && fits {
            if !self.after_started {
                self.after.extend_from_slice(self.tracker.get_active_codes().units());
                self.after_started = true;
            }
            self.after.extend_from_slice(segment);
            self.after_width += width;
        }
    }

    fn into_segments(self) -> Segments {
        Segments {
            before: JsString::from_utf16(self.before),
            before_width: self.before_width,
            after: JsString::from_utf16(self.after),
            after_width: self.after_width,
        }
    }
}

/// Apply a background color to a line, padding to `width`.
pub fn apply_background_to_line(
    line: impl Into<JsString>,
    width: usize,
    bg_fn: impl Fn(&JsString) -> JsString,
) -> JsString {
    let line = &line.into();
    let visible_len = visible_width(line);
    let padding_needed = width.saturating_sub(visible_len);
    let with_padding = line.clone() + " ".repeat(padding_needed);
    bg_fn(&with_padding)
}

pub(super) fn parse_sgr_number(value: &JsString) -> Option<i64> {
    if value.is_empty() {
        return None;
    }
    value.units().iter().try_fold(0i64, |number, unit| {
        number.checked_mul(10)?.checked_add(i64::from(*unit) - 48)
    })
}
