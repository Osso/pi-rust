//! Enqueues session, lifecycle and store-backed messages on the runtime mailbox, and marks messages failed when the transport is unavailable.

use super::*;

pub(super) fn mark_failed_mailbox_transport_message(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
) -> Result<AgentMailboxMessage, HandlerError> {
    let error = "Runtime mailbox transport is unavailable.";
    Ok(
        if let Some(failed) = store
            .mark_mailbox_message_failed(&message.id, error)
            .map_err(|error| HandlerError::new(error.message))?
        {
            failed
        } else {
            let mut failed = message.clone();
            failed.error = Some(error.into());
            failed.status = MailboxMessageStatusValue::Failed;
            failed
        },
    )
}

pub(super) fn enqueue_runtime_session_message(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
    to_session_id: &JsString,
    ctx: Option<&ExtensionContext>,
    recipient_agent_id: Option<JsString>,
    recipient_host: Option<JsString>,
) -> Result<bool, HandlerError> {
    if recipient_host
        .as_ref()
        .is_some_and(|host| host.units().contains(&u16::from(b'@')))
    {
        let data = js_json::to_value(message).map_err(|error| HandlerError::new(error.to_string()))?;
        if message.kind != MailboxMessageKindValue::Message
            || !crate::core::federation::is_federable_mail(&data, &message.id)
        {
            return Err(HandlerError::new(
                "Federated sends accept only ordinary messages with a nonempty body of at most 512 KiB.",
            ));
        }
    }
    let Some(ctx) = ctx else {
        return Ok(false);
    };
    let Some(control_db_path) = ctx.control_db_path()? else {
        return Ok(false);
    };
    let Some(store_ref) = read_runtime_mailbox_store_ref(store, message, Some(ctx))? else {
        eprintln!(
            "Runtime mailbox requires a store persisted to the control DB; dropped session message {}.",
            js_json::encode_node_utf8(&message.id)
        );
        return Ok(false);
    };
    let session_id = ctx.session_manager()?.get_session_id();
    let input = EnqueueRuntimeMailboxMessageInput {
        recipient_host,
        kind: mailbox_kind(message.kind),
        recipient: RuntimeMailboxAddress {
            agent_id: recipient_agent_id,
            session_id: to_session_id.to_owned(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: (message.from_agent_id != MAIN_THREAD_AGENT_ID).then(|| message.from_agent_id.clone()),
            session_id,
        },
        store_ref,
    };
    match enqueue_runtime_mailbox_message(&control_db_path, &input) {
        Ok(_) => Ok(true),
        Err(error) => {
            eprintln!(
                "Failed to enqueue runtime session message {}: {error}",
                js_json::encode_node_utf8(&message.id)
            );
            Ok(false)
        }
    }
}

fn read_runtime_mailbox_store_ref(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
    ctx: Option<&ExtensionContext>,
) -> Result<Option<RuntimeMailboxStoreRef>, HandlerError> {
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(None);
    };
    if message.id.is_empty() {
        return Ok(None);
    }
    let ctx_control_db_path = match ctx {
        Some(ctx) => ctx.control_db_path()?,
        None => None,
    };
    if Some(&persistence.control_db_path) != ctx_control_db_path.as_ref() {
        return Ok(None);
    }
    Ok(Some(RuntimeMailboxStoreRef {
        message_id: message.id.clone(),
        session_path: persistence.session_path,
    }))
}

pub(super) fn enqueue_lifecycle_runtime_mailbox_message(
    store: &MultiAgentStore,
    notification: &AgentMailboxMessage,
    ctx: &ExtensionContext,
) -> Result<(), HandlerError> {
    let Some(control_db_path) = ctx.control_db_path()? else {
        return Ok(());
    };
    let Some(store_ref) = read_runtime_mailbox_store_ref(store, notification, Some(ctx))? else {
        eprintln!(
            "Runtime mailbox requires a store persisted to the control DB; dropped lifecycle notification {}.",
            js_json::encode_node_utf8(&notification.id)
        );
        return Ok(());
    };
    let agent = store.get_agent(&notification.from_agent_id);
    let detached_terminal = agent.as_ref().is_some_and(|agent| {
        agent.detached == Some(true)
            && agent.extra.get("suppressTerminalNotification").and_then(Value::as_bool) != Some(true)
            && matches!(
                agent.lifecycle,
                AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted
            )
    });
    if detached_terminal {
        return Ok(());
    }
    let Some(recipient) = resolve_runtime_recipient(store, notification, ctx)? else {
        return Ok(());
    };
    let current_session_id = ctx.session_manager()?.get_session_id();
    let sender_session_id = agent
        .as_ref()
        .and_then(|agent| agent.transcript.as_ref())
        .map_or(current_session_id, |transcript| transcript.session_id.clone());
    enqueue_runtime_mailbox_message(
        &control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            kind: mailbox_kind(notification.kind),
            recipient,
            sender: RuntimeMailboxAddress {
                agent_id: Some(notification.from_agent_id.clone()),
                session_id: sender_session_id,
            },
            store_ref,
        },
    )
    .map_err(|error| HandlerError::new(error.message()))?;
    Ok(())
}

pub(super) fn enqueue_runtime_mailbox_store_message(
    store: &MultiAgentStore,
    message: &AgentMailboxMessage,
    ctx: Option<&ExtensionContext>,
) -> Result<bool, HandlerError> {
    let Some(ctx) = ctx else {
        return Ok(false);
    };
    let Some(control_db_path) = ctx.control_db_path()? else {
        return Ok(false);
    };
    let Some(recipient) = resolve_runtime_recipient(store, message, ctx)? else {
        return Ok(false);
    };
    let Some(store_ref) = read_runtime_mailbox_store_ref(store, message, Some(ctx))? else {
        eprintln!(
            "Runtime mailbox requires a store persisted to the control DB; dropped mailbox message {}.",
            js_json::encode_node_utf8(&message.id)
        );
        return Ok(false);
    };
    let session_id = ctx.session_manager()?.get_session_id();
    let input = EnqueueRuntimeMailboxMessageInput {
        recipient_host: None,
        kind: mailbox_kind(message.kind),
        recipient,
        sender: RuntimeMailboxAddress {
            agent_id: Some(message.from_agent_id.clone()),
            session_id,
        },
        store_ref,
    };
    match enqueue_runtime_mailbox_message(&control_db_path, &input) {
        Ok(_) => Ok(true),
        Err(error) => {
            eprintln!(
                "Failed to enqueue runtime mailbox message {}: {error}",
                js_json::encode_node_utf8(&message.id)
            );
            Ok(false)
        }
    }
}
