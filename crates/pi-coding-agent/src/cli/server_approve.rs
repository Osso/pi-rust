//! Secrets Broker, appfw and authd approval prompts shown to pi server clients as a question of the attested
//! session.
//!
//! Wire contract: `docs/specs/session-grants.md`, "Approval in Pi Desktop". A prompt is listed like a
//! direct dialog of the attested session, so `list_questions`, `question_updated`, hub relay and
//! device push carry it unchanged; `answer_question` resolves it here.

use std::collections::HashSet;
use std::io;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::server_attest::{
    ProcessRequest, WorkerSnapshot, attest_process, bind_listener, runs_below, worker_snapshot,
};
use super::server_command::{CommandContext, DirectQuestion, PublishUpdates, ServerState};
use super::server_question_handlers::direct_answered_summary;
use super::server_question_utils::direct_question_summary;

const BROKER_USER: &str = "secrets-broker";
/// authd runs as root and asks for authsudo calls of attested sessions.
const ROOT_UID: u32 = 0;
const LIMIT: usize = 16 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(2);
const MAX_TIMEOUT_SECS: u64 = 600;
/// How long a question or its answer waits for the next attempt after its requester ended.
const UNCLAIMED_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// Open and just-resolved approvals by question ID. One pi server daemon runs per process.
static APPROVALS: LazyLock<Mutex<IndexMap<JsString, Approval>>> = LazyLock::new(Default::default);

struct Approval {
    /// The process (PID, start ticks) that needs the answer.
    requester: (u32, u64),
    /// A repeated request gets only the question and the answer of its own program.
    peer_uid: u32,
    authsudo: bool,
    session_id: JsString,
    root_ref: JsString,
    question: DirectQuestion,
    text: JsString,
    options: Vec<JsString>,
    /// Taken by the first valid answer, or by the listener when its requester ends without one.
    decide: Option<oneshot::Sender<Decision>>,
    /// Set while no requester waits: the question stays open until this time.
    unclaimed_until: Option<Instant>,
    /// An answer given while no requester waited, for the next identical request.
    kept_decision: Option<Decision>,
    /// The answered or cancelled summary, listed until the listener removes the prompt.
    resolved: Option<JsObject>,
}

#[derive(Clone)]
enum Decision {
    Chosen(JsString),
    Cancelled,
}

impl Decision {
    fn reply(&self) -> Value {
        match self {
            Self::Chosen(choice) => json!({"status":"answered","choice":choice.to_utf8_lossy()}),
            Self::Cancelled => json!({"status":"cancelled"}),
        }
    }
}

enum Ended {
    Decided(Option<Decision>),
    Timeout,
    Disconnected,
}

struct Approver {
    authd_uid: u32,
    /// Peer uids that may ask, see [`approval_peers`].
    peer_uids: Vec<u32>,
    db: JsString,
    workers: WorkerSnapshot,
    publish: PublishUpdates,
    hub: Option<super::server_hub_requests::HubRequest>,
}

/// The only question type of authd; another value is an invalid request.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ApprovalKind {
    #[default]
    Authsudo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApprovalRequest {
    #[serde(default, rename = "kind")]
    _kind: ApprovalKind,
    pid: u32,
    start_time: u64,
    title: String,
    message: String,
    detail: String,
    options: Vec<String>,
    timeout_secs: u64,
}

/// Asks whether a process at or below this one waits for an answer, so that a time limit can wait too.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PendingQuery {
    pending_below: u32,
    start_time: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Approval(ApprovalRequest),
    Pending(PendingQuery),
}

impl ApprovalRequest {
    fn is_valid(&self) -> bool {
        let unique = self.options.iter().collect::<HashSet<_>>().len() == self.options.len();
        (1..=MAX_TIMEOUT_SECS).contains(&self.timeout_secs)
            && !self.options.is_empty()
            && unique
            && self.options.iter().all(|option| !option.is_empty())
    }
}

