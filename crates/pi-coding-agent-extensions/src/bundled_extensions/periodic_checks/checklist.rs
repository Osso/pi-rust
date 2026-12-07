//! Checklist interval parsing, the audit prompt and the dispatch result check.

use super::*;

pub(super) fn read_checklist_interval(checklist: &Path) -> Result<u64, String> {
    let path = checklist.display().to_string();
    let content = std::fs::read(checklist)
        .map_err(|error| pi_js_compat::node_fs::node_read_error(&error, &JsString::from(path.as_str())).to_utf8_lossy())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let result = content.and_then(|content| parse_checklist_interval(&content));
    result.map_err(|reason| format!("Invalid periodic checks metadata at {path}: {reason}"))
}

pub(super) fn parse_checklist_interval(content: &str) -> Result<u64, String> {
    let frontmatter = pi_coding_agent_core::utils::frontmatter::parse_frontmatter(content)
        .map_err(|error| error.to_string())?
        .frontmatter;
    let has_metadata = frontmatter.as_object().is_some_and(|record| !record.is_empty());
    if !has_metadata {
        return Err("Missing or malformed YAML frontmatter".to_owned());
    }
    let valid_type = frontmatter
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|value| !value.trim().is_empty());
    if !valid_type {
        return Err("type must be a nonempty string".to_owned());
    }
    let seconds = frontmatter.get("interval_seconds").and_then(JsValue::as_f64);
    let Some(seconds) =
        seconds.filter(|seconds| seconds.is_finite() && seconds.fract() == 0.0 && seconds.abs() <= MAX_SAFE_INTEGER)
    else {
        return Err("interval_seconds must be a positive finite safe integer".to_owned());
    };
    if seconds <= 0.0 || seconds * MILLIS_PER_SECOND as f64 > MAX_TIMER_MS as f64 {
        return Err(format!(
            "interval_seconds must yield timer milliseconds in 1..{MAX_TIMER_MS}"
        ));
    }
    Ok(seconds as u64 * MILLIS_PER_SECOND)
}

pub(super) fn audit_prompt(checklist: &Path, parent_session_id: &JsString) -> String {
    let checklist = stringify_js_string(&checklist.display().to_string());
    let parent_session_id = pi_js_compat::js_json::stringify_lossless(&JsValue::String(parent_session_id.clone()));
    [
        format!("Perform one read-only, bounded project audit. Reread the current project's checklist at {checklist} for this audit. Follow only the checklist; do not invent unrelated task scope."),
        "Report this project's worktree/disk/build/error/delegation state and host headroom only as requested by the checklist. Count other agents and resource usage when requested. Report missing checklist or unavailable evidence explicitly.".to_owned(),
        "Monitor report only: no nested spawn, no cleanup, no blocking, no cancellation, no steering, no edits or deployment, no builds, no operational mutation. Do not cancel audit children or restart main.".to_owned(),
        format!("Send child findings through send_agent_message with toAgentId \"main\" AND toSessionId {parent_session_id}, the originating parent session ID. Check the tool result and confirm successful delivery; a failed tool call is not delivery. Report delivery failure explicitly; no wait_agent recovery."),
        "Start the findings message with one line \"[periodic-checks: <fact> · <fact> · …]\" that lists each reported fact in a few words, for example \"[periodic-checks: 2 dirty repos · build cache 1.9 GB · 3 agents running]\". Main's chat shows only this line; put details and evidence on the lines after it.".to_owned(),
        "For checklist items about main's behavior, delegation, or child agents, use list_agents for main's agents and search_parent_session_history for main's messages and tool calls. search_current_session_history only searches this audit's own session.".to_owned(),
    ].join("\n")
}

fn stringify_js_string(value: &str) -> String {
    pi_js_compat::js_json::stringify_lossless(&JsValue::String(value.into()))
}

pub(super) fn assert_audit_dispatched(result: &AgentToolResult) -> Result<(), String> {
    let dispatched =
        result.details.as_ref().and_then(|details| details.get("dispatched")) == Some(&JsValue::Bool(true));
    if result.is_error != Some(true) && dispatched {
        return Ok(());
    }
    let reason = result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(encode_node_string(&text.text)),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!("Audit was not dispatched: {reason}"))
}

pub(super) fn encode_node_string(value: &JsString) -> String {
    pi_js_compat::js_json::encode_node_utf8(value)
}
