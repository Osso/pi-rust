//! Normalization of hosted web-search citation markers in streamed text.

use super::*;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CitationTextState {
    pub(super) marker_buffer: pi_js_compat::js_json::JsString,
    pub(super) pending_whitespace: pi_js_compat::js_json::JsString,
    pub(super) removed_citation: bool,
    pub(super) last_character: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NormalizedCitationText {
    pub(super) state: CitationTextState,
    pub(super) text: pi_js_compat::js_json::JsString,
}

pub(super) fn create_citation_text_state(last_character: Option<u16>) -> CitationTextState {
    CitationTextState {
        last_character,
        ..CitationTextState::default()
    }
}

fn is_raw_hosted_search_citation(marker: &pi_js_compat::js_json::JsString) -> bool {
    if !marker.starts_with(RAW_CITATION_PREFIX) || !marker.ends_with(RAW_ANNOTATION_END) {
        return false;
    }
    let payload = marker.slice(RAW_CITATION_PREFIX.encode_utf16().count(), marker.len() - 1);
    let references = payload.split(RAW_ANNOTATION_SEPARATOR).collect::<Vec<_>>();
    !references.is_empty() && references.iter().all(is_citation_reference)
}

fn is_citation_reference(reference: &pi_js_compat::js_json::JsString) -> bool {
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| regex::Regex::new(r"^turn[0-9]+[A-Za-z][A-Za-z0-9_-]*[0-9]+$").expect("citation regex"))
        .is_match(&match reference.to_utf8() {
            Ok(text) => text,
            Err(_) => return false,
        })
}

fn get_citation_boundary_separator(last_character: Option<u16>, next_character: u16) -> &'static str {
    let Some(last_character) = last_character else {
        return "";
    };
    if pi_js_compat::string::is_js_whitespace_unit(last_character)
        || pi_js_compat::string::is_js_whitespace_unit(next_character)
    {
        return "";
    }
    if NO_SPACE_AFTER
        .iter()
        .any(|c| u32::from(*c) == u32::from(last_character))
        || NO_SPACE_BEFORE
            .iter()
            .any(|c| u32::from(*c) == u32::from(next_character))
    {
        return "";
    }
    " "
}

fn append_visible_citation_text(
    state: &CitationTextState,
    text: &pi_js_compat::js_json::JsString,
) -> NormalizedCitationText {
    let mut pending_whitespace = state.pending_whitespace.clone();
    let mut removed_citation = state.removed_citation;
    let mut last_character = state.last_character;
    let mut normalized_text = pi_js_compat::js_json::JsString::default();

    for character in text.units().iter().copied() {
        if character == u16::from(b' ') || character == u16::from(b'\t') {
            pending_whitespace.push_unit(character);
            continue;
        }
        if removed_citation {
            normalized_text.push_str(get_citation_boundary_separator(last_character, character));
        } else {
            normalized_text.push_str(&pending_whitespace);
        }
        normalized_text.push_unit(character);
        pending_whitespace = Default::default();
        removed_citation = false;
        last_character = Some(character);
    }

    NormalizedCitationText {
        state: CitationTextState {
            marker_buffer: state.marker_buffer.clone(),
            pending_whitespace,
            removed_citation,
            last_character,
        },
        text: normalized_text,
    }
}

fn find_trailing_citation_buffer_start(text: &pi_js_compat::js_json::JsString) -> Option<usize> {
    let marker_start_index = text
        .units()
        .iter()
        .rposition(|unit| u32::from(*unit) == u32::from(RAW_ANNOTATION_START))?;
    let marker_candidate = text.slice(marker_start_index, text.len());
    if marker_candidate.contains(RAW_ANNOTATION_END) {
        return None;
    }
    let could_be_citation = pi_js_compat::js_json::JsString::from(RAW_CITATION_PREFIX).starts_with(&marker_candidate)
        || marker_candidate.starts_with(RAW_CITATION_PREFIX);
    could_be_citation.then_some(marker_start_index)
}

fn normalize_closed_citation_markers(
    state: &CitationTextState,
    text: &pi_js_compat::js_json::JsString,
) -> NormalizedCitationText {
    let mut current_state = state.clone();
    let mut normalized_text = pi_js_compat::js_json::JsString::default();
    let mut text_offset = 0;

    while let Some(relative_start) = text.slice(text_offset, text.len()).find(RAW_ANNOTATION_START) {
        let marker_start_index = text_offset + relative_start;
        let search_start = marker_start_index + 1;
        let Some(relative_end) = text.slice(search_start, text.len()).find(RAW_ANNOTATION_END) else {
            break;
        };
        let marker_end = search_start + relative_end + 1;

        let visible = append_visible_citation_text(&current_state, &text.slice(text_offset, marker_start_index));
        current_state = visible.state;
        normalized_text.push_str(&visible.text);

        let marker = text.slice(marker_start_index, marker_end);
        if is_raw_hosted_search_citation(&marker) {
            current_state.removed_citation = true;
        } else {
            let preserved = append_visible_citation_text(&current_state, &marker);
            current_state = preserved.state;
            normalized_text.push_str(&preserved.text);
        }
        text_offset = marker_end;
    }

    let trailing = append_visible_citation_text(&current_state, &text.slice(text_offset, text.len()));
    NormalizedCitationText {
        state: trailing.state,
        text: normalized_text + &trailing.text,
    }
}

pub(super) fn normalize_citation_text_delta(
    state: &CitationTextState,
    delta: &pi_js_compat::js_json::JsString,
) -> NormalizedCitationText {
    let combined_text = state.marker_buffer.clone() + delta;
    let marker_buffer_start = find_trailing_citation_buffer_start(&combined_text);
    let (stable_text, marker_buffer) = match marker_buffer_start {
        Some(index) => (
            combined_text.slice(0, index),
            combined_text.slice(index, combined_text.len()),
        ),
        None => (combined_text, pi_js_compat::js_json::JsString::default()),
    };
    let mut without_buffer = state.clone();
    without_buffer.marker_buffer = Default::default();
    let normalized = normalize_closed_citation_markers(&without_buffer, &stable_text);
    let mut next_state = normalized.state;
    next_state.marker_buffer = marker_buffer;
    NormalizedCitationText {
        state: next_state,
        text: normalized.text,
    }
}

pub(super) fn finish_citation_text(state: &CitationTextState) -> NormalizedCitationText {
    let mut current_state = state.clone();
    current_state.marker_buffer = Default::default();
    let mut normalized_text = pi_js_compat::js_json::JsString::default();

    if !state.marker_buffer.is_empty() {
        let preserved = append_visible_citation_text(&current_state, &state.marker_buffer);
        current_state = preserved.state;
        normalized_text = preserved.text;
    }

    if current_state.removed_citation {
        current_state.pending_whitespace = Default::default();
        current_state.removed_citation = false;
        return NormalizedCitationText {
            state: current_state,
            text: normalized_text,
        };
    }

    let pending = std::mem::take(&mut current_state.pending_whitespace);
    NormalizedCitationText {
        state: current_state,
        text: normalized_text + &pending,
    }
}

pub(super) fn normalize_citation_text(text: &pi_js_compat::js_json::JsString) -> pi_js_compat::js_json::JsString {
    let normalized = normalize_citation_text_delta(&create_citation_text_state(None), text);
    normalized.text + &finish_citation_text(&normalized.state).text
}