/// Root, the user of this server (appfw) and the `secrets-broker` user, when that user exists.
fn approval_peers(server_uid: u32, broker_uid: Option<u32>) -> Vec<u32> {
    [ROOT_UID, server_uid].into_iter().chain(broker_uid).collect()
}

fn lookup_broker_uid() -> Option<u32> {
    match nix::unistd::User::from_name(BROKER_USER) {
        Ok(user) => user.map(|user| user.uid.as_raw()),
        Err(error) => {
            eprintln!("pi server: Secrets Broker approvals unavailable: looking up {BROKER_USER}: {error}");
            None
        }
    }
}

/// Starts `@pi-approve-<uid>` for authd, appfw and the Secrets Broker.
pub(super) fn launch(state: &Arc<ServerState>) {
    let server_uid = rustix::process::getuid().as_raw();
    let peer_uids = approval_peers(server_uid, lookup_broker_uid());
    let name = format!("pi-approve-{server_uid}");
    let listener = match bind_listener(&name) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("pi server: approval prompts unavailable at @{name}: {error}");
            return;
        }
    };
    let db = match super::server_worker::control_db_path() {
        Ok(db) => db,
        Err(error) => {
            eprintln!(
                "pi server: approval prompts unavailable: {}",
                error.message().to_utf8_lossy()
            );
            return;
        }
    };
    let approver = Approver {
        authd_uid: ROOT_UID,
        peer_uids,
        db,
        workers: worker_snapshot(Arc::clone(state)),
        publish: Arc::clone(&state.publish_updates),
        hub: Some(super::server_attest::origin_requests(Arc::clone(state))),
    };
    tokio::spawn(serve(listener, Arc::new(approver)));
}

/// Summaries of every approval prompt, in the shape of a worker's direct dialogs.
pub(super) fn question_summaries() -> Vec<JsObject> {
    APPROVALS
        .lock()
        .expect("approval prompts lock")
        .iter()
        .filter(|(_, approval)| approval.kept_decision.is_none())
        .map(|(question_id, approval)| {
            let mut summary = approval
                .resolved
                .clone()
                .unwrap_or_else(|| direct_question_summary(question_id, &approval.session_id, &approval.question));
            approval.mark_source(&mut summary);
            summary
        })
        .collect()
}

/// Resolves an approval prompt from an `answer_question` frame; `None` when `question_id` is not one.
pub(super) fn resolve(
    question_id: &JsString,
    context: &CommandContext<'_>,
) -> Option<Result<JsObject, (&'static str, &'static str)>> {
    let mut approvals = APPROVALS.lock().expect("approval prompts lock");
    let approval = approvals.get_mut(question_id)?;
    Some(approval.resolve(question_id, context))
}

impl Approval {
    /// An answer on its way to an earlier requester belongs to that requester.
    fn can_be_taken_over(&self) -> bool {
        !self.authsudo && (self.resolved.is_none() || self.kept_decision.is_some())
    }

    /// The same program asks the same question for the same session tree.
    fn asks_the_same(&self, other: &Self) -> bool {
        self.peer_uid == other.peer_uid
            && self.root_ref == other.root_ref
            && self.question.questions == other.question.questions
    }

    fn mark_source(&self, summary: &mut JsObject) {
        if self.authsudo {
            summary.insert("authsudo".into(), JsValue::Bool(true));
            let local = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
            if !self.root_ref.starts_with(format!("{local}/")) {
                summary.insert("rootRef".into(), JsValue::String(self.root_ref.clone()));
            }
        } else {
            summary.insert("rootRef".into(), JsValue::String(self.root_ref.clone()));
        }
    }

