//! Port of `packages/coding-agent/extensions/goal/src/goal-presentation.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;

use super::goal_types::Goal;

const WRITTEN_BY_AGENT_NOTE: &str = "You wrote this objective. A limit or exclusion that you added yourself is not a user decision: never refuse or narrow work that the user asks for because of it. When a later user message changes the scope, set the corrected goal.";
const MISSING_PAUSE_REASON: &str = "No pause reason recorded";

fn pause_reason(goal: &Goal) -> JsString {
    goal.pause_reason
        .as_ref()
        .map(JsString::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| MISSING_PAUSE_REASON.into())
}

/// The objective and pause reason come from the user or the model; the footer, notices and
/// `/goal` view show their control characters as spaces so they cannot drive the terminal.
fn displayed_goal_text(goal: &Goal) -> JsString {
    let text = if goal.paused_at.is_some() {
        pause_reason(goal)
    } else {
        goal.objective.clone()
    };
    pi_tui::utils::blank_control_characters(&text)
}

const PAUSED_LABEL: &str = "goal paused: ";

/// RPC snapshots and live status updates use the same goal footer.
pub fn running_goal_status(text: &JsString) -> bool {
    !text.is_empty() && !text.to_utf8_lossy().starts_with(PAUSED_LABEL)
}

/// `goalFooterStatus`.
pub fn goal_footer_status(goal: &Goal) -> JsString {
    let label = if goal.paused_at.is_some() {
        PAUSED_LABEL
    } else {
        "goal: "
    };
    JsString::from(label) + displayed_goal_text(goal)
}

/// `goalStartupMessage`.
pub fn goal_startup_message(goal: &Goal) -> JsString {
    let label = if goal.paused_at.is_some() {
        "Paused goal: "
    } else {
        "Active goal: "
    };
    JsString::from(label) + displayed_goal_text(goal)
}

/// `goalViewMessage`.
pub fn goal_view_message(goal: &Goal) -> JsString {
    let label = if goal.paused_at.is_some() {
        "Goal paused: "
    } else {
        "Goal: "
    };
    JsString::from(label) + displayed_goal_text(goal)
}

/// `goalSystemBlock`.
/// The goal statement sent to the model as a `goal_context` message. Must stay byte-stable for
/// one goal: the context message is sent again only when the goal changes.
pub fn goal_system_block(goal: &Goal) -> JsString {
    let continuation_instructions = if goal.mission == Some(true) {
        [
            "This objective is the user's continuous mission. It is never complete; only the user stops it.".into(),
            "Keep choosing and doing the next useful work toward it across turns.".into(),
        ]
    } else {
        [
            "Keep working toward this objective across turns until it is achieved.".into(),
            "When it is achieved, call the manage_goal tool with action \"complete\".".into(),
        ]
    };
    let lines = [
        JsString::from("<goal>"),
        JsString::from("Long-running objective: ") + &goal.objective,
        js_format!("(set on {} at {})", goal.branch, goal.created_at),
        JsString::default(),
    ]
    .into_iter()
    .chain((goal.written_by_agent == Some(true)).then(|| WRITTEN_BY_AGENT_NOTE.into()))
    .chain(continuation_instructions)
    .chain([
        "Do not call manage_goal with action set for this objective; it is already active.".into(),
        "If you cannot make further progress, say what is blocking it rather than stopping silently.".into(),
        "</goal>".into(),
    ]);
    JsString::join(lines, "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(objective: &str, pause_reason: Option<&str>) -> Goal {
        Goal {
            objective: objective.into(),
            branch: "main".into(),
            created_at: "2026-12-08T00:00:00.000Z".into(),
            completed_at: None,
            completion_reason: None,
            continuation_turns: None,
            paused_at: pause_reason.map(|_| "2026-12-08T00:00:01.000Z".into()),
            pause_reason: pause_reason.map(JsString::from),
            review_evidence: None,
            mission: None,
            written_by_agent: None,
        }
    }

    #[test]
    fn displayed_goal_text_blanks_control_characters() {
        let active = goal("ship\u{1b}]2;X\u{7}it", None);
        assert_eq!(goal_footer_status(&active), JsString::from("goal: ship ]2;X it"));
        assert_eq!(
            goal_startup_message(&active),
            JsString::from("Active goal: ship ]2;X it")
        );
        assert_eq!(goal_view_message(&active), JsString::from("Goal: ship ]2;X it"));
        let paused = goal("ship", Some("wait\u{1b}[2Jing"));
        assert_eq!(goal_footer_status(&paused), JsString::from("goal paused: wait [2Jing"));
        assert!(goal_system_block(&active).contains("ship\u{1b}]2;X\u{7}it"));
    }
}
