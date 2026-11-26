use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::fmt::{self, Display, Formatter};

use super::jsdiff::{self, Part};
use super::unicode::normalize_nfkc;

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
            text: text.to_owned(),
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

fn find_initial_matches(content: &JsString, edits: &[Edit]) -> Vec<FuzzyMatchResult> {
    edits
        .iter()
        .map(|edit| fuzzy_find_text(content, &edit.old_text))
        .collect()
}

fn select_replacement_base(content: &JsString, matches: &[FuzzyMatchResult]) -> JsString {
    if matches.iter().any(|found| found.used_fuzzy_match) {
        normalize_for_fuzzy_match(content)
    } else {
        content.clone()
    }
}

fn normalize_edits(edits: &[Edit]) -> Vec<Edit> {
    edits
        .iter()
        .map(|edit| Edit {
            old_text: normalize_to_lf(&edit.old_text),
            new_text: normalize_to_lf(&edit.new_text),
        })
        .collect()
}

fn ensure_nonempty_edits(edits: &[Edit], path: &JsString) -> Result<(), EditError> {
    for (index, edit) in edits.iter().enumerate() {
        if edit.old_text.is_empty() {
            return Err(empty_old_text_error(path, index, edits.len()));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct MatchedEdit {
    edit_index: usize,
    replacement: TextReplacement,
    in_original: bool,
}

struct MatchContext<'a> {
    original_content: &'a JsString,
    replacement_base_content: &'a JsString,
    path: &'a JsString,
    total_edits: usize,
}

fn match_edits(
    edits: &[Edit],
    initial_matches: &[FuzzyMatchResult],
    context: &MatchContext<'_>,
) -> Result<Vec<MatchedEdit>, EditError> {
    let mut matched = edits
        .iter()
        .zip(initial_matches)
        .enumerate()
        .map(|(index, (edit, found))| match_one_edit(index, edit, found, context))
        .collect::<Result<Vec<_>, _>>()?;
    matched.sort_by_key(|edit| edit.replacement.match_index);
    Ok(matched)
}

fn match_one_edit(
    index: usize,
    edit: &Edit,
    found: &FuzzyMatchResult,
    context: &MatchContext<'_>,
) -> Result<MatchedEdit, EditError> {
    if !found.found {
        return Err(not_found_error(context.path, index, context.total_edits));
    }
    let (in_original, search_content, search_text) = match_search_space(edit, found, context);
    ensure_unique_match(index, search_content, &search_text, context)?;

    Ok(MatchedEdit {
        edit_index: index,
        replacement: TextReplacement {
            match_index: found.index as usize,
            match_length: found.match_length as usize,
            new_text: edit.new_text.clone(),
        },
        in_original,
    })
}

fn match_search_space<'a>(
    edit: &Edit,
    found: &FuzzyMatchResult,
    context: &MatchContext<'a>,
) -> (bool, &'a JsString, JsString) {
    let in_original = !found.used_fuzzy_match;
    let content = if in_original {
        context.original_content
    } else {
        context.replacement_base_content
    };
    let text = if in_original {
        edit.old_text.clone()
    } else {
        normalize_for_fuzzy_match(&edit.old_text)
    };
    (in_original, content, text)
}

fn ensure_unique_match(
    edit_index: usize,
    content: &JsString,
    old_text: &JsString,
    context: &MatchContext<'_>,
) -> Result<(), EditError> {
    let occurrences = find_text_occurrences(content, old_text);
    if occurrences.len() > 1 {
        return Err(duplicate_error(
            context.path,
            edit_index,
            context.total_edits,
            occurrences.len(),
            content,
            old_text,
        ));
    }
    Ok(())
}

fn ensure_disjoint(matched: &[MatchedEdit], path: &JsString) -> Result<(), EditError> {
    for in_original in [true, false] {
        let same_content = matched
            .iter()
            .filter(|edit| edit.in_original == in_original)
            .collect::<Vec<_>>();
        for pair in same_content.windows(2) {
            let previous = &pair[0].replacement;
            let current = &pair[1].replacement;
            if previous.match_index + previous.match_length > current.match_index {
                return Err(EditError::new(
                    JsString::from(format!(
                        "edits[{}] and edits[{}] overlap in ",
                        pair[0].edit_index, pair[1].edit_index
                    )) + path
                        + ". Merge them into one edit or target disjoint regions.",
                ));
            }
        }
    }
    Ok(())
}

pub fn empty_old_text_error(path: impl Into<JsString>, edit_index: usize, total_edits: usize) -> EditError {
    let path = path.into();
    let path = &path;

    let prefix = if total_edits == 1 {
        "oldText must not be empty in ".to_owned()
    } else {
        format!("edits[{edit_index}].oldText must not be empty in ")
    };
    EditError::new(JsString::from(prefix) + path + ".")
}

pub fn not_found_error(path: impl Into<JsString>, edit_index: usize, total_edits: usize) -> EditError {
    let path = path.into();
    let path = &path;

    if total_edits == 1 {
        EditError::new(
            JsString::from("Could not find the exact text in ")
                + path
                + ". The old text must match exactly including all whitespace and newlines.",
        )
    } else {
        EditError::new(
            JsString::from(format!("Could not find edits[{edit_index}] in "))
                + path
                + ". The oldText must match exactly including all whitespace and newlines.",
        )
    }
}

const DEFAULT_DUPLICATE_CONTEXT_MATCHES: usize = 5;
const DEFAULT_DUPLICATE_CONTEXT_LINES: usize = 2;
const DEFAULT_CONTEXT_LINE_MAX_LENGTH: usize = 160;
const CARRIAGE_RETURN: u16 = 0x000d;
const LINE_FEED: u16 = 0x000a;

fn line_number_at_offset(content: &JsString, offset: usize) -> usize {
    content.units()[..offset.min(content.len())]
        .iter()
        .filter(|unit| **unit == LINE_FEED)
        .count()
        + 1
}

fn truncate_context_line(line: &JsString) -> JsString {
    if line.len() <= DEFAULT_CONTEXT_LINE_MAX_LENGTH {
        line.clone()
    } else {
        line.slice(0, DEFAULT_CONTEXT_LINE_MAX_LENGTH - 1) + "…"
    }
}

fn pad_left(value: usize, width: usize) -> String {
    format!("{value:>width$}")
}

fn format_duplicate_match_block(
    content: &JsString,
    lines: &[JsString],
    ordinal: usize,
    index: usize,
    length: usize,
) -> JsString {
    let start_line = line_number_at_offset(content, index);
    let end_line = line_number_at_offset(content, index + length.saturating_sub(1));
    let first_context_line = start_line.saturating_sub(DEFAULT_DUPLICATE_CONTEXT_LINES).max(1);
    let last_context_line = (end_line + DEFAULT_DUPLICATE_CONTEXT_LINES).min(lines.len());
    let line_number_width = lines.len().to_string().len();
    let context = (first_context_line..=last_context_line).map(|line_number| {
        let marker = if line_number >= start_line && line_number <= end_line {
            ">"
        } else {
            " "
        };
        let padded = pad_left(line_number, line_number_width);
        let text = lines.get(line_number - 1).cloned().unwrap_or_default();
        JsString::from(format!("{marker} {padded}: ")) + truncate_context_line(&text)
    });
    JsString::from(format!("{}) line {start_line}\n", ordinal + 1)) + JsString::join(context, "\n")
}

fn format_duplicate_match_contexts(content: &JsString, old_text: &JsString) -> JsString {
    let occurrences = find_text_occurrences(content, old_text);
    if occurrences.is_empty() {
        return JsString::default();
    }
    let mut lines = content.split('\n').collect::<Vec<_>>();
    if lines.len() > 1 && lines.last().is_some_and(JsString::is_empty) {
        lines.pop();
    }
    let blocks = occurrences
        .iter()
        .take(DEFAULT_DUPLICATE_CONTEXT_MATCHES)
        .enumerate()
        .map(|(ordinal, (index, length))| format_duplicate_match_block(content, &lines, ordinal, *index, *length));
    let omitted_count = occurrences.len().saturating_sub(DEFAULT_DUPLICATE_CONTEXT_MATCHES);
    let omitted = if omitted_count > 0 {
        format!("\n... {omitted_count} more match(es) omitted.")
    } else {
        String::new()
    };
    JsString::from("\n\nDuplicate match context:\n") + JsString::join(blocks, "\n\n") + omitted
}

fn duplicate_error(
    path: &JsString,
    edit_index: usize,
    total_edits: usize,
    occurrences: usize,
    content: &JsString,
    old_text: &JsString,
) -> EditError {
    let context = format_duplicate_match_contexts(content, old_text);
    if total_edits == 1 {
        EditError::new(
            JsString::from(format!("Found {occurrences} occurrences of the text in "))
                + path
                + ". The text must be unique. Please provide more context to make it unique."
                + context,
        )
    } else {
        EditError::new(
            JsString::from(format!("Found {occurrences} occurrences of edits[{edit_index}] in "))
                + path
                + ". Each oldText must be unique. Please provide more context to make it unique."
                + context,
        )
    }
}

pub fn no_change_error(path: impl Into<JsString>, total_edits: usize) -> EditError {
    let path = path.into();
    let path = &path;

    if total_edits == 1 {
        EditError::new(
            JsString::from("No changes made to ")
                + path
                + ". The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected.",
        )
    } else {
        EditError::new(JsString::from("No changes made to ") + path + ". The replacements produced identical content.")
    }
}

fn split_lines_with_endings(content: &JsString) -> Vec<JsString> {
    content.split_inclusive('\n').collect()
}

struct LineSpan {
    start: usize,
    end: usize,
}

fn get_line_spans(content: &JsString) -> Vec<LineSpan> {
    let mut offset = 0;
    split_lines_with_endings(content)
        .into_iter()
        .map(|line| {
            let span = LineSpan {
                start: offset,
                end: offset + line.len(),
            };
            offset = span.end;
            span
        })
        .collect()
}

fn get_replacement_line_range(lines: &[LineSpan], replacement: &TextReplacement) -> Result<(usize, usize), EditError> {
    let replacement_start = replacement.match_index;
    let replacement_end = replacement.match_index + replacement.match_length;

    let start_line = lines
        .iter()
        .position(|line| replacement_start >= line.start && replacement_start < line.end)
        .ok_or_else(|| EditError::new("Replacement range is outside the base content."))?;

    let mut end_line = start_line;
    while end_line < lines.len() && lines[end_line].end < replacement_end {
        end_line += 1;
    }
    if end_line >= lines.len() {
        return Err(EditError::new("Replacement range is outside the base content."));
    }
    Ok((start_line, end_line + 1))
}

pub fn apply_replacements(content: impl Into<JsString>, replacements: &[TextReplacement], offset: usize) -> JsString {
    let content = content.into();
    let content = &content;

    let mut result = content.to_owned();
    for replacement in replacements.iter().rev() {
        let start = replacement.match_index - offset;
        result.replace_range(start..start + replacement.match_length, &replacement.new_text);
    }
    result
}

/// Applies replacements matched against `base_content` to `original_content`, preserving
/// unchanged line blocks from the original.
pub fn apply_replacements_preserving_unchanged_lines(
    original_content: impl Into<JsString>,
    base_content: impl Into<JsString>,
    replacements: &[TextReplacement],
) -> Result<JsString, EditError> {
    let matched = replacements
        .iter()
        .cloned()
        .map(|replacement| MatchedEdit {
            edit_index: 0,
            replacement,
            in_original: false,
        })
        .collect::<Vec<_>>();
    apply_matched_replacements_preserving_unchanged_lines(&original_content.into(), &base_content.into(), &matched)
        .map(|(content, _)| content)
}

struct ReplacementGroup {
    start_line: usize,
    end_line: usize,
    in_original: bool,
    replacements: Vec<MatchedEdit>,
}

fn apply_matched_replacements_preserving_unchanged_lines(
    original_content: &JsString,
    base_content: &JsString,
    replacements: &[MatchedEdit],
) -> Result<(JsString, Vec<AffectedLineGroup>), EditError> {
    let original_lines = split_lines_with_endings(original_content);
    let original_spans = get_line_spans(original_content);
    let base_spans = get_line_spans(base_content);
    ensure_matching_line_counts(original_lines.len(), base_spans.len())?;

    let groups = group_matched_replacements(&original_spans, &base_spans, replacements)?;
    let affected = groups
        .iter()
        .map(|group| {
            let (content, spans) = if group.in_original {
                (original_content, &original_spans)
            } else {
                (base_content, &base_spans)
            };
            apply_replacement_group(content, spans, group)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let new_content = merge_original_and_edited_lines(&original_lines, &affected)?;
    Ok((new_content, affected))
}

fn ensure_matching_line_counts(original_count: usize, base_count: usize) -> Result<(), EditError> {
    if original_count != base_count {
        return Err(EditError::new(
            "Cannot preserve unchanged lines because the base content has a different line count.",
        ));
    }
    Ok(())
}

fn apply_replacement_group(
    content: &JsString,
    spans: &[LineSpan],
    group: &ReplacementGroup,
) -> Result<AffectedLineGroup, EditError> {
    let start = spans
        .get(group.start_line)
        .ok_or_else(|| EditError::new("Replacement range is outside the base content."))?
        .start;
    let end = group
        .end_line
        .checked_sub(1)
        .and_then(|index| spans.get(index))
        .ok_or_else(|| EditError::new("Replacement range is outside the base content."))?
        .end;
    let replacements = group
        .replacements
        .iter()
        .map(|matched| matched.replacement.clone())
        .collect::<Vec<_>>();
    let edited_content = apply_replacements(content.slice(start, end), &replacements, start);
    let preserves_final_ending = group.replacements.iter().all(|matched| {
        matched
            .replacement
            .match_index
            .checked_add(matched.replacement.match_length)
            .is_some_and(|match_end| match_end < end)
    });
    Ok(AffectedLineGroup {
        start_line: group.start_line,
        end_line: group.end_line,
        edited_content,
        preserves_final_ending,
    })
}

fn merge_original_and_edited_lines(
    original_lines: &[JsString],
    affected_groups: &[AffectedLineGroup],
) -> Result<JsString, EditError> {
    let mut pieces = Vec::new();
    let mut original_line_index = 0;
    for group in affected_groups {
        let unchanged = original_lines
            .get(original_line_index..group.start_line)
            .ok_or_else(|| EditError::new("Replacement range is outside the base content."))?;
        pieces.extend(unchanged.iter().cloned());
        pieces.push(group.edited_content.clone());
        original_line_index = group.end_line;
    }
    let remaining = original_lines
        .get(original_line_index..)
        .ok_or_else(|| EditError::new("Replacement range is outside the base content."))?;
    pieces.extend(remaining.iter().cloned());
    Ok(JsString::join(pieces, ""))
}

fn group_matched_replacements(
    original_spans: &[LineSpan],
    base_spans: &[LineSpan],
    replacements: &[MatchedEdit],
) -> Result<Vec<ReplacementGroup>, EditError> {
    let mut located = locate_matched_replacements(original_spans, base_spans, replacements)?;
    located.sort_by_key(|(start_line, _, replacement)| (*start_line, replacement.replacement.match_index));

    let mut groups = Vec::new();
    for (start_line, end_line, replacement) in located {
        append_grouped_replacement(&mut groups, start_line, end_line, replacement)?;
    }
    Ok(groups)
}

fn locate_matched_replacements(
    original_spans: &[LineSpan],
    base_spans: &[LineSpan],
    replacements: &[MatchedEdit],
) -> Result<Vec<(usize, usize, MatchedEdit)>, EditError> {
    replacements
        .iter()
        .map(|replacement| {
            let spans = if replacement.in_original {
                original_spans
            } else {
                base_spans
            };
            let (start, end) = get_replacement_line_range(spans, &replacement.replacement)?;
            Ok((start, end, replacement.clone()))
        })
        .collect()
}

fn append_grouped_replacement(
    groups: &mut Vec<ReplacementGroup>,
    start_line: usize,
    end_line: usize,
    replacement: MatchedEdit,
) -> Result<(), EditError> {
    if let Some(current) = groups.last_mut()
        && start_line < current.end_line
    {
        if let Some(other) = current
            .replacements
            .iter()
            .find(|other| other.in_original != replacement.in_original)
        {
            return Err(EditError::new(format!(
                "edits[{}] and edits[{}] change the same line, but only one matched exactly. Merge them into one edit.",
                other.edit_index, replacement.edit_index
            )));
        }
        current.end_line = current.end_line.max(end_line);
        current.replacements.push(replacement);
        return Ok(());
    }

    groups.push(ReplacementGroup {
        start_line,
        end_line,
        in_original: replacement.in_original,
        replacements: vec![replacement],
    });
    Ok(())
}

/// Restores original line endings outside the edited line groups.
pub fn restore_original_line_endings(
    original: impl Into<JsString>,
    normalized_base: impl Into<JsString>,
    affected_line_groups: &[AffectedLineGroup],
) -> Result<JsString, EditError> {
    let original = original.into();
    let normalized_base = normalized_base.into();
    let original_lines = split_original_lines(&original);
    let base_lines = split_lines_with_endings(&normalized_base);
    let mut chunks = Vec::new();
    let mut original_line_index = 0;

    for group in affected_line_groups {
        let Some(unchanged) = original_lines.get(original_line_index..group.start_line) else {
            return Err(EditError::new(
                "Cannot restore original line endings for the edited line group.",
            ));
        };
        chunks.extend(unchanged.iter().cloned());
        chunks.push(restore_edited_group(&original, &original_lines, &base_lines, group)?);
        original_line_index = group.end_line;
    }
    let Some(remaining) = original_lines.get(original_line_index..) else {
        return Err(EditError::new(
            "Cannot restore original line endings for the edited line group.",
        ));
    };
    chunks.extend(remaining.iter().cloned());
    Ok(join_line_pieces(&chunks))
}

fn split_original_lines(content: &JsString) -> Vec<JsString> {
    let units = content.units();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < units.len() {
        let end = match units[index] {
            CARRIAGE_RETURN if units.get(index + 1) == Some(&LINE_FEED) => Some(index + 2),
            CARRIAGE_RETURN | LINE_FEED => Some(index + 1),
            _ => None,
        };
        if let Some(end) = end {
            lines.push(content.slice(start, end));
            start = end;
            index = end;
        } else {
            index += 1;
        }
    }
    if start < units.len() {
        lines.push(content.slice(start, units.len()));
    }
    lines
}

fn restore_edited_group(
    original: &JsString,
    original_lines: &[JsString],
    base_lines: &[JsString],
    group: &AffectedLineGroup,
) -> Result<JsString, EditError> {
    let base_group = lines_in_range(base_lines, group.start_line, group.end_line)?;
    let edited_lines = split_lines_with_endings(&group.edited_content);
    let (prefix, suffix) = count_unchanged_edges(base_group, &edited_lines);
    let first_changed = group.start_line + prefix;
    let end_changed = group.end_line.saturating_sub(suffix);
    let changed_base = lines_in_range(base_lines, first_changed, end_changed)?;
    let edited_end = edited_lines.len().saturating_sub(suffix);
    let changed_edited = lines_in_range(&edited_lines, prefix, edited_end)?;

    let mut chunks = lines_in_range(original_lines, group.start_line, first_changed)?.to_vec();
    chunks.extend(restore_changed_lines(
        original,
        original_lines,
        first_changed,
        changed_base,
        changed_edited,
    )?);
    chunks.extend(
        lines_in_range(original_lines, end_changed, group.end_line)?
            .iter()
            .cloned(),
    );
    let restored = join_line_pieces(&chunks);
    Ok(preserve_group_final_ending(restored, original_lines, group))
}

fn preserve_group_final_ending(restored: JsString, original_lines: &[JsString], group: &AffectedLineGroup) -> JsString {
    if !group.preserves_final_ending {
        return restored;
    }
    let original_ending = group
        .end_line
        .checked_sub(1)
        .and_then(|index| original_lines.get(index))
        .map(|line| ending_of(Some(line)))
        .unwrap_or_default();
    let restored_ending = ending_of(Some(&restored));
    if restored_ending.is_empty() || original_ending.is_empty() {
        return restored;
    }
    restored.slice(0, restored.len() - restored_ending.len()) + original_ending
}

fn lines_in_range(lines: &[JsString], start: usize, end: usize) -> Result<&[JsString], EditError> {
    lines
        .get(start..end)
        .ok_or_else(|| EditError::new("Cannot restore original line endings for the edited line group."))
}

fn restore_changed_lines(
    original: &JsString,
    original_lines: &[JsString],
    first_changed: usize,
    changed_base: &[JsString],
    changed_edited: &[JsString],
) -> Result<Vec<JsString>, EditError> {
    let old_text = JsString::join(changed_base, "");
    let new_text = JsString::join(changed_edited, "");
    let parts = jsdiff::diff_lines(old_text, new_text);
    restore_diff_parts(original, original_lines, first_changed, &parts)
}

struct RestoreDiffState {
    base_index: usize,
    removed_start: Option<usize>,
    chunks: Vec<JsString>,
}

fn restore_diff_parts(
    original: &JsString,
    original_lines: &[JsString],
    first_changed: usize,
    parts: &[Part],
) -> Result<Vec<JsString>, EditError> {
    let mut state = RestoreDiffState {
        base_index: first_changed,
        removed_start: None,
        chunks: Vec::new(),
    };
    for part in parts {
        restore_diff_part(original, original_lines, part, &mut state)?;
    }
    Ok(state.chunks)
}

fn restore_diff_part(
    original: &JsString,
    original_lines: &[JsString],
    part: &Part,
    state: &mut RestoreDiffState,
) -> Result<(), EditError> {
    let lines = split_lines_with_endings(&part.value);
    if part.removed {
        state.removed_start = Some(state.base_index);
    } else if part.added {
        let ending = hunk_ending(original, original_lines, state.removed_start, state.base_index);
        state
            .chunks
            .extend(lines.iter().map(|line| replace_trailing_lf(line, &ending)));
    } else {
        let end = state.base_index + lines.len();
        state
            .chunks
            .extend(lines_in_range(original_lines, state.base_index, end)?.iter().cloned());
    }
    if !part.added {
        state.base_index += lines.len();
    }
    if !part.removed {
        state.removed_start = None;
    }
    Ok(())
}

fn count_unchanged_edges(base: &[JsString], edited: &[JsString]) -> (usize, usize) {
    let mut prefix = 0;
    while prefix < base.len() && prefix < edited.len() && base[prefix] == edited[prefix] {
        prefix += 1;
    }
    let max_suffix = base.len().min(edited.len()).saturating_sub(prefix);
    let mut suffix = 0;
    while suffix < max_suffix && base[base.len() - 1 - suffix] == edited[edited.len() - 1 - suffix] {
        suffix += 1;
    }
    (prefix, suffix)
}

fn ending_of(line: Option<&JsString>) -> JsString {
    let Some(units) = line.map(JsString::units) else {
        return JsString::default();
    };
    if units.ends_with(&[CARRIAGE_RETURN, LINE_FEED]) {
        "\r\n".into()
    } else if units.ends_with(&[LINE_FEED]) {
        "\n".into()
    } else if units.ends_with(&[CARRIAGE_RETURN]) {
        "\r".into()
    } else {
        JsString::default()
    }
}

fn first_line_ending(original: &JsString) -> JsString {
    let units = original.units();
    for (index, unit) in units.iter().enumerate() {
        match *unit {
            CARRIAGE_RETURN if units.get(index + 1) == Some(&LINE_FEED) => return "\r\n".into(),
            CARRIAGE_RETURN => return "\r".into(),
            LINE_FEED => return "\n".into(),
            _ => {}
        }
    }
    "\n".into()
}

fn hunk_ending(
    original: &JsString,
    original_lines: &[JsString],
    removed_start: Option<usize>,
    base_index: usize,
) -> JsString {
    let ending = neighboring_line_ending(original_lines, removed_start, base_index)
        .unwrap_or_else(|| first_line_ending(original));
    if ending == "\r" && original.units().contains(&LINE_FEED) {
        "\n".into()
    } else {
        ending
    }
}

fn neighboring_line_ending(
    original_lines: &[JsString],
    removed_start: Option<usize>,
    base_index: usize,
) -> Option<JsString> {
    let neighbors = if let Some(start) = removed_start {
        [Some(start), start.checked_sub(1)]
    } else {
        [base_index.checked_sub(1), Some(base_index)]
    };
    for index in neighbors.into_iter().flatten() {
        let Some(line) = original_lines.get(index) else {
            continue;
        };
        let ending = ending_of(Some(line));
        if !ending.is_empty() {
            return Some(ending);
        }
    }
    None
}

fn replace_trailing_lf(line: &JsString, ending: &JsString) -> JsString {
    if line.units().last() == Some(&LINE_FEED) {
        line.slice(0, line.len() - 1) + ending
    } else {
        line.clone()
    }
}

fn join_line_pieces(pieces: &[JsString]) -> JsString {
    let mut joined = Vec::with_capacity(pieces.len().saturating_mul(2));
    let mut ends_with_cr = false;
    for piece in pieces.iter().filter(|piece| !piece.is_empty()) {
        let starts_with_lf = piece.units().first() == Some(&LINE_FEED);
        if ends_with_cr && starts_with_lf {
            joined.push(JsString::from("\n"));
        }
        joined.push(piece.clone());
        ends_with_cr = piece.units().last() == Some(&CARRIAGE_RETURN);
    }
    JsString::join(joined, "")
}

/// Generates a standard unified patch with file headers only.
pub fn generate_unified_patch(
    path: impl Into<JsString>,
    old_content: impl Into<JsString>,
    new_content: impl Into<JsString>,
    context_lines: usize,
) -> JsString {
    let path = path.into();
    let path = &path;
    let old_content = old_content.into();
    let old_content = &old_content;
    let new_content = new_content.into();
    let new_content = &new_content;

    jsdiff::create_two_files_patch(path, old_content, new_content, context_lines)
}

/// Generates a display-oriented diff string with line numbers and context.
pub fn generate_diff_string(
    old_content: impl Into<JsString>,
    new_content: impl Into<JsString>,
    context_lines: usize,
) -> DiffStringResult {
    let old_content = old_content.into();
    let old_content = &old_content;
    let new_content = new_content.into();
    let new_content = &new_content;

    let parts = jsdiff::diff_lines(old_content, new_content);
    let old_lines = old_content.split('\n').collect::<Vec<_>>();
    let new_lines = new_content.split('\n').collect::<Vec<_>>();
    let line_num_width = old_lines.len().max(new_lines.len()).to_string().len();

    let mut renderer = DiffRenderer {
        output: Vec::new(),
        old_line_num: 1,
        new_line_num: 1,
        line_num_width,
        first_changed_line: None,
    };
    let mut last_was_change = false;
    for (index, part) in parts.iter().enumerate() {
        if part.added || part.removed {
            renderer.push_change(part);
            last_was_change = true;
            continue;
        }
        let next_part_is_change = parts.get(index + 1).is_some_and(|next| next.added || next.removed);
        renderer.push_context(part, context_lines, last_was_change, next_part_is_change);
        last_was_change = false;
    }

    DiffStringResult {
        diff: JsString::join(renderer.output, "\n"),
        first_changed_line: renderer.first_changed_line,
    }
}

struct DiffRenderer {
    output: Vec<JsString>,
    old_line_num: usize,
    new_line_num: usize,
    line_num_width: usize,
    first_changed_line: Option<usize>,
}

impl DiffRenderer {
    fn push_change(&mut self, part: &Part) {
        self.first_changed_line.get_or_insert(self.new_line_num);
        for line in split_part_lines(&part.value) {
            if part.added {
                self.output.push(
                    JsString::from(format!("+{:>width$} ", self.new_line_num, width = self.line_num_width)) + line,
                );
                self.new_line_num += 1;
            } else {
                self.output.push(
                    JsString::from(format!("-{:>width$} ", self.old_line_num, width = self.line_num_width)) + line,
                );
                self.old_line_num += 1;
            }
        }
    }

    fn push_context(&mut self, part: &Part, context_lines: usize, has_leading_change: bool, has_trailing_change: bool) {
        let raw = split_part_lines(&part.value);
        if has_leading_change && has_trailing_change {
            self.push_surrounded_context(&raw, context_lines);
        } else if has_leading_change {
            self.push_trailing_context(&raw, context_lines);
        } else if has_trailing_change {
            self.push_leading_context(&raw, context_lines);
        } else {
            self.skip_lines(raw.len());
        }
    }

    fn push_surrounded_context(&mut self, raw: &[JsString], context_lines: usize) {
        if raw.len() <= context_lines * 2 {
            self.push_context_lines(raw);
            return;
        }
        self.push_context_lines(&raw[..context_lines]);
        let skipped = raw.len() - context_lines * 2;
        self.push_skipped(skipped);
        self.push_context_lines(&raw[raw.len() - context_lines..]);
    }

    fn push_trailing_context(&mut self, raw: &[JsString], context_lines: usize) {
        let shown = context_lines.min(raw.len());
        self.push_context_lines(&raw[..shown]);
        let skipped = raw.len() - shown;
        if skipped > 0 {
            self.push_skipped(skipped);
        }
    }

    fn push_leading_context(&mut self, raw: &[JsString], context_lines: usize) {
        let skipped = raw.len().saturating_sub(context_lines);
        if skipped > 0 {
            self.push_skipped(skipped);
        }
        self.push_context_lines(&raw[skipped..]);
    }

    fn push_context_lines(&mut self, lines: &[JsString]) {
        for line in lines {
            self.output
                .push(JsString::from(format!(" {:>width$} ", self.old_line_num, width = self.line_num_width)) + line);
            self.old_line_num += 1;
            self.new_line_num += 1;
        }
    }

    fn push_skipped(&mut self, skipped: usize) {
        self.output
            .push(format!(" {} ...", " ".repeat(self.line_num_width)).into());
        self.skip_lines(skipped);
    }

    fn skip_lines(&mut self, skipped: usize) {
        self.old_line_num += skipped;
        self.new_line_num += skipped;
    }
}

fn split_part_lines(value: &JsString) -> Vec<JsString> {
    let mut raw = value.split('\n').collect::<Vec<_>>();
    if raw.last().is_some_and(JsString::is_empty) {
        raw.pop();
    }
    raw
}