    fn resolve(
        &mut self,
        question_id: &JsString,
        context: &CommandContext<'_>,
    ) -> Result<JsObject, (&'static str, &'static str)> {
        let Some((decision, mut summary)) = self.read_decision(question_id, context.frame) else {
            return Err(("invalid_request", "Answer with one of the approval options, or cancel"));
        };
        if self.authsudo
            && let Some(proof) = &context.state.authsudo_proof
        {
            let choice = match &decision {
                Decision::Chosen(value) if value == "cancelled" => {
                    return Err(("invalid_request", "Reserved cancellation option"));
                }
                Decision::Chosen(value) => value.to_utf8_lossy(),
                Decision::Cancelled => "cancelled".to_owned(),
            };
            let intent = super::server_authsudo_proof::Intent {
                action: "",
                session: &self.session_id.to_utf8_lossy(),
                question: &question_id.to_utf8_lossy(),
                decision: &choice,
            };
            if context.client.lock().expect("client lock").via_hub_link || !proof.accepts(context, intent) {
                return Err(("not_allowed", "A fresh authsudo signature is required"));
            }
        }
        self.mark_source(&mut summary);
        if self.unclaimed_until.is_some() && self.kept_decision.is_none() {
            self.kept_decision = Some(decision);
            self.unclaimed_until = Some(Instant::now() + UNCLAIMED_LIFETIME);
            return Ok(summary);
        }
        let Some(decide) = self.decide.take() else {
            return Err(("already_resolved", "The approval is no longer pending"));
        };
        if decide.send(decision).is_err() {
            return Err(("stale_runtime", "The approval request has ended"));
        }
        self.resolved = Some(summary.clone());
        Ok(summary)
    }

    fn read_decision(&self, question_id: &JsString, frame: &JsObject) -> Option<(Decision, JsObject)> {
        if frame.get("cancelled") == Some(&JsValue::Bool(true)) {
            let mut summary = direct_question_summary(question_id, &self.session_id, &self.question);
            summary.insert("state".into(), JsValue::String("cancelled".into()));
            summary.insert("answerable".into(), JsValue::Bool(false));
            return Some((Decision::Cancelled, summary));
        }
        let answers = frame.get("answers")?.as_object()?;
        let choice = answers.get(&self.text)?.as_string()?;
        if answers.len() != 1 || !self.options.contains(choice) {
            return None;
        }
        let summary = direct_answered_summary(question_id, &self.session_id, &self.question, answers);
        Some((Decision::Chosen(choice.clone()), summary))
    }
}

async fn serve(listener: UnixListener, approver: Arc<Approver>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Some(uid) = approval_peer(&stream, &approver.peer_uids) {
                        clients.spawn(serve_client(stream, Arc::clone(&approver), uid));
                    }
                }
                Err(error) => {
                    eprintln!("pi server: approval accept failed: {error}");
                    return;
                }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

fn approval_peer(stream: &UnixStream, peer_uids: &[u32]) -> Option<u32> {
    match rustix::net::sockopt::socket_peercred(stream) {
        Ok(peer) if peer_uids.contains(&peer.uid.as_raw()) => Some(peer.uid.as_raw()),
        Ok(peer) => {
            eprintln!("pi server: approval refused for uid {}", peer.uid.as_raw());
            None
        }
        Err(error) => {
            eprintln!("pi server: approval peer check failed: {error}");
            None
        }
    }
}

async fn serve_client(mut stream: UnixStream, approver: Arc<Approver>, peer_uid: u32) {
    let reply = match read_request(&mut stream).await {
        Some(Request::Approval(request)) => ask(&mut stream, request, &approver, peer_uid).await,
        Some(Request::Pending(query)) => Some(pending_reply(&query)),
        None => Some(json!({"status":"error"})),
    };
    let Some(reply) = reply else { return };
    if let Err(error) = stream.write_all(format!("{reply}\n").as_bytes()).await
        && error.kind() != io::ErrorKind::BrokenPipe
        && error.kind() != io::ErrorKind::ConnectionReset
    {
        eprintln!("pi server: approval client: {error}");
    }
}

async fn read_request(stream: &mut UnixStream) -> Option<Request> {
    let mut bytes = Vec::with_capacity(1024);
    let mut reader = BufReader::new(stream).take((LIMIT + 1) as u64);
    let read = tokio::time::timeout(REQUEST_DEADLINE, reader.read_until(b'\n', &mut bytes)).await;
    if !matches!(read, Ok(Ok(_))) || bytes.len() > LIMIT || bytes.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice::<Request>(&bytes)
        .ok()
        .filter(|request| match request {
            Request::Approval(request) => request.is_valid(),
            Request::Pending(_) => true,
        })
}

