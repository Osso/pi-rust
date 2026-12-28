//! Matches each edit against the normalized content: fuzzy fallback, unique-match and disjointness checks.

use super::*;

pub(super) fn find_initial_matches(content: &JsString, edits: &[Edit]) -> Vec<FuzzyMatchResult> {
    edits
        .iter()
        .map(|edit| fuzzy_find_text(content, &edit.old_text))
        .collect()
}

pub(super) fn select_replacement_base(content: &JsString, matches: &[FuzzyMatchResult]) -> JsString {
    if matches.iter().any(|found| found.used_fuzzy_match) {
        normalize_for_fuzzy_match(content)
    } else {
        content.clone()
    }
}

pub(super) fn normalize_edits(edits: &[Edit]) -> Vec<Edit> {
    edits
        .iter()
        .map(|edit| Edit {
            old_text: normalize_to_lf(&edit.old_text),
            new_text: normalize_to_lf(&edit.new_text),
        })
        .collect()
}

pub(super) fn ensure_nonempty_edits(edits: &[Edit], path: &JsString) -> Result<(), EditError> {
    for (index, edit) in edits.iter().enumerate() {
        if edit.old_text.is_empty() {
            return Err(empty_old_text_error(path, index, edits.len()));
        }
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct MatchedEdit {
    pub(super) edit_index: usize,
    pub(super) replacement: TextReplacement,
    pub(super) in_original: bool,
}

pub(super) struct MatchContext<'a> {
    pub(super) original_content: &'a JsString,
    pub(super) replacement_base_content: &'a JsString,
    pub(super) path: &'a JsString,
    pub(super) total_edits: usize,
}

pub(super) fn match_edits(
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
        return Err(not_found_error(
            context.path,
            index,
            context.total_edits,
            context.original_content,
            &edit.old_text,
        ));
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

pub(super) fn ensure_disjoint(matched: &[MatchedEdit], path: &JsString) -> Result<(), EditError> {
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
