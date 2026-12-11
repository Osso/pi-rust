//! Restores the original file's line endings around edited line groups, diffing changed lines to pick each line's ending.

use super::*;
use pi_js_compat::unicode::{CARRIAGE_RETURN, LINE_FEED};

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