fn pending_reply(query: &PendingQuery) -> Value {
    let waiting = APPROVALS
        .lock()
        .expect("approval prompts lock")
        .values()
        .filter(|approval| approval.decide.is_some())
        .map(|approval| approval.requester)
        .collect::<Vec<_>>();
    let ancestor = ProcessRequest {
        pid: query.pending_below,
        start_time: query.start_time,
    };
    let pending = waiting
        .into_iter()
        .any(|(pid, start_time)| runs_below(ProcessRequest { pid, start_time }, &ancestor));
    json!({"status": if pending { "pending" } else { "none" }})
}

/// Shows the prompt until a decision, the timeout or the requester's disconnect; `None` means no reply.
async fn ask(stream: &mut UnixStream, request: ApprovalRequest, approver: &Approver, peer_uid: u32) -> Option<Value> {
    let authsudo = peer_uid == approver.authd_uid;
    let (session_id, root_ref) = match attested_session(&request, approver, authsudo).await {
        Ok(identity) => identity,
        Err(reply) => return Some(reply),
    };
    let Ok(dialog_id) = pi_ai::utils::random_uuid::random_uuid() else {
        eprintln!("pi server: approval prompt id: no randomness");
        return Some(json!({"status":"error"}));
    };
    let timeout = Duration::from_secs(request.timeout_secs);
    let approval = new_approval(
        session_id,
        root_ref,
        format!("approval-{dialog_id}").into(),
        request,
        peer_uid,
        authsudo,
    );
    let (question_id, mut decided) = match claim_or_register(approval) {
        Claim::Answered(decision) => return Some(decision.reply()),
        Claim::Waiting(question_id, decided) => (question_id, decided),
    };
    (approver.publish)();
    let mut byte = [0];
    let ended = tokio::select! {
        decision = &mut decided => Ended::Decided(decision.ok()),
        () = tokio::time::sleep(timeout) => Ended::Timeout,
        _ = stream.read(&mut byte) => Ended::Disconnected,
    };
    if matches!(ended, Ended::Decided(None)) {
        return Some(json!({"status":"error"}));
    }
    if !authsudo && !matches!(ended, Ended::Decided(_)) {
        return leave_unclaimed(question_id, &ended, &mut decided, &approver.publish);
    }
    let reply = closing_reply(&question_id, ended, &mut decided);
    // Clients see the answered or cancelled state before the prompt is withdrawn.
    (approver.publish)();
    APPROVALS
        .lock()
        .expect("approval prompts lock")
        .shift_remove(&question_id);
    (approver.publish)();
    reply
}

enum Claim {
    Answered(Decision),
    Waiting(JsString, oneshot::Receiver<Decision>),
}

/// Takes over the question of an identical earlier request, or adds a new one. Dropping the sender of
/// the earlier requester tells it that the question is no longer its own.
fn claim_or_register(mut approval: Approval) -> Claim {
    let now = Instant::now();
    let mut approvals = APPROVALS.lock().expect("approval prompts lock");
    approvals.retain(|_, open| open.unclaimed_until.is_none_or(|until| until > now));
    let earlier = approvals
        .iter()
        .find(|(_, open)| open.can_be_taken_over() && open.asks_the_same(&approval))
        .map(|(question_id, _)| question_id.clone());
    let (decide, decided) = oneshot::channel();
    let Some(question_id) = earlier else {
        approval.decide = Some(decide);
        let question_id = super::server_worker::question_key(&approval.session_id, &approval.question.dialog_id);
        approvals.insert(question_id.clone(), approval);
        return Claim::Waiting(question_id, decided);
    };
    if let Some(decision) = approvals[&question_id].kept_decision.clone() {
        approvals.shift_remove(&question_id);
        return Claim::Answered(decision);
    }
    let open = &mut approvals[&question_id];
    open.unclaimed_until = None;
    open.decide = Some(decide);
    open.requester = approval.requester;
    Claim::Waiting(question_id, decided)
}

