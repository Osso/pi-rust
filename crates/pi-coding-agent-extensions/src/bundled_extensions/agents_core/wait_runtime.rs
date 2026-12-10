//! Wait tool runtime (`extensions/agents-core/src/wait-runtime.ts`).

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_format;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_agent_core::AgentToolResult;
use pi_js_compat::{js_json as json, js_json::JsString, js_json::encode_node_utf8};

use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::lifecycle_coordinator::LifecycleCoordinator;
use crate::core::multi_agent_store::{
    AgentMailboxMessage, AgentSnapshot, LifecycleNotificationLifecycle, MultiAgentStore, PendingLifecycleNotification,
    is_active_lifecycle,
};
use crate::core::runtime_coordination_format::{
    format_runtime_mailbox_prompt, format_shared_channel_message, format_shared_channel_prompt,
};
use crate::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, SharedChannelMessage, advance_shared_channel_cursor,
    has_pending_runtime_coordination_message, is_runtime_coordination_mailbox_message,
    list_shared_channel_messages_after, read_active_multi_agent_agents, read_multi_agent_agents,
    read_shared_channel_cursor, read_shared_channel_tail, release_runtime_mailbox_message_claim,
    resolve_own_main_runtime_coordination_recipient, take_runtime_mailbox_messages_for_delivery,
};
use crate::core::terminal_outbox_delivery::{DeliverTerminalOutboxOptions, deliver_terminal_outbox_projections};
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};

use super::mailbox_runtime::mirror_pending_lifecycle_runtime_mailbox_messages;
use super::shared::{
    CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE, WaitAgentsWakeUp, WaitWakeListeners, is_explore_consultation,
};
use super::tool_results::{empty_tool_result, tool_result};

const RUNTIME_COORDINATION_POLL_INTERVAL_MS: u64 = 3_000;
const SHARED_CHANNEL_PAGE_LIMIT: i64 = 20;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

#[derive(Debug, Clone)]
pub enum WaitNotificationsWake {
    Agent { agent: Box<AgentSnapshot> },
    Cancelled,
    Coordination { prompt: Option<JsString> },
    Error { message: JsString },
    None,
    Timeout,
    Unavailable { message: JsString },
    WakeUp { wake_up: WaitAgentsWakeUp },
}

#[derive(Debug, Clone)]
struct RuntimeCoordinationRecipient {
    address: RuntimeMailboxAddress,
    control_db_path: JsString,
}

struct WaitAgentsWakeWatcherOptions {
    deadline: Option<i64>,
    active_agents: Vec<AgentSnapshot>,
    control_db_path: JsString,
    recipient: Option<RuntimeCoordinationRecipient>,
    session_path: JsString,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    store: Arc<MultiAgentStore>,
    wait_wake_listeners: WaitWakeListeners,
}

struct WaitAgentsWakeWatcher {
    deadline: Option<i64>,
    control_db_path: JsString,
    recipient: Option<RuntimeCoordinationRecipient>,
    session_path: JsString,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    store: Arc<MultiAgentStore>,
    tracked_agent_ids: IndexSet<JsString>,
    wait_wake_listeners: WaitWakeListeners,
}

impl WaitAgentsWakeWatcher {
    fn new(options: WaitAgentsWakeWatcherOptions) -> Self {
        Self {
            deadline: options.deadline,
            control_db_path: options.control_db_path,
            recipient: options.recipient,
            session_path: options.session_path,
            signal: options.signal,
            store: options.store,
            tracked_agent_ids: options.active_agents.into_iter().map(|agent| agent.id).collect(),
            wait_wake_listeners: options.wait_wake_listeners,
        }
    }

