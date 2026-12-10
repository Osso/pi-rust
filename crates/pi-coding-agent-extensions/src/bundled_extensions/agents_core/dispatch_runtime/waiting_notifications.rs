use super::*;

pub(super) fn notify_waiting_agent(
    message: &AgentMailboxMessage,
    desktop_notifier: &dyn DesktopNotifier,
) -> Option<Box<dyn DesktopNotificationHandle>> {
    if !is_waiting_for_input_notification(message) {
        return None;
    }
    let notification = DesktopNotification {
        body: message
            .body
            .clone()
            .unwrap_or_else(|| message.from_agent_id.clone() + " is waiting for input."),
        expire_time_ms: Some(PERSISTENT_DESKTOP_NOTIFICATION_EXPIRE_TIME_MS),
        title: "Pi agent needs input".into(),
        urgency: None,
    };
    // Log notifier failure and return no handle.
    match desktop_notifier.notify(&notification) {
        Ok(handle) => handle,
        Err(error) => {
            crate::core::desktop_notification::report_callback_error(
                "Failed to send agent input-needed desktop notification:",
                &error,
            );
            None
        }
    }
}

pub(super) fn remember_waiting_desktop_notification(
    store: &Arc<MultiAgentStore>,
    message: &AgentMailboxMessage,
    notification_handle: Option<Box<dyn DesktopNotificationHandle>>,
    waiting: &WaitingDesktopNotificationHandles,
) {
    let Some(notification_handle) = notification_handle else {
        return;
    };
    close_waiting_desktop_notification(&message.from_agent_id, waiting);
    let agent_id = message.from_agent_id.clone();
    let waiting_for_close = Arc::clone(waiting);
    let unsubscribe_transition = store.subscribe_agent_transitions(move |previous, current| {
        if agent_id != current.id || previous.lifecycle != AgentLifecycle::WaitingForInput {
            return Ok(());
        }
        if current.lifecycle != AgentLifecycle::WaitingForInput {
            close_waiting_desktop_notification(&current.id, &waiting_for_close);
        }
        Ok(())
    });
    waiting.lock().expect("waiting notifications").insert(
        message.from_agent_id.clone(),
        WaitingDesktopNotificationRegistration {
            handle: notification_handle,
            unsubscribe_transition,
        },
    );
}

pub(super) fn close_waiting_desktop_notification_when_not_waiting(
    store: &MultiAgentStore,
    agent_id: &JsString,
    waiting: &WaitingDesktopNotificationHandles,
) {
    if store
        .get_agent(agent_id)
        .is_some_and(|agent| agent.lifecycle == AgentLifecycle::WaitingForInput)
    {
        return;
    }
    close_waiting_desktop_notification(agent_id, waiting);
}

pub fn close_waiting_desktop_notification(
    agent_id: impl Into<pi_js_compat::js_json::JsString>,
    waiting: &WaitingDesktopNotificationHandles,
) {
    let registration = waiting.lock().expect("waiting notifications").remove(&agent_id.into());
    let Some(registration) = registration else {
        return;
    };
    drop(registration.unsubscribe_transition);
    // Handle close errors after removing the registration.
    if let Err(error) = registration.handle.close() {
        crate::core::desktop_notification::report_callback_error(
            "Failed to close agent input-needed desktop notification:",
            &error,
        );
    }
}

pub(super) fn is_waiting_for_input_notification(message: &AgentMailboxMessage) -> bool {
    message.kind == MailboxMessageKindValue::System
        && message.status == MailboxMessageStatusValue::Pending
        && message
            .thread_id
            .as_ref()
            .is_some_and(|thread_id| thread_id.starts_with("agent-waiting-for-input:"))
}