/// Keeps the question open after its requester ended, so that the user's answer is not lost.
fn leave_unclaimed(
    question_id: JsString,
    ended: &Ended,
    decided: &mut oneshot::Receiver<Decision>,
    publish: &PublishUpdates,
) -> Option<Value> {
    let mut approvals = APPROVALS.lock().expect("approval prompts lock");
    let open = approvals.get_mut(&question_id)?;
    // The answer, or a takeover by a retry, can arrive in the same moment as the end of the requester.
    open.kept_decision = match decided.try_recv() {
        Ok(decision) => Some(decision),
        Err(oneshot::error::TryRecvError::Empty) => None,
        Err(oneshot::error::TryRecvError::Closed) => return None,
    };
    open.decide = None;
    open.unclaimed_until = Some(Instant::now() + UNCLAIMED_LIFETIME);
    drop(approvals);
    publish();
    tokio::spawn(withdraw_unclaimed(question_id, Arc::clone(publish)));
    matches!(ended, Ended::Timeout).then(|| json!({"status":"timeout"}))
}

async fn withdraw_unclaimed(question_id: JsString, publish: PublishUpdates) {
    tokio::time::sleep(UNCLAIMED_LIFETIME).await;
    let now = Instant::now();
    let mut approvals = APPROVALS.lock().expect("approval prompts lock");
    let expired = approvals
        .get(&question_id)
        .is_some_and(|open| open.unclaimed_until.is_some_and(|until| until <= now));
    if expired {
        approvals.shift_remove(&question_id);
        drop(approvals);
        publish();
    }
}

async fn attested_session(
    request: &ApprovalRequest,
    approver: &Approver,
    authsudo: bool,
) -> Result<(JsString, JsString), Value> {
    let process = ProcessRequest {
        pid: request.pid,
        start_time: request.start_time,
    };
    let db = approver.db.clone();
    let workers = Arc::clone(&approver.workers);
    let local = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    let host = local.clone();
    let attested = tokio::task::spawn_blocking(move || attest_process(process, &db, &host, &workers))
        .await
        .map_err(|_| json!({"status":"error"}))?;
    if authsudo && attested["status"] == "known" {
        let root = attested["rootRef"].as_str().unwrap_or_default();
        let allowed = if attested["state"] != "active" {
            Err(Some("this session is not active".into()))
        } else if root.starts_with(format!("{local}/").as_str()) {
            Ok(())
        } else {
            origin_authsudo_grant(approver.hub.as_ref(), &local, root).await
        };
        if let Err(reason) = allowed {
            eprintln!(
                "pi server: refused authsudo approval for root {root} (session {}, state {}): {}",
                attested["sessionId"].as_str().unwrap_or("-"),
                attested["state"].as_str().unwrap_or("-"),
                reason.as_deref().unwrap_or("the grant could not be checked")
            );
            return Err(match reason {
                Some(reason) => json!({"status":"error","reason":reason}),
                None => json!({"status":"error"}),
            });
        }
    }
    match (
        attested["status"].as_str(),
        attested["sessionId"].as_str(),
        attested["rootRef"].as_str(),
    ) {
        (Some("known"), Some(session_id), Some(root)) => Ok((session_id.into(), root.into())),
        (Some("unknown"), _, _) => Err(json!({"status":"unknown"})),
        _ => Err(json!({"status":"error"})),
    }
}

