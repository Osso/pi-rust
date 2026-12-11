//! Pending terminal lifecycle notices a wait delivers, and the detached-job owner notices it settles.

use indexmap::IndexMap;
use pi_agent_core::AgentToolResult;
use pi_js_compat::{js_json as json, js_json::JsString};

use crate::core::extensions::types::HandlerError;
use crate::core::multi_agent_store::{
    AgentMailboxMessage, AgentSnapshot, LifecycleNotificationLifecycle, MultiAgentStore, PendingLifecycleNotification,
};
use crate::core::session_control_db::{consume_detached_job_terminal_notice, read_multi_agent_agents};

use super::super::shared::is_explore_consultation;
use super::super::tool_results::tool_result;

/// A wait that reports how a detached job ended settles the job's pending owner notice, so the
/// owner does not get the same outcome again as a notice turn (QA r137 F1). The reverse order is
/// settled when the owner accepts the notice.
pub(super) fn settle_reported_job_notices<'a>(
    control_db_path: &JsString,
    session_path: &JsString,
    agents: impl IntoIterator<Item = &'a AgentSnapshot>,
) -> Result<(), HandlerError> {
    for agent in agents.into_iter().filter(|agent| agent.detached == Some(true)) {
        consume_detached_job_terminal_notice(control_db_path, session_path, &agent.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    }
    Ok(())
}

fn terminal_notification_lifecycle(
    agent: &AgentSnapshot,
) -> Option<crate::core::multi_agent_store::LifecycleNotificationLifecycle> {
    match agent.lifecycle {
        crate::core::multi_agent_store::AgentLifecycle::Completed => {
            Some(crate::core::multi_agent_store::LifecycleNotificationLifecycle::Completed)
        }
        crate::core::multi_agent_store::AgentLifecycle::Failed
        | crate::core::multi_agent_store::AgentLifecycle::Aborted => {
            Some(crate::core::multi_agent_store::LifecycleNotificationLifecycle::Failed)
        }
        _ => None,
    }
}

pub(super) fn list_pending_terminal_notifications(
    store: &MultiAgentStore,
    control_db_path: &JsString,
    session_path: &JsString,
) -> Result<Vec<(AgentSnapshot, AgentMailboxMessage)>, HandlerError> {
    let mut first_notification_by_agent: IndexMap<JsString, PendingLifecycleNotification> = IndexMap::new();
    for notification in store
        .list_pending_lifecycle_notifications()
        .map_err(|error| HandlerError::new(error.message))?
    {
        if notification.lifecycle != LifecycleNotificationLifecycle::WaitingForInput {
            first_notification_by_agent
                .entry(notification.agent_id.clone())
                .or_insert(notification);
        }
    }
    if first_notification_by_agent.is_empty() {
        return Ok(Vec::new());
    }
    let agent_ids = first_notification_by_agent.keys().cloned().collect::<Vec<_>>();
    let persisted_agents = read_multi_agent_agents(control_db_path, session_path, &agent_ids)
        .map_err(|error| HandlerError::new(error.message()))?;
    let pending = persisted_agents
        .into_iter()
        .filter(|agent| !is_explore_consultation(agent))
        .filter_map(|agent| {
            let notification = first_notification_by_agent.get(&agent.id)?;
            (terminal_notification_lifecycle(&agent) == Some(notification.lifecycle))
                .then(|| (agent, notification.message.clone()))
        })
        .collect();
    Ok(pending)
}

pub(super) fn consume_pending_terminal_notifications(
    store: &MultiAgentStore,
    control_db_path: &JsString,
    session_path: &JsString,
    format_agent_status: &dyn Fn(&AgentSnapshot) -> pi_js_compat::js_json::JsString,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let pending = list_pending_terminal_notifications(store, control_db_path, session_path)?;
    if pending.is_empty() {
        return Ok(None);
    }
    for (_, message) in &pending {
        store
            .mark_mailbox_message_delivered(&message.id)
            .map_err(|error| HandlerError::new(error.message))?;
    }
    settle_reported_job_notices(control_db_path, session_path, pending.iter().map(|(agent, _)| agent))?;
    let text = pi_js_compat::js_json::JsString::join(
        pending
            .iter()
            .map(|(agent, message)| message.body.clone().unwrap_or_else(|| format_agent_status(agent)))
            .collect::<Vec<_>>(),
        "\n",
    );
    let (agents, messages): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
    Ok(Some(tool_result(
        text,
        json!({
            "agent": agents.first(),
            "agents": agents,
            "message": messages.first(),
            "messages": messages,
        }),
    )))
}
