//! Supervisor request/reply mail routed through the persisted runtime mailbox.

use pi_js_compat::js_json::JsValueParts;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[cfg(unix)]
use crate::core::session_control_db::mark_runtime_mailbox_signal_keepalive_installed;
use crate::core::session_control_db::{
    ControlDbError, PostSupervisorRequestInput, RuntimeMailboxAddress, RuntimeMailboxMessage, SupervisorReplyRoute,
    SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus, cancel_supervisor_request_by_route,
    deliver_runtime_mailbox_message, post_supervisor_request, read_question_by_route,
    read_runtime_mailbox_message_for_delivery, take_runtime_mailbox_messages_for_delivery,
};
use crate::core::supervisor_mail as store;
use crate::supervisor::request_evaluation::send_stored_response;
use crate::supervisor::request_wake::notify_supervisor_request;

pub const STORE_PATH: &str = "supervisor-mail";
const REPLY_PREFIX: &str = "supervisor_response:";
const INSPECT_NAMES_REPLY_PREFIX: &str = "supervisor_inspect_names_reply:";
const REQUEST_PREFIX: &str = "supervisor_request:";
const NOT_RUNNING_SUFFIX: &str = "-not-running";
const MAIL_CHECK_INTERVAL: Duration = Duration::from_millis(1_000);
const MAILBOX_REPLY_LIMIT: usize = 20;

/// Where the Supervisor session runs; `host` is set only when it is another machine.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorAddress {
    pub session_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<JsString>,
}

/// Request body passed to `submitSupervisorRequest` and `sendRemoteSupervisorRequest`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorRequestInput {
    pub deadline_at: String,
    pub kind: SupervisorRequestKind,
    #[serde(
        serialize_with = "js_json::serialize_object",
        deserialize_with = "js_json::deserialize_object"
    )]
    pub payload: JsObject,
    pub project_id: JsString,
    pub reply_to: SupervisorReplyRoute,
}

/// Supervisor reply objects remain lossless, including any fields added by the source runtime.
pub type SupervisorReply = JsObject;

#[derive(Clone)]
struct ReplyWaiter {
    id: u64,
    control_db_path: JsString,
    route: SupervisorReplyRoute,
    sender: mpsc::UnboundedSender<SupervisorReply>,
}

#[derive(Default)]
struct ReplyWaiterRegistry {
    waiters: HashMap<JsString, ReplyWaiter>,
    poll_task: Option<JoinHandle<()>>,
}

static REPLY_WAITERS: OnceLock<Mutex<ReplyWaiterRegistry>> = OnceLock::new();
static LOCALLY_ANSWERED_QUESTIONS: OnceLock<Mutex<HashSet<JsString>>> = OnceLock::new();
/// Questions whose Supervisor answer reached its waiting caller; the Supervisor can send it again.
static DELIVERED_ANSWERS: OnceLock<Mutex<HashSet<JsString>>> = OnceLock::new();
static NEXT_WAITER_ID: AtomicU64 = AtomicU64::new(1);

fn reply_waiters() -> &'static Mutex<ReplyWaiterRegistry> {
    REPLY_WAITERS.get_or_init(|| Mutex::new(ReplyWaiterRegistry::default()))
}

fn locally_answered_questions() -> &'static Mutex<HashSet<JsString>> {
    LOCALLY_ANSWERED_QUESTIONS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn delivered_answers() -> &'static Mutex<HashSet<JsString>> {
    DELIVERED_ANSWERS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the given host is different from this machine's hostname.
pub fn is_remote_host(host: Option<&JsString>) -> bool {
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    host.is_some_and(|host| host != &local_host)
}

/// Sends one response to the runtime that asked.
pub fn send_supervisor_reply(
    control_db_path: &JsString,
    supervisor_session_id: &JsString,
    route: &SupervisorReplyRoute,
    reply: &JsObject,
) -> Result<i64, ControlDbError> {
    store::queue_supervisor_reply(control_db_path, supervisor_session_id, route, reply)
}

