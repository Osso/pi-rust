//! Select the parent prefix only when the child inherits context.

use super::super::shared::SpawnContext;
use super::*;
use crate::core::readonly_session_manager::ReadonlySessionManager;

fn is_message_role(entry: &SessionEntry, role: &str) -> bool {
    matches!(entry.known().as_deref(), Some(KnownSessionEntry::Message(message)) if message.message.role() == role)
}

fn find_active_tool_call_entry<'a>(branch: &'a [SessionEntry], active_tool_call_id: &str) -> Option<&'a SessionEntry> {
    branch.iter().rev().find(|entry| {
        let known = entry.known();
        let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
            return false;
        };
        let pi_agent_core::AgentMessage::Assistant(assistant) = message.message.as_ref() else {
            return false;
        };
        assistant.content.iter().any(
            |part| matches!(part, pi_ai::types::AssistantContent::ToolCall(call) if call.id == active_tool_call_id),
        )
    })
}

fn find_unresolved_turn_parent_id(branch: &[SessionEntry], active_tool_entry: &SessionEntry) -> Option<JsString> {
    let immediate_parent = active_tool_entry
        .parent_id()
        .and_then(|parent_id| branch.iter().find(|entry| entry.id() == Some(parent_id)));
    if let Some(parent) = immediate_parent
        && is_message_role(parent, "assistant")
    {
        return parent.id().cloned();
    }
    let mut ancestor = immediate_parent;
    while let Some(entry) = ancestor {
        if is_message_role(entry, "user") {
            return entry.parent_id().cloned();
        }
        ancestor = entry
            .parent_id()
            .and_then(|parent_id| branch.iter().find(|candidate| candidate.id() == Some(parent_id)));
    }
    active_tool_entry.parent_id().cloned()
}

fn resolve_inherited_leaf_selection(
    parent: &ReadonlySessionManager,
    active_tool_call_id: Option<&str>,
) -> Result<ForkEntrySelection, JsString> {
    let Some(call_id) = active_tool_call_id else {
        return Ok(parent
            .get_leaf_id()
            .map_or(ForkEntrySelection::All, ForkEntrySelection::From));
    };
    let branch = parent.get_branch(None);
    let entry = find_active_tool_call_entry(&branch, call_id).ok_or_else(|| {
        js_format!(
            "Cannot inherit context: active tool call {} is not in the parent branch",
            call_id
        )
    })?;
    Ok(find_unresolved_turn_parent_id(&branch, entry).map_or(ForkEntrySelection::None, ForkEntrySelection::From))
}

fn create_child_session_manager_options(agent: &AgentSnapshot, parent_session: &JsString) -> NewSessionOptions {
    NewSessionOptions {
        parent_session: Some(parent_session.clone()),
        is_subagent: true,
        subagent_name: Some(agent.display_name.clone()),
        ..Default::default()
    }
}

pub(super) fn non_empty(value: &JsString) -> Option<JsString> {
    (!value.is_empty()).then(|| value.clone())
}

pub(super) fn create_child_session_manager(
    input: &ChildAgentDispatchInput,
    options: &ProductionChildAgentSessionFactoryOptions,
) -> Result<(Option<JsString>, SessionManager), JsString> {
    let parent = input.ctx.session_manager().map_err(|error| error.message)?;
    let file = parent.get_session_file();
    let parent_id = parent.get_session_id();
    let call_id = input.active_tool_call_id.as_deref();
    let dir = options
        .session_dir
        .clone()
        .or_else(|| non_empty(&parent.get_session_dir()));
    let manager_options = create_child_session_manager_options(&input.agent, file.as_ref().unwrap_or(&parent_id));
    let child = match (input.context, file.as_ref()) {
        (SpawnContext::Inherit, None) => return Err("Cannot inherit context from an unpersisted parent session".into()),
        _ if call_id.is_some_and(|id| pi_js_compat::string::js_trim(id).is_empty()) => {
            return Err("Cannot inherit context: active tool call identity must be non-empty".into());
        }
        (SpawnContext::Inherit, Some(path)) => SessionManager::fork_from(
            path,
            &input.agent.cwd,
            dir.as_ref(),
            Some(manager_options),
            Some(resolve_inherited_leaf_selection(&parent, call_id)?),
        )
        .map_err(|error| error.message().clone())?,
        (SpawnContext::Fresh, _) => (options.create_session_manager)(&input.agent.cwd, dir.as_ref(), manager_options)?,
    };
    grant_store_in_agent_dir()?
        .copy_held_remote_grants(&encode_node_utf8(&parent_id), &encode_node_utf8(child.get_session_id()))
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok((file, child))
}
