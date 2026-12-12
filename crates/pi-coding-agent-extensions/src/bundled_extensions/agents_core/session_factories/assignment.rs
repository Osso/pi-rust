//! A local spawn becomes recoverable before its first prompt reaches the transcript.
use super::*;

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
    for entry in manager.branch_from_leaf(None) {
        let fields = entry.object();
        if fields
            .get("customType")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == ASSIGNMENT)
            && entry.entry_type() == "custom"
        {
            return read_assignment(fields.get("data"), manager, agent).map(Some);
        }
        let role = fields
            .get("message")
            .and_then(|message| message.get("role"))
            .and_then(JsValue::as_string);
        let user = entry.entry_type() == "message" && role.is_some_and(|role| role == "user");
        if !user && entry.entry_type() != "compaction" {
            continue;
        }
        // Forking copies entry IDs unchanged. A legacy child can have an entire parent
        // conversation but no assignment of its own. Never treat that prefix as its task.
        if entry.id().is_some_and(|id| parent.get_entry(id).is_some()) {
            break;
        }
        return Ok(None);
    }
    Err(js_format!(
        "Cannot resume child {}: missing assignment and saved user message",
        agent.id
    ))
}

fn read_assignment(
    data: Option<&JsValue>,
    manager: &SessionManager,
    agent: &AgentSnapshot,
) -> Result<JsString, JsString> {
    let field = |name: &str| data?.get(name)?.as_string();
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