pub(crate) fn attach_question_images(
    message: &mut JsValue,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<(), serde_json::Error> {
    if !images.is_empty() {
        message["images"] = js_json::to_value(images)?;
    }
    Ok(())
}

/// Queues a request for a Supervisor session on another host.
pub fn send_remote_supervisor_request(
    control_db_path: &JsString,
    supervisor: &SupervisorAddress,
    request: &SupervisorRequestInput,
) -> Result<i64, ControlDbError> {
    let request = js_json::to_value(request).map_err(|error| ControlDbError::new(error.to_string()))?;
    let JsValueParts::Object(request) = request.into_parts() else {
        return Err(ControlDbError::new("Invalid Supervisor request envelope"));
    };
    let host = supervisor
        .host
        .as_ref()
        .ok_or_else(|| ControlDbError::new("Remote Supervisor address is missing a host"))?;
    store::queue_remote_supervisor_request(control_db_path, &supervisor.session_id, host, &request)
}

/// Queues cancellation of a routed request for a Supervisor session on another host.
pub fn send_remote_supervisor_cancel(
    control_db_path: &JsString,
    supervisor: &SupervisorAddress,
    route: &SupervisorReplyRoute,
    reason: &JsString,
    local_answers: Option<&JsObject>,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<i64, ControlDbError> {
    let host = supervisor
        .host
        .as_ref()
        .ok_or_else(|| ControlDbError::new("Remote Supervisor address is missing a host"))?;
    store::queue_remote_supervisor_cancel(
        control_db_path,
        &supervisor.session_id,
        host,
        route,
        reason,
        local_answers,
        images,
    )
}

pub enum SupervisorRequestSubmission {
    Routed,
    /// Use the stored review state without replaying escalation mail.
    RestoredEscalation,
}

/// Routes a request to the Supervisor, or restores a local nonblocking question's existing escalation.
pub fn submit_supervisor_request(
    control_db_path: &JsString,
    supervisor: &SupervisorAddress,
    request: &SupervisorRequestInput,
) -> Result<SupervisorRequestSubmission, ControlDbError> {
    use SupervisorRequestSubmission::{RestoredEscalation, Routed};

    if is_remote_host(supervisor.host.as_ref()) {
        send_remote_supervisor_request(control_db_path, supervisor, request)?;
        return Ok(Routed);
    }
    let reply_to = js_json::to_value(&request.reply_to).map_err(|error| ControlDbError::new(error.to_string()))?;
    let input = PostSupervisorRequestInput {
        sender_session_id: request.reply_to.session_id.clone(),
        project_id: request.project_id.clone(),
        kind: request.kind,
        payload: request.payload.clone(),
        reply_to: Some(reply_to),
        deadline_at: request.deadline_at.clone(),
    };
    let Some(existing) = post_or_read_routed_request(control_db_path, &request.reply_to, &input)? else {
        return Ok(Routed);
    };
    let nonblocking = request.payload.get("blocking").and_then(JsValue::as_bool) == Some(false);
    if nonblocking && existing.status == SupervisorRequestStatus::Escalated {
        return Ok(RestoredEscalation);
    }
    send_stored_response(control_db_path, existing, &supervisor.session_id)?;
    Ok(Routed)
}

/// Posts a request and wakes the Supervisor, unless this question already has a stored entry.
fn post_or_read_routed_request(
    control_db_path: &JsString,
    route: &SupervisorReplyRoute,
    input: &PostSupervisorRequestInput,
) -> Result<Option<SupervisorRequest>, ControlDbError> {
    if input.kind == SupervisorRequestKind::Question
        && let Some(existing) = read_question_by_route(control_db_path, route)?
    {
        return Ok(Some(existing));
    }
    post_supervisor_request(control_db_path, input)?;
    notify_supervisor_request(control_db_path);
    Ok(None)
}

/// Cancels a submitted request locally or sends a cancellation through the relay.
pub fn cancel_submitted_supervisor_request(
    control_db_path: &JsString,
    supervisor: &SupervisorAddress,
    route: &SupervisorReplyRoute,
    reason: &JsString,
    local_answers: Option<&JsObject>,
    images: &[crate::core::session_control_db::QuestionAnswerImage],
) -> Result<(), ControlDbError> {
    if is_remote_host(supervisor.host.as_ref()) {
        send_remote_supervisor_cancel(control_db_path, supervisor, route, reason, local_answers, images)?;
        return Ok(());
    }
    if cancel_supervisor_request_by_route(control_db_path, route, reason, local_answers, images)? {
        notify_supervisor_request(control_db_path);
    }
    Ok(())
}

/// Asks a remote host to describe a session there; the response uses `route`.
pub fn send_session_inspection_request(
    control_db_path: &JsString,
    target_session_id: &JsString,
    target_host: &JsString,
    route: &SupervisorReplyRoute,
) -> Result<i64, ControlDbError> {
    store::queue_session_inspection_request(control_db_path, target_session_id, target_host, route)
}

/// Requests names for only the specified sessions on a remote host.
pub fn send_session_names_request(
    control_db_path: &JsString,
    target_host: &JsString,
    session_ids: &[JsString],
    route: &SupervisorReplyRoute,
) -> Result<Option<i64>, ControlDbError> {
    store::queue_session_names_request(control_db_path, target_host, session_ids, route)
}

/// Whether this relay mailbox ID carries a session-inspection request.
pub fn is_session_inspection_request(message_id: &JsString) -> bool {
    store::is_session_inspection_request(message_id)
}

/// Queues a request or cancellation received from another host for the local Supervisor.
pub fn ingest_supervisor_request_mail(
    control_db_path: &JsString,
    message: &RuntimeMailboxMessage,
) -> Result<bool, ControlDbError> {
    let message_id = &message.store_ref.message_id;
    if message_id.starts_with("supervisor_cancel:") {
        return ingest_supervisor_cancel_mail(control_db_path, message);
    }
    if message_id.starts_with(REQUEST_PREFIX) {
        return ingest_supervisor_request_message(control_db_path, message);
    }
    Ok(false)
}

fn ingest_supervisor_cancel_mail(
    control_db_path: &JsString,
    message: &RuntimeMailboxMessage,
) -> Result<bool, ControlDbError> {
    let message_id = &message.store_ref.message_id;
    let body = parse_mail_body(message)?;
    let route = read_route(body.get("replyTo"), message_id)?;
    let reason = required_string(&body, "reason").map_err(|_| malformed_mail(message_id))?;
    let local_answers = read_local_answers(&body, message_id)?;
    let images: Vec<crate::core::session_control_db::QuestionAnswerImage> = body
        .get("images")
        .map(js_json::from_value)
        .transpose()
        .map_err(|error| ControlDbError::new(error.to_string()))?
        .unwrap_or_default();
    if cancel_supervisor_request_by_route(control_db_path, &route, &reason, local_answers.as_ref(), &images)? {
        notify_supervisor_request(control_db_path);
    }
    Ok(true)
}

fn ingest_supervisor_request_message(
    control_db_path: &JsString,
    message: &RuntimeMailboxMessage,
) -> Result<bool, ControlDbError> {
    let message_id = &message.store_ref.message_id;
    let body = parse_mail_body(message)?;
    let (reply_to, route) = routed_reply_address(message, &body)?;
    let kind = body.get("kind").ok_or_else(|| malformed_mail(message_id))?;
    let payload = body
        .get("payload")
        .and_then(JsValue::as_object)
        .ok_or_else(|| malformed_mail(message_id))?;
    let project_id = required_string(&body, "projectId").map_err(|_| malformed_mail(message_id))?;
    let deadline_at = required_string(&body, "deadlineAt")
        .and_then(|value| value.to_utf8().map_err(|error| ControlDbError::new(error.to_string())))
        .map_err(|_| malformed_mail(message_id))?;
    if kind.as_string().is_some_and(|name| name == "goal_set_review") {
        let reply = legacy_goal_set_reply(payload, &deadline_at, message_id)?;
        send_supervisor_reply(control_db_path, &message.recipient.session_id, &route, &reply)?;
        return Ok(true);
    }
    let input = PostSupervisorRequestInput {
        sender_session_id: route.session_id.clone(),
        project_id,
        kind: js_json::from_value(kind).map_err(|_| malformed_mail(message_id))?,
        payload: payload.clone(),
        reply_to: Some(JsValue::Object(reply_to)),
        deadline_at,
    };
    if let Some(existing) = post_or_read_routed_request(control_db_path, &route, &input)? {
        send_stored_response(control_db_path, existing, &message.recipient.session_id)?;
    }
    Ok(true)
}

fn routed_reply_address(
    message: &RuntimeMailboxMessage,
    body: &JsObject,
) -> Result<(JsObject, SupervisorReplyRoute), ControlDbError> {
    let message_id = &message.store_ref.message_id;
    let mut reply_to = read_route_object(body.get("replyTo"), message_id)?;
    if let Some(host) = &message.sender_host {
        reply_to.insert("host".into(), JsValue::String(host.clone()));
    } else {
        reply_to.shift_remove(&JsString::from("host"));
    }
    let route = parse_reply_route(&reply_to, message_id)?;
    Ok((reply_to, route))
}

/// Older peers wait for a `set` reply. Echo their proposal without submitting it for review.
fn legacy_goal_set_reply(
    payload: &JsObject,
    deadline: &str,
    message_id: &JsString,
) -> Result<JsObject, ControlDbError> {
    let objective = required_string(payload, "proposedObjective").map_err(|_| malformed_mail(message_id))?;
    let response = if deadline <= crate::utils::iso_time::now_iso_string().as_str() {
        pi_js_compat::js_json!({"kind": "error", "reason": "Supervisor request deadline expired"})
    } else {
        pi_js_compat::js_json!({"kind": "set", "objective": objective, "reason": "Goal-set review retired"})
    };
    Ok(JsObject::from([
        ("requestKind".into(), JsValue::String("goal_set_review".into())),
        ("response".into(), response),
    ]))
}

fn read_local_answers(body: &JsObject, message_id: &JsString) -> Result<Option<JsObject>, ControlDbError> {
    match body.get("localAnswers") {
        None => Ok(None),
        Some(JsValue::Object(answers)) => Ok(Some(answers.clone())),
        Some(_) => Err(malformed_mail(message_id)),
    }
}

fn required_string(object: &JsObject, field: &str) -> Result<JsString, ControlDbError> {
    object
        .get(field)
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| ControlDbError::new(js_format!("Invalid Supervisor mail: expected string {}", field)))
}

fn malformed_mail(message_id: &JsString) -> ControlDbError {
    ControlDbError::new(js_format!("Malformed Supervisor mail {}", message_id))
}

fn parse_mail_body(message: &RuntimeMailboxMessage) -> Result<JsObject, ControlDbError> {
    js_json::parse_lossless(&message.body)
        .ok()
        .and_then(JsValue::into_object)
        .ok_or_else(|| malformed_mail(&message.store_ref.message_id))
}

fn read_route(value: Option<&JsValue>, message_id: &JsString) -> Result<SupervisorReplyRoute, ControlDbError> {
    let object = read_route_object(value, message_id)?;
    parse_reply_route(&object, message_id)
}

fn read_route_object(value: Option<&JsValue>, message_id: &JsString) -> Result<JsObject, ControlDbError> {
    match value {
        Some(JsValue::Object(route)) => Ok(route.clone()),
        _ => Err(malformed_mail(message_id)),
    }
}

fn parse_reply_route(route: &JsObject, message_id: &JsString) -> Result<SupervisorReplyRoute, ControlDbError> {
    js_json::from_value(&JsValue::Object(route.clone())).map_err(|_| malformed_mail(message_id))
}

/// Records a local user answer so a later escalation for that question is dropped.
pub fn mark_supervisor_question_answered_locally(route: &SupervisorReplyRoute) {
    lock(locally_answered_questions()).insert(store::supervisor_route_key(route));
}

/// Passes a claimed mailbox message to a waiting caller, or keeps/drops a stale question reply.
pub fn deliver_supervisor_mail(message: &RuntimeMailboxMessage) -> Result<bool, ControlDbError> {
    let Some(key) = read_mail_key(message) else {
        return Ok(false);
    };
    let waiter = lock(reply_waiters())
        .waiters
        .get(&key)
        .map(|waiter| (waiter.route.clone(), waiter.sender.clone()));
    if let Some((route, sender)) = waiter {
        let reply = read_reply(message, &route)?;
        if response_kind(&reply).is_some_and(|kind| kind == "answer") {
            lock(delivered_answers()).insert(key);
        }
        let _ = sender.send(reply);
        return Ok(true);
    }
    if !message.store_ref.message_id.starts_with(REPLY_PREFIX) {
        return Ok(true);
    }
    let reply = parse_mail_body(message)?;
    let request_kind = reply.get("requestKind").and_then(JsValue::as_string);
    if request_kind.is_none_or(|kind| kind != "question") {
        return Ok(true);
    }
    let is_escalation = response_kind(&reply).is_some_and(|kind| kind == "escalate");
    Ok(
        lock(delivered_answers()).contains(&key)
            || (is_escalation && lock(locally_answered_questions()).contains(&key)),
    )
}

fn response_kind(reply: &JsObject) -> Option<&JsString> {
    reply.get("response")?.as_object()?.get("kind")?.as_string()
}

fn read_mail_key(message: &RuntimeMailboxMessage) -> Option<JsString> {
    let message_id = &message.store_ref.message_id;
    if message_id.starts_with(REPLY_PREFIX) {
        return Some(reply_route_key(message_id, REPLY_PREFIX));
    }
    if message_id.starts_with(INSPECT_NAMES_REPLY_PREFIX) {
        return Some(reply_route_key(message_id, INSPECT_NAMES_REPLY_PREFIX));
    }
    if message_id.starts_with(REQUEST_PREFIX) && message_id.ends_with(NOT_RUNNING_SUFFIX) {
        return Some(message_id.slice(REQUEST_PREFIX.len(), message_id.len() - NOT_RUNNING_SUFFIX.len()));
    }
    None
}

fn reply_route_key(message_id: &JsString, prefix: &str) -> JsString {
    let route_and_kind = message_id.slice(prefix.len(), message_id.len());
    let suffix_separator = route_and_kind.units().iter().rposition(|unit| *unit == b':' as u16);
    match suffix_separator {
        Some(index)
            if route_and_kind.units()[index + 1..]
                .iter()
                .all(|unit| (b'a' as u16..=b'z' as u16).contains(unit))
                && index + 1 < route_and_kind.len() =>
        {
            route_and_kind.slice(0, index)
        }
        _ => route_and_kind,
    }
}

fn read_reply(
    message: &RuntimeMailboxMessage,
    route: &SupervisorReplyRoute,
) -> Result<SupervisorReply, ControlDbError> {
    if message.store_ref.message_id.starts_with(REPLY_PREFIX) {
        return parse_mail_body(message);
    }
    if message.store_ref.message_id.starts_with(INSPECT_NAMES_REPLY_PREFIX) {
        let mut reply = parse_mail_body(message)?;
        if let Some(host) = &message.sender_host {
            reply.insert("senderHost".into(), JsValue::String(host.clone()));
        }
        return Ok(reply);
    }
    let mut response = JsObject::new();
    response.insert("kind".into(), JsValue::String("error".into()));
    response.insert(
        "reason".into(),
        JsValue::String(js_format!("The Supervisor session is not running: {}", message.body)),
    );
    let mut reply = JsObject::new();
    reply.insert("type".into(), JsValue::String("supervisor_response".into()));
    reply.insert("requestId".into(), JsValue::String(route.request_id.clone()));
    reply.insert("requestKind".into(), JsValue::String("supervisor_advisory".into()));
    reply.insert("response".into(), JsValue::Object(response));
    reply.insert("notRunning".into(), JsValue::Bool(true));
    Ok(reply)
}

/// A subscription that yields each reply for one route until it is dropped.
pub struct SupervisorReplyWatcher {
    waiter_id: u64,
    route_key: JsString,
    receiver: mpsc::UnboundedReceiver<SupervisorReply>,
}

impl SupervisorReplyWatcher {
    pub async fn recv(&mut self) -> Option<SupervisorReply> {
        self.receiver.recv().await
    }
}

impl Drop for SupervisorReplyWatcher {
    fn drop(&mut self) {
        let task = {
            let mut registry = lock(reply_waiters());
            if registry
                .waiters
                .get(&self.route_key)
                .is_some_and(|waiter| waiter.id == self.waiter_id)
            {
                registry.waiters.remove(&self.route_key);
            }
            if registry.waiters.is_empty() {
                registry.poll_task.take()
            } else {
                None
            }
        };
        if let Some(task) = task {
            task.abort();
        }
    }
}

/// Watches for replies to one route, using mailbox signals and the source's one-second poll.
pub fn watch_supervisor_replies(
    control_db_path: &JsString,
    route: &SupervisorReplyRoute,
) -> Result<SupervisorReplyWatcher, ControlDbError> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| ControlDbError::new("watchSupervisorReplies requires an active Tokio runtime"))?;
    let route_key = store::supervisor_route_key(route);
    let waiter_id = NEXT_WAITER_ID.fetch_add(1, Ordering::Relaxed);
    let (sender, receiver) = mpsc::unbounded_channel();
    {
        let mut registry = lock(reply_waiters());
        registry.waiters.insert(
            route_key.clone(),
            ReplyWaiter {
                id: waiter_id,
                control_db_path: control_db_path.clone(),
                route: route.clone(),
                sender,
            },
        );
        if registry.poll_task.is_none() {
            registry.poll_task = Some(runtime.spawn(supervisor_mailbox_poll_loop()));
        }
    }
    let watcher = SupervisorReplyWatcher {
        waiter_id,
        route_key,
        receiver,
    };
    take_waited_replies()?;
    Ok(watcher)
}

