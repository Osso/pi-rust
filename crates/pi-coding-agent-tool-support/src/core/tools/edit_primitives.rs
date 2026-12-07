use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::fmt::{self, Display, Formatter};

use super::jsdiff::{self, Part};
use super::unicode::normalize_nfkc;

mod diff_render;
mod errors;
mod line_replacement;
mod matching;
mod restore_endings;
use errors::{CARRIAGE_RETURN, LINE_FEED, duplicate_error};
use line_replacement::{apply_matched_replacements_preserving_unchanged_lines, split_lines_with_endings};
use matching::{
    MatchContext, MatchedEdit, ensure_disjoint, ensure_nonempty_edits, find_initial_matches, match_edits,
    normalize_edits, select_replacement_base,
};

pub use diff_render::{generate_diff_string, generate_unified_patch};
pub use errors::{empty_old_text_error, no_change_error, not_found_error};
pub use line_replacement::apply_replacements;
pub use restore_endings::restore_original_line_endings;

/// The line-ending style selected by the source helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    CrLf,
    Lf,
}

impl LineEnding {
    /// Returns the exact source line-ending literal.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CrLf => "\r\n",
            Self::Lf => "\n",
        }
    }
}

/// The leading BOM, if present, and the remaining text.
#[derive(Debug)]
pub struct StripBomResult {
    pub bom: JsString,
    pub text: JsString,
}

/// A direct-module result record from exact or fuzzy text matching.
#[derive(Debug)]
pub struct FuzzyMatchResult {
    pub found: bool,
    pub index: f64,
    pub match_length: f64,
    pub used_fuzzy_match: bool,
    pub content_for_replacement: JsString,
}

/// A direct-module edit record with replacement text.
#[derive(Debug)]
pub struct Edit {
    pub old_text: JsString,
    pub new_text: JsString,
}

/// A replacement expressed in UTF-16 unit offsets of the base content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextReplacement {
    pub match_index: usize,
    pub match_length: usize,
    pub new_text: JsString,
}

/// A line range changed by the edit, with its content in the matching space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedLineGroup {
    pub start_line: usize,
    pub end_line: usize,
    pub edited_content: JsString,
    pub preserves_final_ending: bool,
}

/// A direct-module result record from edit application.
#[derive(Debug)]
pub struct AppliedEditsResult {
    pub base_content: JsString,
    pub new_content: JsString,
    pub affected_line_groups: Vec<AffectedLineGroup>,
}

/// Failure produced by exact-text edit application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError {
    pub message: JsString,
}

impl EditError {
    /// Creates an edit failure with the source message text.
    pub fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl Display for EditError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}

impl std::error::Error for EditError {}

/// Display-oriented diff output and the first changed new-file line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffStringResult {
    pub diff: JsString,
    pub first_changed_line: Option<usize>,
}

/// Detects the first line-ending style using the source's first-LF ordering.
pub fn detect_line_ending(content: impl Into<JsString>) -> LineEnding {
    let content = content.into();
    let content = &content;

    let Some(first_lf) = content.find('\n') else {
        return LineEnding::Lf;
    };
    let Some(first_crlf) = content.find("\r\n") else {
        return LineEnding::Lf;
    };

    if first_crlf < first_lf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    }
}

