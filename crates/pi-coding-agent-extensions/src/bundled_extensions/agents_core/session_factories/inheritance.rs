//! Child session inheritance: parent snapshot, inherited leaf selection, persisted-inheritance checks and the child session manager.

use super::*;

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
    context: super::super::shared::SpawnContext,
    active_tool_call_id: Option<&str>,
    leaf_id: Option<&JsString>,
    branch: &[SessionEntry],
) -> Result<ForkEntrySelection, JsString> {
    if let Some(active_tool_call_id) = active_tool_call_id
        && pi_js_compat::string::js_trim(active_tool_call_id).is_empty()
    {
        return Err("Cannot inherit context: active tool call identity must be non-empty".into());
    }
    let Some(active_tool_call_id) = active_tool_call_id else {
        return Ok(leaf_id.map_or(ForkEntrySelection::All, |id| ForkEntrySelection::From(id.to_owned())));
    };
    if let Some(entry) = find_active_tool_call_entry(branch, active_tool_call_id) {
        return Ok(
            find_unresolved_turn_parent_id(branch, entry).map_or(ForkEntrySelection::None, ForkEntrySelection::From)
        );
    }
    if context == super::super::shared::SpawnContext::Inherit {
        return Err(js_format!(
            "Cannot inherit context: active tool call {} is not in the parent branch",
            active_tool_call_id
        ));
    }
    Ok(leaf_id.map_or(ForkEntrySelection::All, |id| ForkEntrySelection::From(id.to_owned())))
}

struct ParentSessionSnapshot {
    branch: Vec<SessionEntry>,
    leaf_id: Option<JsString>,
    session_dir: JsString,
    session_file: Option<JsString>,
    session_id: JsString,
}

fn parent_session_snapshot(ctx: &ExtensionContext) -> Result<ParentSessionSnapshot, JsString> {
    let manager = ctx.session_manager().map_err(|error| error.message)?;
    Ok(ParentSessionSnapshot {
        branch: manager.get_branch(None),
        leaf_id: manager.get_leaf_id(),
        session_dir: manager.get_session_dir(),
        session_file: manager.get_session_file(),
        session_id: manager.get_session_id(),
    })
}

fn validate_persisted_inheritance(
    context: super::super::shared::SpawnContext,
    parent_session_file: Option<&JsString>,
) -> Result<(), pi_js_compat::js_json::JsString> {
    if context == super::super::shared::SpawnContext::Inherit && parent_session_file.is_none() {
        return Err("Cannot inherit context from an unpersisted parent session".into());
    }
    Ok(())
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
    let parent = parent_session_snapshot(&input.ctx)?;
    validate_persisted_inheritance(input.context, parent.session_file.as_ref())?;
    let session_dir = options.session_dir.clone().or_else(|| non_empty(&parent.session_dir));
    let manager_options =
        create_child_session_manager_options(&input.agent, parent.session_file.as_ref().unwrap_or(&parent.session_id));
    let selection = resolve_inherited_leaf_selection(
        input.context,
        input.active_tool_call_id.as_deref(),
        parent.leaf_id.as_ref(),
        &parent.branch,
    )?;
    let session_manager =
        if input.context == super::super::shared::SpawnContext::Inherit && parent.session_file.is_some() {
            let parent_session_file = parent.session_file.clone().unwrap_or_default();
            SessionManager::fork_from(
                &parent_session_file,
                &input.agent.cwd,
                session_dir.as_ref(),
                Some(manager_options),
                Some(selection),
            )
            .map_err(|error| error.message().clone())?
        } else {
            (options.create_session_manager)(&input.agent.cwd, session_dir.as_ref(), manager_options)?
        };
    grant_store_in_agent_dir()?
        .copy_held_remote_grants(
            &encode_node_utf8(&parent.session_id),
            &encode_node_utf8(session_manager.get_session_id()),
        )
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok((parent.session_file, session_manager))
}