async fn supervisor_mailbox_poll_loop() {
    let mut interval = tokio::time::interval(MAIL_CHECK_INTERVAL);
    interval.tick().await;
    #[cfg(unix)]
    let mut signal = install_supervisor_mailbox_signal();
    loop {
        if !has_reply_waiters() {
            return;
        }
        #[cfg(unix)]
        if !wait_for_supervisor_mailbox(&mut interval, &mut signal).await {
            return;
        }
        #[cfg(not(unix))]
        interval.tick().await;
        if !has_reply_waiters() {
            return;
        }
        if let Err(error) = take_waited_replies() {
            eprintln!("Failed to take Supervisor replies: {error}");
        }
    }
}

#[cfg(unix)]
fn install_supervisor_mailbox_signal() -> Option<tokio::signal::unix::Signal> {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2()) {
        Ok(signal) => {
            mark_runtime_mailbox_signal_keepalive_installed();
            Some(signal)
        }
        Err(error) => {
            eprintln!("Failed to install Supervisor mailbox signal handler: {error}");
            None
        }
    }
}

#[cfg(unix)]
async fn wait_for_supervisor_mailbox(
    interval: &mut tokio::time::Interval,
    signal: &mut Option<tokio::signal::unix::Signal>,
) -> bool {
    let Some(signal) = signal.as_mut() else {
        interval.tick().await;
        return true;
    };
    tokio::select! {
        _ = interval.tick() => true,
        received = signal.recv() => received.is_some(),
    }
}

