//! Port of `packages/coding-agent/extensions/goal/src/goal-objective.ts`.

use pi_js_compat::js_json::JsString;

const CLAUSE_SEPARATOR: &str = "; ";

fn is_whole_clause_at(text: &JsString, index: usize, length: usize) -> bool {
    let starts_clause = index == 0 || (index >= 2 && text.slice(index - 2, index) == CLAUSE_SEPARATOR);
    let end = index + length;
    starts_clause && (end == text.len() || text.slice(end, end + 1) == ";")
}

/// `deduplicateCurrentGoalScope`.
pub fn deduplicate_current_goal_scope(reviewed_objective: &JsString, current_objective: &JsString) -> JsString {
    let mut deduplicated = reviewed_objective.to_owned();
    let mut kept_first_copy = false;
    let mut index = deduplicated.find(current_objective);

    while let Some(scope_index) = index {
        if !is_whole_clause_at(&deduplicated, scope_index, current_objective.len()) {
            index = deduplicated.find_from(current_objective, scope_index + 1);
        } else if !kept_first_copy {
            kept_first_copy = true;
            index = deduplicated.find_from(current_objective, scope_index + current_objective.len());
        } else {
            let removal_start = scope_index - CLAUSE_SEPARATOR.len();
            let tail = scope_index + current_objective.len();
            deduplicated.replace_range(removal_start..tail, "");
            index = deduplicated.find_from(current_objective, removal_start);
        }
    }

    deduplicated.trim()
}
