//! A remote child's `contact_parent` crosses hosts addressed to its owner main `M`, the session in
//! its `pi-host://<host>/<M>/<child>` reference. The receiving host routes it to the child's direct
//! parent from `M`'s persisted agents, or refuses it.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};

use super::super::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, list_active_session_metadata_by_id,
    notify_runtime_mailbox_recipient, read_multi_agent_agent, with_control_db, with_immediate_transaction,
};
use super::{
    enqueue_stored_runtime_mailbox_message_in_transaction, record_relay_question, supports_remote_child_questions,
};
use crate::core::multi_agent_store::{AgentSnapshot, is_active_lifecycle};

/// A relayed parent request from a remote child agent to its owner main.
pub fn is_relay_parent_request(data: &JsValue) -> bool {
    data["kind"].as_string().is_some_and(|kind| kind == "parent_request")
        && data["senderHost"]
            .as_string()
            .is_some_and(|host| !host.units().contains(&u16::from(b'@')))
        && data["senderAgentId"].as_string().is_some()
        && data["recipientAgentId"].is_null()
        && data["fileRefs"].as_array().is_none_or(|refs| refs.is_empty())
}

/// Readdresses a relayed parent request (`recipient` is the owner main) to the direct parent of
/// its sending child; `Ok(Err)` says why it cannot.
pub fn route_remote_parent_request(
    control_db_path: &JsString,
    recipient: &mut RuntimeMailboxAddress,
    sender: &RuntimeMailboxAddress,
    message: &mut JsValue,
) -> Result<Result<JsString, JsString>, ControlDbError> {
    if message.get("remoteQuestion").is_some()
        && !supports_remote_child_questions(control_db_path, &recipient.session_id)?
    {
        return Ok(Err(
            "the parent runtime does not support question relay or is not running".into(),
        ));
    }
    let sender_host = message["senderHost"].as_string().cloned().unwrap_or_default();
    let (parent_store, parent) =
        match resolve_direct_parent(control_db_path, &recipient.session_id, sender, &sender_host)? {
            Ok(route) => route,
            Err(reason) => return Ok(Err(reason)),
        };
    message["toAgentId"] = JsValue::String(parent.agent_id.clone().unwrap_or_else(|| "main".into()));
    message["recipientSessionId"] = JsValue::String(parent.session_id.clone());
    if let Some(agent_id) = &parent.agent_id {
        message["recipientAgentId"] = JsValue::String(agent_id.clone());
    }
    *recipient = parent;
    Ok(Ok(parent_store))
}

/// A project inbox drains the host row into its private control DB.
pub fn enqueue_project_parent_request(
    db_path: &JsString,
    parent_store: &JsString,
    input: &EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), ControlDbError> {
    with_control_db(db_path, |db| {
        with_immediate_transaction(db, |db| {
            record_relay_question(db, parent_store, input)?;
            enqueue_stored_runtime_mailbox_message_in_transaction(db, input)?;
            Ok(())
        })
    })?;
    notify_runtime_mailbox_recipient(db_path, &input.recipient)
}

fn resolve_direct_parent(
    control_db_path: &JsString,
    main: &JsString,
    sender: &RuntimeMailboxAddress,
    sender_host: &JsString,
) -> Result<Result<(JsString, RuntimeMailboxAddress), JsString>, ControlDbError> {
    let child_id = sender.agent_id.clone().unwrap_or_default();
    let Some(session_path) = list_active_session_metadata_by_id(control_db_path, main)?
        .into_iter()
        .next()
        .map(|metadata| metadata.session_path)
    else {
        return Ok(Err(js_format!("session {} is not running on this host", main)));
    };
    let child = read_multi_agent_agent(control_db_path, &session_path, &child_id)?;
    if !child
        .as_ref()
        .is_some_and(|child| is_remote_child(child, sender_host, &sender.session_id))
    {
        return Ok(Err(js_format!(
            "agent {} is not a child of session {} on host {}",
            child_id,
            main,
            sender_host
        )));
    }
    let parent_id = child
        .and_then(|child| child.parent_id)
        .filter(|id| id != "main")
        .unwrap_or_else(|| "main".into());
    if parent_id == "main" {
        let recipient = RuntimeMailboxAddress {
            session_id: main.clone(),
            agent_id: None,
        };
        return Ok(Ok((session_path, recipient)));
    }
    let parent = read_multi_agent_agent(control_db_path, &session_path, &parent_id)?;
    let Some(session_id) = parent.as_ref().and_then(live_local_session) else {
        return Ok(Err(js_format!(
            "parent agent {} of {} is not running",
            parent_id,
            child_id
        )));
    };
    let recipient = RuntimeMailboxAddress {
        session_id,
        agent_id: Some(parent_id.clone()),
    };
    Ok(Ok((session_path, recipient)))
}

fn is_remote_child(child: &AgentSnapshot, host: &JsString, session_id: &JsString) -> bool {
    child
        .transcript
        .as_ref()
        .is_some_and(|transcript| transcript.host.as_ref() == Some(host) && transcript.session_id == *session_id)
}

/// The transcript session of a running agent of this host.
fn live_local_session(agent: &AgentSnapshot) -> Option<JsString> {
    let transcript = agent.transcript.as_ref()?;
    (is_active_lifecycle(agent.lifecycle) && transcript.host.is_none()).then(|| transcript.session_id.clone())
}