fn has_reply_waiters() -> bool {
    !lock(reply_waiters()).waiters.is_empty()
}

fn take_waited_replies() -> Result<(), ControlDbError> {
    let waiters = lock(reply_waiters()).waiters.values().cloned().collect::<Vec<_>>();
    let waited_keys = waiters
        .iter()
        .map(|waiter| store::supervisor_route_key(&waiter.route))
        .collect::<HashSet<_>>();
    for waiter in waiters {
        let recipient = RuntimeMailboxAddress {
            session_id: waiter.route.session_id.clone(),
            agent_id: waiter.route.agent_id.clone(),
        };
        let messages = take_runtime_mailbox_messages_for_delivery(
            &waiter.control_db_path,
            &recipient,
            |message| Ok(read_mail_key(message).is_some_and(|key| waited_keys.contains(&key))),
            MAILBOX_REPLY_LIMIT,
        )?;
        for message in messages {
            deliver_waited_reply(&waiter.control_db_path, &message)?;
        }
    }
    Ok(())
}

fn deliver_waited_reply(control_db_path: &JsString, message: &RuntimeMailboxMessage) -> Result<(), ControlDbError> {
    if let Some(snapshot) = read_runtime_mailbox_message_for_delivery(control_db_path, message.id)?
        && snapshot.payload_valid
    {
        deliver_runtime_mailbox_message(control_db_path, message.id, snapshot.payload_data.as_deref())?;
    }
    deliver_supervisor_mail(message)?;
    Ok(())
}
