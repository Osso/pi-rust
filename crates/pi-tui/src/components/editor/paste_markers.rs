//! Paste markers (`[paste #N ...]`): detection, creation, expansion of registered markers,
//! and merging markers into grapheme and word segments so they edit as one unit.

use super::*;

pub(super) fn is_paste_marker(segment: &JsString) -> bool {
    segment.len() >= 10 && PASTE_MARKER_SINGLE.is_match(segment)
}

pub(super) fn paste_marker(id: i64, content: &JsString) -> JsString {
    let line_count = content.split('\n').count();
    if line_count > 10 {
        JsString::from(format!("[paste #{id} +{line_count} lines]"))
    } else {
        JsString::from(format!("[paste #{id} {} chars]", content.len()))
    }
}

pub(super) fn expand_registered_paste_markers(text: &JsString, pastes: &BTreeMap<i64, JsString>) -> JsString {
    PASTE_MARKER_REGEX.replace_all_with(text, |captures: &JsCaptures| {
        let Some(id) = parse_capture_number::<i64>(captures, 1) else {
            return captures.get(0).expect("whole capture").text();
        };
        let marker = captures.get(0).expect("whole capture").text();
        let Some(content) = pastes.get(&id) else {
            return marker;
        };
        if marker == paste_marker(id, content) {
            content.clone()
        } else {
            marker
        }
    })
}

pub(super) fn merge_paste_markers(
    text: &JsString,
    base: Vec<TextSegment>,
    pastes: &BTreeMap<i64, JsString>,
) -> Vec<TextSegment> {
    if pastes.is_empty() || !text.contains("[paste #") {
        return base;
    }
    let markers = paste_marker_spans(text, pastes);
    if markers.is_empty() {
        return base;
    }
    let mut result = Vec::new();
    let mut marker_index = 0;
    for segment in base {
        while marker_index < markers.len() && markers[marker_index].1 <= segment.index {
            marker_index += 1;
        }
        let marker = markers.get(marker_index).copied();
        if let Some((start, end)) = marker
            && segment.index >= start
            && segment.index < end
        {
            if segment.index == start {
                result.push(TextSegment {
                    text: text.slice(start, end),
                    index: start,
                });
            }
            continue;
        }
        result.push(segment);
    }
    result
}

pub(super) fn merge_word_paste_markers(
    text: &JsString,
    base: Vec<WordSegment>,
    pastes: &BTreeMap<i64, JsString>,
) -> Vec<WordSegment> {
    if pastes.is_empty() || !text.contains("[paste #") {
        return base;
    }
    let markers = paste_marker_spans(text, pastes);
    if markers.is_empty() {
        return base;
    }
    let mut result = Vec::new();
    let mut marker_index = 0;
    let mut index = 0;
    for segment in base {
        let start = index;
        index += segment.segment.len();
        while marker_index < markers.len() && markers[marker_index].1 <= start {
            marker_index += 1;
        }
        let marker = markers.get(marker_index).copied();
        if let Some((marker_start, marker_end)) = marker
            && start >= marker_start
            && start < marker_end
        {
            if start == marker_start {
                result.push(WordSegment {
                    segment: text.slice(marker_start, marker_end),
                    is_word_like: false,
                });
            }
            continue;
        }
        result.push(segment);
    }
    result
}

fn paste_marker_spans(text: &JsString, pastes: &BTreeMap<i64, JsString>) -> Vec<(usize, usize)> {
    PASTE_MARKER_REGEX
        .captures_iter(text)
        .filter_map(|captures| {
            let id = parse_capture_number::<i64>(&captures, 1)?;
            let content = pastes.get(&id)?;
            let matched = captures.get(0)?;
            if matched.text() != paste_marker(id, content) {
                return None;
            }
            Some((matched.start(), matched.end()))
        })
        .collect()
}