    async fn wait(self) -> WaitNotificationsWake {
        if self
            .signal
            .as_ref()
            .is_some_and(pi_js_compat::abort::AbortSignal::aborted)
        {
            return WaitNotificationsWake::Cancelled;
        }
        if self.tracked_agent_ids.is_empty() {
            return match self.check_coordination() {
                Some(wake) => wake,
                None => WaitNotificationsWake::None,
            };
        }

        // `notify_one` keeps a permit, so a wake that fires during the startup checks below,
        // before the loop awaits `notified`, is not lost.
        let notify = Arc::new(tokio::sync::Notify::new());
        let transition_notify = Arc::clone(&notify);
        let _transition_subscription = self.store.subscribe_agent_transitions(move |_previous, _current| {
            transition_notify.notify_one();
            Ok(())
        });
        let wake_up: Arc<Mutex<Option<WaitAgentsWakeUp>>> = Arc::new(Mutex::new(None));
        let listener_notify = Arc::clone(&notify);
        let listener_wake_up = Arc::clone(&wake_up);
        let _wake_subscription = self.wait_wake_listeners.add(Arc::new(move |wake| {
            *listener_wake_up.lock().expect("wait wake up") = Some(wake.clone());
            listener_notify.notify_one();
        }));
        if let Some(wake) = self.reconcile_dead_detached_runtimes() {
            return wake;
        }
        if let Some(wake) = self.settle_for_terminal_agent_or_check_coordination() {
            return wake;
        }

        if self.deadline.is_some_and(|deadline| now_ms() >= deadline) {
            return WaitNotificationsWake::Timeout;
        }
        let deadline_timer = async {
            match self.deadline {
                Some(deadline) => {
                    tokio::time::sleep(Duration::from_millis(deadline.saturating_sub(now_ms()).max(0) as u64)).await
                }
                None => std::future::pending().await,
            }
        };
        tokio::pin!(deadline_timer);
        loop {
            let sleep = tokio::time::sleep(Duration::from_millis(RUNTIME_COORDINATION_POLL_INTERVAL_MS));
            let notified = notify.notified();
            tokio::pin!(sleep);
            tokio::pin!(notified);
            let cancelled = async {
                match self.signal.as_ref() {
                    Some(signal) => {
                        signal.wait().await;
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::pin!(cancelled);
            tokio::select! {
                () = &mut deadline_timer => return self.settle_for_terminal_agent_or_check_coordination().unwrap_or(WaitNotificationsWake::Timeout),
                _ = &mut cancelled => return WaitNotificationsWake::Cancelled,
                () = &mut sleep => {
                    if let Some(wake) = self.on_poll() {
                        return wake;
                    }
                }
                () = &mut notified => {
                    if let Some(wake) = self.on_notified(&wake_up) {
                        return wake;
                    }
                }
            }
        }
    }

    fn on_notified(&self, wake_up: &Mutex<Option<WaitAgentsWakeUp>>) -> Option<WaitNotificationsWake> {
        if let Some(wake) = self.read_tracked_terminal_wake() {
            return Some(wake);
        }
        if let Some(wake_up) = wake_up.lock().expect("wait wake up").take() {
            if let Some(agent_id) = wake_up.agent_id.as_ref()
                && !self.tracked_agent_ids.contains(agent_id)
            {
                return None;
            }
            if wake_up.kind == super::shared::WaitAgentsWakeKind::Coordination {
                return Some(WaitNotificationsWake::Coordination {
                    prompt: wake_up.coordination_prompt,
                });
            }
            return Some(WaitNotificationsWake::WakeUp { wake_up });
        }
        self.check_coordination()
    }

    fn on_poll(&self) -> Option<WaitNotificationsWake> {
        if let Some(wake) = self.reconcile_dead_detached_runtimes() {
            return Some(wake);
        }
        self.settle_for_terminal_agent_or_check_coordination().or_else(|| {
            self.deadline
                .filter(|deadline| now_ms() >= *deadline)
                .map(|_| WaitNotificationsWake::Timeout)
        })
    }

    fn settle_for_terminal_agent_or_check_coordination(&self) -> Option<WaitNotificationsWake> {
        if let Some(wake) = self.read_tracked_terminal_wake() {
            return Some(wake);
        }
        self.check_coordination()
    }

    fn read_tracked_terminal_wake(&self) -> Option<WaitNotificationsWake> {
        let agent_ids: Vec<JsString> = self.tracked_agent_ids.iter().cloned().collect();
        match read_multi_agent_agents(&self.control_db_path, &self.session_path, &agent_ids) {
            Ok(agents) => agents
                .into_iter()
                .find(|agent| !is_active_lifecycle(agent.lifecycle))
                .map(|agent| WaitNotificationsWake::Agent { agent: Box::new(agent) }),
            Err(error) => Some(WaitNotificationsWake::Error {
                message: error.message().clone(),
            }),
        }
    }

    fn reconcile_dead_detached_runtimes(&self) -> Option<WaitNotificationsWake> {
        let now_iso = crate::utils::iso_time::now_iso_string();
        let artifact_root = super::runtime::artifact_root_for_store(&self.store);
        match LifecycleCoordinator::reconcile_dead_detached_runtimes(
            &self.control_db_path,
            &now_iso,
            artifact_root.as_ref(),
        ) {
            Ok(0) => None,
            Ok(_) => {
                let claim_id = match pi_ai::utils::random_uuid::random_uuid() {
                    Ok(id) => id,
                    Err(error) => pi_js_compat::callback_error::throw_callback_uncaught(error.into()),
                };
                // Reuse this reconciliation's timestamp.
                let outbox_now = now_iso.clone();
                if let Err(error) = deliver_terminal_outbox_projections(&DeliverTerminalOutboxOptions {
                    artifact_root,
                    claim_id: claim_id.into(),
                    control_db_path: self.control_db_path.clone(),
                    now: Arc::new(move || Ok(outbox_now.clone().into())),
                    store: Arc::clone(&self.store),
                }) {
                    return Some(WaitNotificationsWake::Error { message: error.message });
                }
                None
            }
            Err(error) => Some(WaitNotificationsWake::Error {
                message: error.message().clone(),
            }),
        }
    }

    fn check_coordination(&self) -> Option<WaitNotificationsWake> {
        let recipient = self.recipient.as_ref()?;
        match has_pending_runtime_coordination_message(&recipient.control_db_path, &recipient.address) {
            Ok(true) => Some(WaitNotificationsWake::Coordination { prompt: None }),
            Ok(false) => None,
            Err(error) => Some(WaitNotificationsWake::Error {
                message: error.message().clone(),
            }),
        }
    }
}

pub async fn wait_notifications_runtime(
    store: &Arc<MultiAgentStore>,
    runtime_handles: &super::runtime::MultiAgentRuntimeHandles,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    ctx: Option<&ExtensionContext>,
) -> Result<WaitNotificationsWake, HandlerError> {
    if let Some(ctx) = ctx
        && ctx.is_child_agent_runtime()?
    {
        return Ok(WaitNotificationsWake::Unavailable {
            message: CHILD_ORCHESTRATION_UNAVAILABLE_MESSAGE.into(),
        });
    }
    if let Some(ctx) = ctx {
        mirror_pending_lifecycle_runtime_mailbox_messages(store, ctx)?;
    }
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(WaitNotificationsWake::Unavailable {
            message: "wait_agent requires a persisted supervisor session.".into(),
        });
    };
    super::runtime::deliver_terminal_outbox_for_store(store).map_err(|error| HandlerError::new(error.message))?;
    let pending = list_pending_terminal_notifications(store, &persistence.control_db_path, &persistence.session_path)?;
    if let Some(first) = pending.first() {
        return Ok(WaitNotificationsWake::Agent {
            agent: Box::new(first.0.clone()),
        });
    }
    let recipient = runtime_coordination_recipient(ctx)?;
    let agents = read_active_multi_agent_agents(&persistence.control_db_path, &persistence.session_path)
        .map_err(|error| HandlerError::new(error.message()))?
        .into_iter()
        .filter(|agent| !is_explore_consultation(agent))
        .collect();
    let deadline = runtime_handles
        .latest_model_request_started_at
        .lock()
        .expect("model request start")
        .map(|started| started + 25 * 60_000);
    Ok(WaitAgentsWakeWatcher::new(WaitAgentsWakeWatcherOptions {
        deadline,
        active_agents: agents,
        control_db_path: persistence.control_db_path,
        recipient,
        session_path: persistence.session_path,
        signal,
        store: Arc::clone(store),
        wait_wake_listeners: runtime_handles.wait_wake_listeners.clone(),
    })
    .wait()
    .await)
}

pub fn consume_notifications_runtime(
    store: &Arc<MultiAgentStore>,
    wake: &WaitNotificationsWake,
    ctx: Option<&ExtensionContext>,
    format_agent_status: &dyn Fn(&AgentSnapshot) -> pi_js_compat::js_json::JsString,
) -> Result<AgentToolResult, HandlerError> {
    match wake {
        WaitNotificationsWake::Agent { agent } => consume_agent_wake(store, agent, format_agent_status),
        other => consume_non_agent_wake(store, other, ctx),
    }
}

fn consume_non_agent_wake(
    store: &Arc<MultiAgentStore>,
    wake: &WaitNotificationsWake,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    match wake {
        WaitNotificationsWake::Agent { .. } => unreachable!("agent wakes are handled separately"),
        WaitNotificationsWake::Cancelled => Ok(tool_result("Wait cancelled.", json!({}))),
        WaitNotificationsWake::Coordination { prompt } => consume_coordination_wake(prompt.as_ref(), ctx),
        WaitNotificationsWake::Error { message } => Ok(tool_result(js_format!("Wait failed: {}", message), json!({}))),
        WaitNotificationsWake::None => Ok(empty_tool_result()),
        WaitNotificationsWake::Timeout => Ok(tool_result(
            "Wait slice timed out: agents are still running. No agents were cancelled. You can wait again after the next model request.",
            json!({"timedOut":true}),
        )),
        WaitNotificationsWake::Unavailable { message } => Ok(tool_result(message.clone(), json!({}))),
        WaitNotificationsWake::WakeUp { wake_up } => {
            let agent = wake_up.agent_id.as_ref().and_then(|agent_id| store.get_agent(agent_id));
            let text = match agent {
                Some(agent) => {
                    pi_js_compat::js_json::JsString::from("Woken after steering ") + &agent.display_name + "."
                }
                None => "Woken after supervisor steering.".into(),
            };
            Ok(tool_result(text, json!({"wakeUp": wake_up})))
        }
    }
}

fn consume_coordination_wake(
    prompt: Option<&pi_js_compat::js_json::JsString>,
    ctx: Option<&ExtensionContext>,
) -> Result<AgentToolResult, HandlerError> {
    if let Some(prompt) = prompt.filter(|prompt| !prompt.is_empty()) {
        return Ok(tool_result(prompt.clone(), json!({})));
    }
    let coordination = take_pending_wait_coordination(runtime_coordination_recipient(ctx)?)?;
    Ok(match coordination {
        Some((prompt, delivery)) => {
            let details = delivery.map_or_else(|| json!({}), |delivery| json!({"runtimeMailboxDelivery": delivery}));
            tool_result(prompt, details)
        }
        None => tool_result("Coordination input changed before delivery.", json!({})),
    })
}

fn consume_agent_wake(
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    format_agent_status: &dyn Fn(&AgentSnapshot) -> pi_js_compat::js_json::JsString,
) -> Result<AgentToolResult, HandlerError> {
    if let Some(persistence) = store.get_persistence_target() {
        super::runtime::deliver_terminal_outbox_for_store(store).map_err(|error| HandlerError::new(error.message))?;
        if let Some(pending) = consume_pending_terminal_notifications(
            store,
            &persistence.control_db_path,
            &persistence.session_path,
            format_agent_status,
        )? {
            return Ok(pending);
        }
    }
    Ok(tool_result(format_agent_status(agent), json!({"agent": agent})))
}

fn runtime_coordination_recipient(
    ctx: Option<&ExtensionContext>,
) -> Result<Option<RuntimeCoordinationRecipient>, HandlerError> {
    let Some(ctx) = ctx else {
        return Ok(None);
    };
    let Some(control_db_path) = ctx.control_db_path()? else {
        return Ok(None);
    };
    let address = resolve_own_main_runtime_coordination_recipient(&control_db_path)
        .map_err(|error| HandlerError::new(error.message()))?;
    Ok(address.map(|address| RuntimeCoordinationRecipient {
        address,
        control_db_path,
    }))
}

/// Room kept for the queued-messages note under the generic tool-output cap.
const QUEUED_NOTE_RESERVE_BYTES: usize = 128;

/// Shared-channel posts read for one wait, before any of them is delivered.
struct PendingSharedChannel {
    messages: Vec<SharedChannelMessage>,
    tail_id: i64,
}

/// Wait results pass through the generic tool-output cap, which keeps only the tail. Mailbox prompts
/// and then channel posts are delivered while they fit (at least one item); the rest stay pending for
/// the next wait, so nothing delivered ends up visible only in the spill file (QA r73).
fn take_pending_wait_coordination(
    recipient: Option<RuntimeCoordinationRecipient>,
) -> Result<Option<(JsString, Option<pi_js_compat::js_json::JsValue>)>, HandlerError> {
    let Some(recipient) = recipient else {
        return Ok(None);
    };
    let session_id = &recipient.address.session_id;
    let mut mailbox_messages = take_runtime_mailbox_messages_for_delivery(
        &recipient.control_db_path,
        &recipient.address,
        |message| Ok(is_runtime_coordination_mailbox_message(message)),
        usize::MAX,
    )
    .map_err(|error| HandlerError::new(error.message()))?;
    let read = read_pending_wait_shared_channel(&recipient).and_then(|channel| {
        let mailbox_sections = mailbox_messages
            .iter()
            .map(|message| format_runtime_mailbox_prompt(message, session_id))
            .collect::<Result<Vec<_>, _>>()
            .map_err(HandlerError::new)?;
        Ok((mailbox_sections, channel))
    });
    let (mut sections, channel) = match read {
        Ok(read) => read,
        Err(error) => {
            release_claims(&recipient.control_db_path, &mailbox_messages)?;
            return Err(error);
        }
    };
    let mailbox_count = sections.len();
    let mut channel_messages = channel
        .as_ref()
        .map_or_else(Vec::new, |channel| channel.messages.clone());
    sections.extend(
        channel_messages
            .iter()
            .map(|message| format_shared_channel_message(message, session_id)),
    );
    let kept = count_sections_within_budget(&sections, output_budget(!channel_messages.is_empty(), session_id));
    let kept_mailbox = kept.min(mailbox_count);
    let kept_channel = kept - kept_mailbox;
    release_claims(&recipient.control_db_path, &mailbox_messages[kept_mailbox..])?;
    if let Some(channel) = &channel {
        advance_wait_shared_channel_cursor(&recipient, channel, kept_channel)?;
    }
    let queued = sections.len() - kept;
    mailbox_messages.truncate(kept_mailbox);
    channel_messages.truncate(kept_channel);
    sections.truncate(kept_mailbox);
    if !channel_messages.is_empty() {
        sections.push(format_shared_channel_prompt(&channel_messages, session_id));
    }
    if queued > 0 {
        sections.push(js_format!(
            "[{} more coordination message{} queued; call wait_agent again to read them.]",
            queued,
            if queued == 1 { " is" } else { "s are" }
        ));
    }
    let delivery = (!mailbox_messages.is_empty()).then(|| json!({
        "controlDbPath": recipient.control_db_path,
        "messages": mailbox_messages.iter().map(|message| json!({"id":message.id, "storeRef":message.store_ref})).collect::<Vec<_>>(),
    }));
    Ok((!sections.is_empty()).then(|| (JsString::join(sections, "\n\n"), delivery)))
}

/// Bytes and lines left for coordination items after the queued note and, when channel posts are
/// pending, the channel guidance that follows them.
fn output_budget(has_channel_posts: bool, session_id: &JsString) -> (usize, usize) {
    let (guidance_bytes, guidance_lines) = if has_channel_posts {
        text_size(&format_shared_channel_prompt(&[], session_id))
    } else {
        (0, 0)
    };
    (
        DEFAULT_MAX_BYTES.saturating_sub(QUEUED_NOTE_RESERVE_BYTES + guidance_bytes),
        DEFAULT_MAX_LINES.saturating_sub(2 + guidance_lines),
    )
}

fn release_claims(control_db_path: &JsString, messages: &[RuntimeMailboxMessage]) -> Result<(), HandlerError> {
    for message in messages {
        release_runtime_mailbox_message_claim(control_db_path, message.id)
            .map_err(|error| HandlerError::new(error.message()))?;
    }
    Ok(())
}

/// UTF-8 bytes and lines of one section, as the tool-output cap counts them.
fn text_size(text: &JsString) -> (usize, usize) {
    let bytes = encode_node_utf8(text);
    (bytes.len(), bytes.matches('\n').count() + 1)
}

/// How many leading sections, joined by blank lines, fit in `(max_bytes, max_lines)`; at least one.
fn count_sections_within_budget(sections: &[JsString], (max_bytes, max_lines): (usize, usize)) -> usize {
    let (mut bytes, mut lines) = (0, 0);
    for (index, section) in sections.iter().enumerate() {
        let (section_bytes, section_lines) = text_size(section);
        let separator = if index == 0 { (0, 0) } else { (2, 1) };
        bytes += section_bytes + separator.0;
        lines += section_lines + separator.1;
        if index > 0 && (bytes > max_bytes || lines > max_lines) {
            return index;
        }
    }
    sections.len()
}

/// Channel posts after the recipient's cursor, without self-echo or child posts. Child runtimes and
/// sessions without a cursor read none.
fn read_pending_wait_shared_channel(
    recipient: &RuntimeCoordinationRecipient,
) -> Result<Option<PendingSharedChannel>, HandlerError> {
    if recipient.address.agent_id.is_some() {
        return Ok(None);
    }
    let Some(cursor) = read_shared_channel_cursor(&recipient.control_db_path, &recipient.address)
        .map_err(|error| HandlerError::new(error.message()))?
    else {
        return Ok(None);
    };
    let tail_id =
        read_shared_channel_tail(&recipient.control_db_path).map_err(|error| HandlerError::new(error.message()))?;
    let messages = read_shared_channel_messages_through(&recipient.control_db_path, cursor, tail_id)?
        .into_iter()
        .filter(|message| {
            message.sender.agent_id.is_none()
                && (message.origin_host.is_some() || message.sender.session_id != recipient.address.session_id)
        })
        .collect();
    Ok(Some(PendingSharedChannel { messages, tail_id }))
}

/// Move the cursor past the delivered posts: to the tail when all were delivered, else to the last
/// delivered post, so undelivered posts are read again by the next wait.
fn advance_wait_shared_channel_cursor(
    recipient: &RuntimeCoordinationRecipient,
    channel: &PendingSharedChannel,
    delivered: usize,
) -> Result<(), HandlerError> {
    let through = if delivered == channel.messages.len() {
        channel.tail_id
    } else if delivered == 0 {
        return Ok(());
    } else {
        channel.messages[delivered - 1].id
    };
    advance_shared_channel_cursor(&recipient.control_db_path, &recipient.address, through)
        .map_err(|error| HandlerError::new(error.message()))
}

fn read_shared_channel_messages_through(
    control_db_path: &JsString,
    cursor: i64,
    last_message_id: i64,
) -> Result<Vec<SharedChannelMessage>, HandlerError> {
    let mut messages = Vec::new();
    let mut cursor = cursor;
    while cursor < last_message_id {
        let page =
            list_shared_channel_messages_after(control_db_path, cursor, SHARED_CHANNEL_PAGE_LIMIT, last_message_id)
                .map_err(|error| HandlerError::new(error.message()))?;
        let Some(last_page_message) = page.last() else {
            break;
        };
        cursor = last_page_message.id;
        messages.extend(page);
    }
    Ok(messages)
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

fn list_pending_terminal_notifications(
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

fn consume_pending_terminal_notifications(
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

#[cfg(test)]
mod tracked_read_failure_tests {
    use super::*;
    use crate::core::multi_agent_store::MultiAgentStoreOptions;
    use crate::core::session_control_db::read_multi_agent_state;

    #[test]
    fn tracked_terminal_wake_preserves_captured_agent_order() {
        let directory = tempfile::tempdir().unwrap();
        let db_path: JsString = directory.path().join("control.db").to_str().unwrap().into();
        let session_path: JsString = "/fixture/session".into();
        read_multi_agent_state(&db_path, &session_path).unwrap();
        let db = crate::core::sqlite::create_sqlite_database(&db_path.to_utf8().unwrap()).unwrap();
        let now = crate::utils::iso_time::now_iso_string();
        let mut agents = (0..32)
            .map(|id| {
                let mut agent = super::super::shared::empty_agent(format!("agent_{id}"));
                agent.created_at = now.clone().into();
                agent.updated_at = now.clone().into();
                agent
            })
            .collect::<Vec<_>>();
        for agent in &agents {
            db.execute(
                "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
                [
                    session_path.to_utf8().unwrap(),
                    agent.id.to_utf8().unwrap(),
                    pi_js_compat::js_json::stringify_lossless(&json!(agent)),
                    now.clone(),
                ],
            )
            .unwrap();
        }
        drop(db);
        for _ in 0..16 {
            agents.reverse();
            let watcher = WaitAgentsWakeWatcher::new(WaitAgentsWakeWatcherOptions {
                deadline: None,
                active_agents: agents.clone(),
                control_db_path: db_path.clone(),
                recipient: None,
                session_path: session_path.clone(),
                signal: None,
                store: Arc::new(MultiAgentStore::new(Default::default())),
                wait_wake_listeners: Default::default(),
            });
            let Some(WaitNotificationsWake::Agent { agent }) = watcher.read_tracked_terminal_wake() else {
                panic!("terminal wake required")
            };
            assert_eq!(agent.id, agents[0].id);
        }
    }

    #[test]
    fn tracked_agent_read_failure_wakes_with_error_instead_of_disappearing() {
        let directory = tempfile::tempdir().unwrap();
        let blocked_db: JsString = directory.path().to_str().unwrap().into();
        let session_path: JsString = "/fixture/session".into();
        let agent_ids = vec![JsString::from("agent_1")];
        let expected = read_multi_agent_agents(&blocked_db, &session_path, &agent_ids).unwrap_err();
        let watcher = WaitAgentsWakeWatcher {
            deadline: None,
            control_db_path: blocked_db,
            recipient: None,
            session_path,
            signal: None,
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            tracked_agent_ids: agent_ids.into_iter().collect(),
            wait_wake_listeners: WaitWakeListeners::default(),
        };
        for wake in [
            watcher.settle_for_terminal_agent_or_check_coordination(),
            watcher.on_notified(&Mutex::new(None)),
        ] {
            let Some(WaitNotificationsWake::Error { message }) = wake else {
                panic!("tracked DB failure must become an error wake, not an absent agent");
            };
            assert_eq!(&message, expected.message());
        }
    }
}

#[cfg(test)]
mod early_steering_tests {
    use super::*;
    use crate::core::multi_agent_store::AgentLifecycle;
    use crate::core::session_control_db::read_multi_agent_state;
    use std::time::Duration;

    /// A control DB holding one running agent, and a watcher that tracks it.
    fn running_agent_watcher(
        directory: &tempfile::TempDir,
        listeners: &WaitWakeListeners,
        deadline: Option<i64>,
    ) -> WaitAgentsWakeWatcher {
        let db_path: JsString = directory.path().join("control.db").to_str().unwrap().into();
        let session_path: JsString = "/fixture/session".into();
        read_multi_agent_state(&db_path, &session_path).unwrap();
        let now = crate::utils::iso_time::now_iso_string();
        let mut agent = super::super::shared::empty_agent("agent_1");
        agent.lifecycle = AgentLifecycle::Running;
        agent.created_at = now.clone().into();
        agent.updated_at = now.clone().into();
        crate::core::sqlite::create_sqlite_database(&db_path.to_utf8().unwrap())
            .unwrap()
            .execute(
                "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
                [
                    session_path.to_utf8().unwrap(),
                    "agent_1".to_owned(),
                    pi_js_compat::js_json::stringify_lossless(&json!(agent)),
                    now,
                ],
            )
            .unwrap();
        WaitAgentsWakeWatcher::new(WaitAgentsWakeWatcherOptions {
            deadline,
            active_agents: vec![agent],
            control_db_path: db_path,
            recipient: None,
            session_path,
            signal: None,
            store: Arc::new(MultiAgentStore::new(Default::default())),
            wait_wake_listeners: listeners.clone(),
        })
    }

    #[tokio::test]
    async fn steering_queued_before_the_wait_starts_wakes_it() {
        let directory = tempfile::tempdir().unwrap();
        let listeners = WaitWakeListeners::default();
        let watcher = running_agent_watcher(&directory, &listeners, None);
        listeners.emit(&WaitAgentsWakeUp::steering(None));
        let wake = tokio::time::timeout(Duration::from_secs(5), watcher.wait())
            .await
            .expect("early steering wakes the wait instead of being lost");
        let WaitNotificationsWake::WakeUp { wake_up } = wake else {
            panic!("steering wake expected");
        };
        assert_eq!(wake_up, WaitAgentsWakeUp::steering(None));
    }

    #[tokio::test]
    async fn delivered_steering_and_coordination_do_not_wake_a_later_wait() {
        let directory = tempfile::tempdir().unwrap();
        let listeners = WaitWakeListeners::default();
        listeners.emit(&WaitAgentsWakeUp::steering(None));
        // The next model request delivered the steering.
        listeners.clear_undelivered_steering();
        listeners.emit(&WaitAgentsWakeUp::coordination("later".into()));
        let watcher = running_agent_watcher(&directory, &listeners, Some(now_ms() + 300));
        assert!(matches!(watcher.wait().await, WaitNotificationsWake::Timeout));
    }
}

#[cfg(test)]
mod notification_performance_tests {
    use super::*;
    use crate::core::multi_agent_store::{MultiAgentStoreOptions, SessionPersistence};
    use crate::core::session_control_db::{read_active_multi_agent_agents, read_multi_agent_state};
    use std::time::{Duration, Instant};

    const HISTORY_AGENT_COUNT: usize = 7_000;
    const PENDING_AGENT_COUNT: usize = 141;

    struct SessionFixture {
        control_db_path: JsString,
        session_path: JsString,
    }

    impl SessionPersistence for SessionFixture {
        fn metadata_control_db_path(&self) -> Option<JsString> {
            Some(self.control_db_path.clone())
        }

        fn session_file(&self) -> Option<JsString> {
            Some(self.session_path.clone())
        }
    }

    fn serialize_agent(agent_id: &str, lifecycle: &str, explore_consultation: bool, now: &str) -> String {
        serde_json::to_string(&serde_json::json!({
            "id": agent_id,
            "parentId": "main",
            "displayName": agent_id,
            "agentType": "implement",
            "exploreConsultation": explore_consultation,
            "lifecycle": lifecycle,
            "revision": 2,
            "createdAt": now,
            "updatedAt": now,
            "cwd": "/repo",
            "permission": {"policy": "on-request", "narrowed": true},
            "result": {"summary": "done"}
        }))
        .expect("serialize agent")
    }

    fn serialize_lifecycle_notice(agent_id: &str, message_id: &str, lifecycle: &str, now: &str) -> String {
        serde_json::to_string(&serde_json::json!({
            "id": message_id,
            "threadId": format!("agent-{lifecycle}:{agent_id}"),
            "fromAgentId": agent_id,
            "toAgentId": "main",
            "kind": "system",
            "status": "pending",
            "createdAt": now,
            "updatedAt": now,
            "body": format!("{agent_id} {lifecycle}: done")
        }))
        .expect("serialize lifecycle notification")
    }

    fn seed_terminal_history(session: &SessionFixture, now: &str) {
        read_multi_agent_state(&session.control_db_path, &session.session_path).unwrap();
        let control_db_path = session.control_db_path.to_utf8().unwrap();
        let session_path = session.session_path.to_utf8().unwrap();
        let mut connection = crate::core::sqlite::create_sqlite_database(&control_db_path).unwrap();
        let transaction = connection.transaction().unwrap();
        let mut insert_agent = transaction
            .prepare("INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)")
            .unwrap();
        let mut insert_message = transaction
            .prepare(
                "INSERT INTO multi_agent_mailbox_messages(session_path, message_id, data, updated_at) VALUES (?, ?, ?, ?)",
            )
            .unwrap();

        for index in 0..HISTORY_AGENT_COUNT {
            let agent_id = format!("history_{index}");
            let data = serialize_agent(&agent_id, "completed", false, now);
            insert_agent
                .execute([session_path.as_str(), agent_id.as_str(), data.as_str(), now])
                .unwrap();
        }
        for index in 0..PENDING_AGENT_COUNT {
            let agent_id = format!("pending-{index}");
            let agent_data = serialize_agent(&agent_id, "completed", false, now);
            insert_agent
                .execute([session_path.as_str(), agent_id.as_str(), agent_data.as_str(), now])
                .unwrap();
            let message_id = format!("notice-{index}");
            let message_data = serialize_lifecycle_notice(&agent_id, &message_id, "completed", now);
            insert_message
                .execute([session_path.as_str(), message_id.as_str(), message_data.as_str(), now])
                .unwrap();
        }
        for (agent_id, lifecycle, explore_consultation) in [
            ("explore-consultation", "completed", true),
            ("aborted-agent", "aborted", false),
        ] {
            let agent_data = serialize_agent(agent_id, lifecycle, explore_consultation, now);
            insert_agent
                .execute([session_path.as_str(), agent_id, agent_data.as_str(), now])
                .unwrap();
            let notice_lifecycle = if lifecycle == "aborted" { "failed" } else { lifecycle };
            let message_id = format!("notice-{agent_id}");
            let message_data = serialize_lifecycle_notice(agent_id, &message_id, notice_lifecycle, now);
            insert_message
                .execute([session_path.as_str(), message_id.as_str(), message_data.as_str(), now])
                .unwrap();
        }
        drop(insert_message);
        drop(insert_agent);
        transaction.commit().unwrap();
    }

    fn seed_active_explore_consultation(session: &SessionFixture, now: &str) {
        read_multi_agent_state(&session.control_db_path, &session.session_path).unwrap();
        let control_db_path = session.control_db_path.to_utf8().unwrap();
        let session_path = session.session_path.to_utf8().unwrap();
        let agent_data = serialize_agent("active-explore", "running", true, now);
        let connection = crate::core::sqlite::create_sqlite_database(&control_db_path).unwrap();
        connection
            .execute(
                "INSERT INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)",
                [session_path.as_str(), "active-explore", agent_data.as_str(), now],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn pending_notifications_skip_large_terminal_history() {
        let temporary = tempfile::tempdir().unwrap();
        let session = SessionFixture {
            control_db_path: temporary.path().join("control.sqlite").to_str().unwrap().into(),
            session_path: "/fixture/session".into(),
        };
        let fixture_now = crate::utils::iso_time::now_iso_string();
        seed_terminal_history(&session, &fixture_now);
        let store_clock: JsString = fixture_now.into();
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
            now: Some(Arc::new(move || Ok(store_clock.clone()))),
        }));
        store.restore_from_session_manager(&session).unwrap();
        let started_at = Instant::now();

        let pending =
            list_pending_terminal_notifications(&store, &session.control_db_path, &session.session_path).unwrap();

        let elapsed = started_at.elapsed();
        assert!(elapsed < Duration::from_secs(1), "lookup took {elapsed:?}");
        assert_eq!(pending.len(), PENDING_AGENT_COUNT + 1);
        assert_eq!(pending[0].0.display_name, JsString::from("pending-0"));
        assert_eq!(pending.last().unwrap().0.id, JsString::from("aborted-agent"));
        assert_eq!(
            pending.last().unwrap().0.lifecycle,
            crate::core::multi_agent_store::AgentLifecycle::Aborted
        );

        let consumed =
            consume_pending_terminal_notifications(&store, &session.control_db_path, &session.session_path, &|agent| {
                agent.display_name.clone()
            })
            .unwrap()
            .unwrap();
        let consumed_agents = serde_json::to_value(consumed).unwrap()["details"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|agent| agent["displayName"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let expected_agents = (0..PENDING_AGENT_COUNT)
            .map(|index| format!("pending-{index}"))
            .chain(std::iter::once("aborted-agent".to_owned()))
            .collect::<Vec<_>>();
        assert_eq!(consumed_agents, expected_agents);
        let remaining = store.list_mailbox_messages().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].from_agent_id, JsString::from("explore-consultation"));
        assert!(
            read_active_multi_agent_agents(&session.control_db_path, &session.session_path)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn active_explore_consultations_do_not_keep_wait_agent_open() {
        let temporary = tempfile::tempdir().unwrap();
        let session = SessionFixture {
            control_db_path: temporary.path().join("control.sqlite").to_str().unwrap().into(),
            session_path: "/fixture/session".into(),
        };
        let now = crate::utils::iso_time::now_iso_string();
        seed_active_explore_consultation(&session, &now);
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        store.restore_from_session_manager(&session).unwrap();
        let runtime_handles = super::super::runtime::MultiAgentRuntimeHandles::default();
        *runtime_handles
            .latest_model_request_started_at
            .lock()
            .expect("model request start") = Some(0);

        let wake = wait_notifications_runtime(&store, &runtime_handles, None, None)
            .await
            .unwrap();

        assert!(matches!(wake, WaitNotificationsWake::None));
    }
}
