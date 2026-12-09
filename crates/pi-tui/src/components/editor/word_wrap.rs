//! Grapheme segmentation and word wrapping of editor lines into chunks with UTF-16 offsets,
//! breaking at whitespace and CJK boundaries.

use super::*;

pub(super) fn split_text_segments(text: &JsString) -> Vec<TextSegment> {
    grapheme_ranges(text.units())
        .map(|(index, end)| TextSegment {
            text: text.slice(index, end),
            index,
        })
        .collect()
}

/// Split a line into word-wrapped chunks.
pub fn word_wrap_line(line: &JsString, max_width: usize, pre_segmented: Option<&[TextSegment]>) -> Vec<TextChunk> {
    if max_width > 0 && visible_width(line) <= max_width {
        return vec![TextChunk {
            text: line.clone(),
            start_index: 0,
            end_index: line.len(),
        }];
    }
    wrap_overflowing_line(line, max_width, pre_segmented)
}

pub(super) fn wrap_overflowing_line(
    line: &JsString,
    max_width: usize,
    pre_segmented: Option<&[TextSegment]>,
) -> Vec<TextChunk> {
    if max_width == 0 {
        return vec![TextChunk {
            text: JsString::default(),
            start_index: 0,
            end_index: 0,
        }];
    }
    let generated;
    let segments = if let Some(segments) = pre_segmented {
        segments
    } else {
        generated = split_text_segments(line);
        &generated
    };
    let mut state = WrapState::default();
    for (index, segment) in segments.iter().enumerate() {
        state.wrap_segment(line, max_width, segment, segments, index);
    }
    state.push_chunk(line, line.len());
    state.chunks
}

#[derive(Default)]
struct WrapState {
    chunks: Vec<TextChunk>,
    current_width: usize,
    chunk_start: usize,
    wrap_opportunity: Option<(usize, usize)>,
}

impl WrapState {
    fn wrap_segment(
        &mut self,
        line: &JsString,
        max_width: usize,
        segment: &TextSegment,
        segments: &[TextSegment],
        index: usize,
    ) {
        let grapheme = &segment.text;
        let grapheme_width = visible_width(grapheme);
        let char_index = segment.index;
        let is_whitespace = !is_paste_marker(grapheme) && is_whitespace_char(grapheme);

        self.wrap_at_overflow(line, max_width, grapheme_width, char_index);
        if self.split_oversized_segment(segment, grapheme_width, max_width) {
            return;
        }
        self.current_width += grapheme_width;
        self.record_wrap_opportunity(grapheme, segments.get(index + 1), is_whitespace);
    }

    fn wrap_at_overflow(&mut self, line: &JsString, max_width: usize, grapheme_width: usize, char_index: usize) {
        if self.current_width + grapheme_width <= max_width {
            return;
        }
        if let Some((opportunity_index, opportunity_width)) = self.wrap_opportunity
            && self.current_width - opportunity_width + grapheme_width <= max_width
        {
            self.push_chunk(line, opportunity_index);
            self.chunk_start = opportunity_index;
            self.current_width -= opportunity_width;
        } else if self.chunk_start < char_index {
            self.push_chunk(line, char_index);
            self.chunk_start = char_index;
            self.current_width = 0;
        }
        self.wrap_opportunity = None;
    }

    fn split_oversized_segment(&mut self, segment: &TextSegment, grapheme_width: usize, max_width: usize) -> bool {
        let grapheme = &segment.text;
        let char_index = segment.index;
        // Only merged segments can be split further. An indivisible grapheme
        // overflows alone rather than recursing without progress.
        if grapheme_width <= max_width || grapheme_ranges(grapheme.units()).nth(1).is_none() {
            return false;
        }
        let sub_chunks = word_wrap_line(grapheme, max_width, None);
        for sub_chunk in &sub_chunks[..sub_chunks.len() - 1] {
            self.chunks.push(TextChunk {
                text: sub_chunk.text.clone(),
                start_index: char_index + sub_chunk.start_index,
                end_index: char_index + sub_chunk.end_index,
            });
        }
        let last = sub_chunks.last().expect("word wrap always returns a chunk");
        self.chunk_start = char_index + last.start_index;
        self.current_width = visible_width(&last.text);
        self.wrap_opportunity = None;
        true
    }

    fn record_wrap_opportunity(&mut self, grapheme: &JsString, next: Option<&TextSegment>, is_whitespace: bool) {
        let Some(next) = next else {
            return;
        };
        let next_is_whitespace = is_whitespace_char(&next.text);
        if is_whitespace && (is_paste_marker(&next.text) || !next_is_whitespace) {
            self.wrap_opportunity = Some((next.index, self.current_width));
        } else if !is_whitespace && !next_is_whitespace {
            let is_cjk = !is_paste_marker(grapheme) && scalar_values(grapheme).any(is_cjk_break);
            let next_is_cjk = !is_paste_marker(&next.text) && scalar_values(&next.text).any(is_cjk_break);
            if is_cjk || next_is_cjk {
                self.wrap_opportunity = Some((next.index, self.current_width));
            }
        }
    }

    fn push_chunk(&mut self, line: &JsString, end_index: usize) {
        self.chunks.push(TextChunk {
            text: line.slice(self.chunk_start, end_index),
            start_index: self.chunk_start,
            end_index,
        });
    }
}
