//! Shared diff computation utilities for the edit and similar tools.

use pi_js_compat::js_json::{JsString, encode_node_utf8};
use tokio::io::AsyncReadExt;

use super::node_fs::node_promises_read_error;
use super::path_utils::resolve_to_cwd;
use crate::utils::child_process::node_error_code;
use crate::utils::paths::PathError;

use super::edit_primitives::generate_diff_string as core_generate_diff_string;
pub use super::edit_primitives::{
    AffectedLineGroup, AppliedEditsResult, Edit, EditError, FuzzyMatchResult, LineEnding, StripBomResult,
    TextReplacement, apply_edits_to_normalized_content, apply_replacements,
    apply_replacements_preserving_unchanged_lines, detect_line_ending, empty_old_text_error, fuzzy_find_text,
    generate_unified_patch, no_change_error, normalize_for_fuzzy_match, normalize_to_lf, not_found_error,
    restore_line_endings, restore_original_line_endings, strip_bom,
};
pub use super::jsdiff;

/// A diff with the first changed line in the new content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditDiffResult {
    pub diff: JsString,
    pub first_changed_line: Option<usize>,
}

/// Result of a preview computation: either a diff or the source error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditDiffOutcome {
    Diff(EditDiffResult),
    Error(JsString),
}

/// Generates a display-oriented diff with line numbers and context.
pub fn generate_diff_string(
    old_content: impl Into<JsString>,
    new_content: impl Into<JsString>,
    context_lines: usize,
) -> EditDiffResult {
    let old_content = old_content.into();
    let old_content = &old_content;
    let new_content = new_content.into();
    let new_content = &new_content;

    let result = core_generate_diff_string(old_content, new_content, context_lines);
    EditDiffResult {
        diff: result.diff,
        first_changed_line: result.first_changed_line,
    }
}

/// Computes the diff for one or more edits without applying them.
pub async fn compute_edits_diff(
    path: impl Into<JsString>,
    edits: &[Edit],
    cwd: impl Into<JsString>,
) -> Result<EditDiffOutcome, PathError> {
    let path = path.into();
    let path = &path;

    let absolute_path = resolve_to_cwd(path, cwd)?;
    let raw_content = match read_editable_file(&absolute_path, path).await {
        Ok(content) => content,
        Err(error) => return Ok(EditDiffOutcome::Error(error)),
    };

    let content = strip_bom(&raw_content).text;
    let normalized_content = normalize_to_lf(&content);
    Ok(
        match apply_edits_to_normalized_content(&normalized_content, edits, path) {
            Ok(applied) => EditDiffOutcome::Diff(generate_diff_string(&applied.base_content, &applied.new_content, 4)),
            Err(error) => EditDiffOutcome::Error(error.message),
        },
    )
}

async fn read_editable_file(absolute_path: &JsString, display_path: &JsString) -> Result<String, JsString> {
    let mut file = match tokio::fs::File::open(&encode_node_utf8(absolute_path)).await {
        Ok(file) => file,
        Err(error) => {
            return Err(JsString::from("Could not edit file: ")
                + display_path
                + format!(". Error code: {}.", node_error_code(&error)));
        }
    };
    let mut bytes = Vec::new();
    match file.read_to_end(&mut bytes).await {
        Ok(_) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) => Err(node_promises_read_error(&error, absolute_path)),
    }
}
