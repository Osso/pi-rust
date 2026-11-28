//! RPC detachment of the current tool call.

use pi_ai::request::CallbackError;

use crate::core::agent_session::AgentSession;

pub(super) fn detach_running_tool(session: &AgentSession) -> Result<bool, CallbackError> {
    if !session.has_detachable_tool() {
        return Ok(false);
    }
    session.detach_running_tool()
}
