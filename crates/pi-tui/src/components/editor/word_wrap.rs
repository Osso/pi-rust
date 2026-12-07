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
    let mut chunks = Vec::new();
    let mut current_width = 0;
    let mut chunk_start = 0;
    let mut wrap_opportunity: Option<(usize, usize)> = None;

    for index in 0..segments.len() {
        let segment = &segments[index];
        let grapheme = &segment.text;
        let grapheme_width = visible_width(grapheme);
        let char_index = segment.index;
        let is_whitespace = !is_paste_marker(grapheme) && is_whitespace_char(grapheme);

        if current_width + grapheme_width > max_width {
            if let Some((opportunity_index, opportunity_width)) = wrap_opportunity
                && current_width - opportunity_width + grapheme_width <= max_width
            {
                chunks.push(TextChunk {
                    text: line.slice(chunk_start, opportunity_index),
                    start_index: chunk_start,
                    end_index: opportunity_index,
                });
                chunk_start = opportunity_index;
                current_width -= opportunity_width;
            } else if chunk_start < char_index {
                chunks.push(TextChunk {
                    text: line.slice(chunk_start, char_index),
                    start_index: chunk_start,
                    end_index: char_index,
                });
                chunk_start = char_index;
                current_width = 0;
            }
            wrap_opportunity = None;
        }

        // Only merged segments can be split further. An indivisible grapheme
        // overflows alone rather than recursing without progress.
        if grapheme_width > max_width && grapheme_ranges(grapheme.units()).nth(1).is_some() {
            let sub_chunks = word_wrap_line(grapheme, max_width, None);
            for sub_chunk in &sub_chunks[..sub_chunks.len() - 1] {
                chunks.push(TextChunk {
                    text: sub_chunk.text.clone(),
                    start_index: char_index + sub_chunk.start_index,
                    end_index: char_index + sub_chunk.end_index,
                });
            }
            let last = sub_chunks.last().expect("word wrap always returns a chunk");
            chunk_start = char_index + last.start_index;
            current_width = visible_width(&last.text);
            wrap_opportunity = None;
            continue;
        }

        current_width += grapheme_width;

        if let Some(next) = segments.get(index + 1) {
            let next_is_whitespace = is_whitespace_char(&next.text);
            if is_whitespace && (is_paste_marker(&next.text) || !next_is_whitespace) {
                wrap_opportunity = Some((next.index, current_width));
            } else if !is_whitespace && !next_is_whitespace {
                let is_cjk = !is_paste_marker(grapheme) && scalar_values(grapheme).any(is_cjk_break);
                let next_is_cjk = !is_paste_marker(&next.text) && scalar_values(&next.text).any(is_cjk_break);
                if is_cjk || next_is_cjk {
                    wrap_opportunity = Some((next.index, current_width));
                }
            }
        }
    }

    chunks.push(TextChunk {
        text: line.slice(chunk_start, line.len()),
        start_index: chunk_start,
        end_index: line.len(),
    });
    chunks
}
