//! A local spawn or attached task becomes recoverable before its prompt reaches the transcript.
use super::*;
use crate::core::session_history::read_session_custom_history_reverse;

const ASSIGNMENT: &str = "child_assignment";

/// Keep the original input out of model context until the normal prompt pipeline runs.
pub(super) fn persist(manager: &mut SessionManager, agent: &AgentSnapshot, prompt: &JsString) -> Result<(), JsString> {
    let data = pi_js_compat::js_json!({
        "agentId": agent.id,
        "sessionId": manager.get_session_id(),
        "prompt": prompt,
    });
    manager
        .append_custom_entry(&ASSIGNMENT.into(), Some(data))
        .map_err(|error| error.message().clone())?;
    manager.persist_for_recovery().map_err(|error| error.message().clone())
}

/// The first user turn after our marker consumes the assignment, even when a template
/// or input hook transformed it. A fork can also contain its parent's older marker.
pub(super) fn pending(
    manager: &SessionManager,
    agent: &AgentSnapshot,
    parent: &crate::core::readonly_session_manager::ReadonlySessionManager,
) -> Result<Option<JsString>, JsString> {
    let mut saved = None;
    for entry in manager.branch_from_leaf(None) {
        if entry.entry_type() == "custom"
            && let Some(data) = assignment_data(entry)
        {
            if saved.is_none() {
                return read_assignment(data, manager, agent).map(Some);
            }
            if is_own_assignment(&data, manager) {
                return Ok(None);
            }
            break;
        }
        if saved.is_none() && is_task_context(entry) {
            saved = entry.id();
        }
    }
    // An agent attached before assignments were saved for attached tasks.
    if agent.origin == Some(AgentOrigin::Attached) {
        return Ok(None);
    }
    if saved.is_some() && has_compacted_assignment(manager)? {
        return Ok(None);
    }
    // A legacy fork can contain only the parent's conversation, even after parent compaction.
    if let Some(id) = saved
        && !parent
            .contains_history_entry(id)
            .map_err(|error| error.message().clone())?
    {
        return Ok(None);
    }
    Err(js_format!(
        "Cannot resume child {}: missing assignment and saved user message",
        agent.id
    ))
}

fn is_own_assignment(data: &JsValue, manager: &SessionManager) -> bool {
    data.get("sessionId").and_then(JsValue::as_string) == Some(manager.get_session_id())
}

/// Whether the child's own marker is in its compacted history. The child transcript answers this
/// without a scan of the parent transcript, which can be much larger.
fn has_compacted_assignment(manager: &SessionManager) -> Result<bool, JsString> {
    let history = read_session_custom_history_reverse(
        manager.get_branch(None),
        manager.get_session_file().cloned(),
        ASSIGNMENT,
    );
    for entry in history {
        let entry = entry.map_err(|error| error.message().clone())?;
        if assignment_data(&entry).is_some_and(|data| is_own_assignment(&data, manager)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn assignment_data(entry: &SessionEntry) -> Option<JsValue> {
    let fields = entry.object();
    let kind = fields.get("customType")?.as_string()?;
    (kind == ASSIGNMENT).then(|| fields.get("data").cloned().unwrap_or(JsValue::Null))
}

fn is_task_context(entry: &SessionEntry) -> bool {
    entry.entry_type() == "compaction"
        || (entry.entry_type() == "message"
            && entry
                .object()
                .get("message")
                .and_then(|message| message.get("role"))
                .and_then(JsValue::as_string)
                .is_some_and(|role| role == "user"))
}

fn read_assignment(data: JsValue, manager: &SessionManager, agent: &AgentSnapshot) -> Result<JsString, JsString> {
    let field = |name: &str| data.get(name)?.as_string();
    if field("agentId") != Some(&agent.id) || field("sessionId") != Some(manager.get_session_id()) {
        return Err(js_format!(
            "Cannot resume child {}: assignment identity mismatch",
            agent.id
        ));
    }
    field("prompt")
        .filter(|text| !text.trim().is_empty())
        .cloned()
        .ok_or_else(|| js_format!("Cannot resume child {}: missing assignment", agent.id))
}