/// Checks that the root session's home host reports an authsudo grant.
/// The error has a reason only for a real refusal: authd asks again after an error without one.
async fn origin_authsudo_grant(
    hub: Option<&super::server_hub_requests::HubRequest>,
    local_host: &str,
    root_ref: &str,
) -> Result<(), Option<String>> {
    let Some((root_host, root_id)) = root_ref.split_once('/') else {
        return Err(None);
    };
    let Some(hub) = hub else {
        eprintln!("pi server: authsudo grant check for {root_ref}: this server has no hub link");
        return Err(None);
    };
    let frame = JsObject::from([
        ("type".into(), JsValue::String("check_remote_authsudo".into())),
        ("hostId".into(), JsValue::String(root_host.into())),
        ("sessionId".into(), JsValue::String(root_id.into())),
        ("grantorHostId".into(), JsValue::String(local_host.into())),
    ]);
    let Ok(reply) = tokio::time::timeout(Duration::from_secs(5), hub.request(frame)).await else {
        eprintln!("pi server: authsudo grant check for {root_ref} timed out");
        return Err(None);
    };
    if reply.get("success") != Some(&JsValue::Bool(true)) {
        eprintln!(
            "pi server: authsudo grant check for {root_ref} failed: {}",
            pi_js_compat::js_json::stringify_lossless(&reply)
        );
        return Err(None);
    }
    let data = reply.get("data");
    if data.and_then(|data| data.get("enabled")) == Some(&JsValue::Bool(true)) {
        return Ok(());
    }
    // A home host with an older version gives no reason.
    let reason = data
        .and_then(|data| data.get("reason"))
        .and_then(JsValue::as_string)
        .map_or_else(|| "no reason given".into(), JsString::to_utf8_lossy);
    Err(Some(format!(
        "refused by {root_host}, the home host of the session: {reason}"
    )))
}

fn new_approval(
    session_id: JsString,
    root_ref: JsString,
    dialog_id: JsString,
    request: ApprovalRequest,
    peer_uid: u32,
    authsudo: bool,
) -> Approval {
    let requester = (request.pid, request.start_time);
    let text = JsString::from(format!("{}\n\n{}", request.message, request.detail));
    let options = request.options.into_iter().map(JsString::from).collect::<Vec<_>>();
    let question = DirectQuestion {
        dialog_id: dialog_id.clone(),
        tool_call_id: dialog_id,
        blocking: true,
        created_at: super::server_worker::now_iso(),
        questions: approval_questions(&text, request.title.into(), &options),
        supervisor_review: false,
        supervisor_escalated: false,
    };
    Approval {
        requester,
        peer_uid,
        authsudo,
        session_id,
        root_ref,
        question,
        text,
        options,
        decide: None,
        unclaimed_until: None,
        kept_decision: None,
        resolved: None,
    }
}

/// The single-choice `ask_questions` payload that shows one approval prompt.
fn approval_questions(text: &JsString, title: JsString, options: &[JsString]) -> JsValue {
    let labels = options
        .iter()
        .map(|option| JsValue::object([("label", JsValue::String(option.clone()))]))
        .collect();
    JsValue::Array(vec![JsValue::object([
        ("question", JsValue::String(text.clone())),
        ("header", JsValue::String(title)),
        ("options", JsValue::Array(labels)),
        ("multiSelect", JsValue::Bool(false)),
    ])])
}

/// The reply for how the prompt ended. A decision that raced the timer or the disconnect wins.
fn closing_reply(question_id: &JsString, ended: Ended, decided: &mut oneshot::Receiver<Decision>) -> Option<Value> {
    let fallback = match ended {
        Ended::Decided(Some(decision)) => return Some(decision.reply()),
        Ended::Decided(None) => Some(json!({"status":"error"})),
        Ended::Timeout => Some(json!({"status":"timeout"})),
        Ended::Disconnected => None,
    };
    if let Some(approval) = APPROVALS.lock().expect("approval prompts lock").get_mut(question_id) {
        approval.decide = None;
    }
    decided.try_recv().map_or(fallback, |decision| Some(decision.reply()))
}

#[cfg(test)]
pub(super) fn serve_test_approvals(name: &str, db: JsString, state: &Arc<ServerState>) -> tokio::task::JoinHandle<()> {
    let approver = Approver {
        authd_uid: rustix::process::getuid().as_raw(),
        peer_uids: vec![rustix::process::getuid().as_raw()],
        db,
        workers: worker_snapshot(Arc::clone(state)),
        publish: Arc::clone(&state.publish_updates),
        hub: None,
    };
    tokio::spawn(serve(bind_listener(name).unwrap(), Arc::new(approver)))
}

#[cfg(test)]
mod tests;
