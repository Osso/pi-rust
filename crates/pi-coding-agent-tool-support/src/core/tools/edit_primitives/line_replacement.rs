//! Applies matched replacements by line span, groups them per affected line range, and merges edited lines with unchanged original lines.

use super::*;

pub(super) fn split_lines_with_endings(content: &JsString) -> Vec<JsString> {
    content.split_inclusive('\n').collect()
}

struct LineSpan {
    start: usize,
    end: usize,
}

/// Split on newlines with endings restored, keeping a final part even
/// when empty, so a normalized whitespace-only last line still counts as a line.
fn split_line_parts(content: &JsString) -> Vec<JsString> {
    let mut parts: Vec<JsString> = content.split_inclusive('\n').collect();
    if parts.last().is_none_or(|last| last.ends_with("\n")) {
        parts.push(JsString::default());
    }
    parts
}

fn get_line_spans(content: &JsString) -> Vec<LineSpan> {
    let mut offset = 0;
    split_line_parts(content)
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

struct ReplacementGroup {
    start_line: usize,
    end_line: usize,
    in_original: bool,
    replacements: Vec<MatchedEdit>,
}

pub(super) fn apply_matched_replacements_preserving_unchanged_lines(
    original_content: &JsString,
    base_content: &JsString,
    replacements: &[MatchedEdit],
) -> Result<(JsString, Vec<AffectedLineGroup>), EditError> {
    let original_lines = split_line_parts(original_content);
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