/// Replaces CRLF and then every remaining CR with LF.
pub fn normalize_to_lf(text: impl Into<JsString>) -> JsString {
    let text = text.into();
    let text = &text;

    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Restores LF to CRLF, including any CRLF already present in the input.
pub fn restore_line_endings(text: impl Into<JsString>, ending: LineEnding) -> JsString {
    let text = text.into();
    let text = &text;

    match ending {
        LineEnding::CrLf => text.replace('\n', "\r\n"),
        LineEnding::Lf => text.to_owned(),
    }
}

/// Removes exactly one leading UTF-8 BOM and returns it separately.
pub fn strip_bom(content: impl Into<JsString>) -> StripBomResult {
    let content = content.into();
    let content = &content;

    match content.strip_prefix('\u{feff}') {
        Some(text) => StripBomResult {
            bom: "\u{feff}".into(),
            text,
        },
        None => StripBomResult {
            bom: JsString::default(),
            text: content.to_owned(),
        },
    }
}

/// Normalizes text for fuzzy matching: NFKC, trailing whitespace, quotes, dashes, and spaces.
pub fn normalize_for_fuzzy_match(text: impl Into<JsString>) -> JsString {
    let text = text.into();
    let normalized = normalize_nfkc(&text);
    let lines = normalized.split('\n').map(|line| line.trim_end());
    let joined = JsString::join(lines, "\n");
    JsString::from_utf16(
        joined
            .units()
            .iter()
            .map(|unit| {
                char::from_u32(u32::from(*unit)).map_or(*unit, |character| normalize_fuzzy_character(character) as u16)
            })
            .collect(),
    )
}

fn normalize_fuzzy_character(character: char) -> char {
    match character {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => '\'',
        '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{00a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        other => other,
    }
}

/// Finds `old_text` exactly first, then through fuzzy normalization.
pub fn fuzzy_find_text(content: impl Into<JsString>, old_text: impl Into<JsString>) -> FuzzyMatchResult {
    let content = content.into();
    let old_text = old_text.into();
    match find_text(&content, &old_text) {
        Some(found) => FuzzyMatchResult {
            found: true,
            index: found.unit_index as f64,
            match_length: found.unit_length as f64,
            used_fuzzy_match: found.used_fuzzy_match,
            content_for_replacement: found.content_for_replacement,
        },
        None => FuzzyMatchResult {
            found: false,
            index: -1.0,
            match_length: 0.0,
            used_fuzzy_match: false,
            content_for_replacement: content,
        },
    }
}

struct TextMatch {
    unit_index: usize,
    unit_length: usize,
    used_fuzzy_match: bool,
    content_for_replacement: JsString,
}

fn find_text(content: &JsString, old_text: &JsString) -> Option<TextMatch> {
    if let Some(unit_index) = content.find(old_text) {
        return Some(TextMatch {
            unit_index,
            unit_length: old_text.len(),
            used_fuzzy_match: false,
            content_for_replacement: content.to_owned(),
        });
    }

    let fuzzy_content = normalize_for_fuzzy_match(content);
    let fuzzy_old_text = normalize_for_fuzzy_match(old_text);
    if fuzzy_old_text.is_empty() {
        return None;
    }
    let unit_index = fuzzy_content.find(&fuzzy_old_text)?;
    Some(TextMatch {
        unit_index,
        unit_length: fuzzy_old_text.len(),
        used_fuzzy_match: true,
        content_for_replacement: fuzzy_content,
    })
}

fn find_text_occurrences(content: &JsString, old_text: &JsString) -> Vec<(usize, usize)> {
    if old_text.is_empty() {
        return Vec::new();
    }
    let mut occurrences = Vec::new();
    let mut start = 0;
    while let Some(index) = content.find_from(old_text, start) {
        occurrences.push((index, old_text.len()));
        start = index + 1;
    }
    occurrences
}

/// Applies one or more exact-text replacements to LF-normalized content.
pub fn apply_edits_to_normalized_content(
    normalized_content: impl Into<JsString>,
    edits: &[Edit],
    path: impl Into<JsString>,
) -> Result<AppliedEditsResult, EditError> {
    let normalized_content = normalized_content.into();
    let path = path.into();
    let normalized_edits = normalize_edits(edits);
    ensure_nonempty_edits(&normalized_edits, &path)?;

    let initial_matches = find_initial_matches(&normalized_content, &normalized_edits);
    let replacement_base_content = select_replacement_base(&normalized_content, &initial_matches);

    let match_context = MatchContext {
        original_content: &normalized_content,
        replacement_base_content: &replacement_base_content,
        path: &path,
        total_edits: normalized_edits.len(),
    };
    let matched_edits = match_edits(&normalized_edits, &initial_matches, &match_context)?;
    ensure_disjoint(&matched_edits, &path)?;
    let (new_content, affected_line_groups) = apply_matched_replacements_preserving_unchanged_lines(
        &normalized_content,
        &replacement_base_content,
        &matched_edits,
    )?;

    if normalized_content == new_content {
        return Err(no_change_error(&path, normalized_edits.len()));
    }
    Ok(AppliedEditsResult {
        base_content: normalized_content,
        new_content,
        affected_line_groups,
    })
}
