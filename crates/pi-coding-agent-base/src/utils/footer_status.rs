use indexmap::IndexMap;
use pi_js_compat::{js_json::JsString, string::trim_js_units};

const MISSION_STATUS_KEY: &str = "mission";
const GOAL_STATUS_KEY: &str = "goal";

/// Replace control whitespace with spaces, collapse spaces, and apply JS trim.
pub fn sanitize_footer_status_text(text: impl Into<JsString>) -> JsString {
    sanitize_status_units(text.into().units())
}

fn sanitize_status_units(units: &[u16]) -> JsString {
    let mut output = Vec::with_capacity(units.len());
    append_status_units(&mut output, units);
    JsString::from_utf16(output)
}

fn append_status_units(output: &mut Vec<u16>, units: &[u16]) {
    let mut previous_was_space = false;
    for &unit in trim_js_units(units) {
        let unit = if matches!(unit, 9 | 10 | 13) { 32 } else { unit };
        if unit != 32 || !previous_was_space {
            output.push(unit);
        }
        previous_was_space = unit == 32;
    }
}

/// Source locale-sorted statuses, with other statuses joined before the goal.
pub fn format_extension_status_text_lines(statuses: &IndexMap<JsString, JsString>) -> Vec<JsString> {
    let mut lines = Vec::new();
    let mut other_statuses = statuses
        .iter()
        .filter(|(key, _)| *key != GOAL_STATUS_KEY && *key != MISSION_STATUS_KEY)
        .collect::<Vec<_>>();
    other_statuses
        .sort_by(|(left, _), (right, _)| pi_js_compat::collator::locale_compare_utf16(left.units(), right.units()));
    if !other_statuses.is_empty() {
        let mut joined = Vec::new();
        for (index, (_, text)) in other_statuses.into_iter().enumerate() {
            if index > 0 {
                joined.push(u16::from(b' '));
            }
            append_status_units(&mut joined, text.units());
        }
        lines.push(JsString::from_utf16(joined));
    }
    if let Some(mission) = statuses.get(MISSION_STATUS_KEY) {
        lines.push(sanitize_status_units(mission.units()));
    }
    if let Some(goal) = statuses.get(GOAL_STATUS_KEY) {
        lines.push(sanitize_status_units(goal.units()));
    }
    lines
}
