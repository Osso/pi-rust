//! Server command state types mapped from `coding-agent/src/cli/server-command.ts`.

use std::process::ExitStatus;
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

use crate::cli::server_devices::DeviceRegistry;
use crate::cli::server_hub::{HubClient, ServerHub};
use crate::cli::server_hub_requests::{HubRequest, LinkRequester};
use crate::core::remote_host::ToolOwner;

pub type ClientSend = Arc<dyn Fn(JsValue) + Send + Sync>;
pub type SharedClient = Arc<Mutex<Client>>;
pub type ServerClients = Arc<Mutex<Vec<SharedClient>>>;

#[derive(Debug, Clone, PartialEq)]
pub struct DirectQuestion {
    pub dialog_id: JsString,
    pub tool_call_id: JsString,
    pub blocking: bool,
    pub created_at: JsString,
    pub questions: JsValue,
    pub supervisor_review: bool,
    pub supervisor_escalated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnsweredDirectQuestion {
    pub answers: JsObject,
    pub image_digest: Option<[u8; 32]>,
    pub question: JsObject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentMode {
    Observe,
    Control,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BufferedEvent {
    pub sequence: u64,
    pub event: JsValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub mode: AttachmentMode,
    /// The worker runtime this attachment was made to; a restarted worker needs a new attach.
    pub runtime_instance_id: JsString,
    pub buffering: bool,
    pub events: Vec<BufferedEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subscription {
    Sessions,
    Questions,
    Machines,
    DeviceRequests,
}

/// The agent session that must be checked for Pi server control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPeer {
    pub host_id: JsString,
    pub session_id: JsString,
}

/// Who owns a connection: a user client has full control; an agent session is gated by its
/// `server_control` flag; an unmapped worker process fails closed for control commands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ClientPeer {
    #[default]
    User,
    Agent(AgentPeer),
    UnmappedAgent,
}

/// Origin details recorded when a peer is classified or forwarded, for refusal logs only.
#[derive(Debug, Clone, Default)]
pub struct PeerDetails {
    pub pid: Option<u32>,
    pub cgroup: Option<String>,
    pub mapped_session: Option<String>,
    pub caller_peer: Option<String>,
}

pub struct Client {
    pub send: ClientSend,
    pub attachments: Mutex<IndexMap<JsString, Attachment>>,
    pub subscriptions: Mutex<IndexSet<Subscription>>,
    pub hub_client: Option<HubClient>,
    /// True when this client receives commands from another machine's hub link.
    pub via_hub_link: bool,
    pub peer: ClientPeer,
    pub peer_details: PeerDetails,
}

/// One worker process and the server-owned question and attachment state associated with it.
pub type SharedWorker = Arc<Mutex<Worker>>;
/// Ordered wire summary; the optional `turn` belongs to the live worker and `model` belongs to the main thread.
pub type ServerSessionSummary = JsObject;
pub type PublishUpdates = Arc<dyn Fn() + Send + Sync>;

pub const PROTOCOL_VERSION: u64 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RevisionCounters {
    pub sessions: u64,
    pub questions: u64,
}

/// Hub channels opened by managed project workers over their RPC pipes, by worker session ID.
pub type WorkerHubChannels =
    Arc<Mutex<IndexMap<JsString, Arc<crate::cli::server_daemon::worker_requests::WorkerHubRegistry>>>>;

pub struct ServerState {
    pub workers: Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    pub worker_hub_channels: WorkerHubChannels,
    /// Protocol clients that receive subscription broadcasts, including hub-route worker channels.
    pub clients: ServerClients,
    pub server_instance_id: JsString,
    pub revisions: Arc<Mutex<RevisionCounters>>,
    pub publish_updates: PublishUpdates,
    pub hub: Arc<Mutex<Option<ServerHub>>>,
    /// `server.allowRemoteExecution`; false requires a grant for hub-link tool or sub-agent starts.
    pub allow_remote_execution: bool,
    pub file_manager_pilot: bool,
    pub authsudo_proof: Option<super::server_authsudo_proof::AuthsudoProof>,
    /// Executable path resolved at daemon startup, before the binary can be replaced.
    pub default_worker_executable: std::path::PathBuf,
    pub worker_executables: IndexMap<JsString, std::path::PathBuf>,
    pub hub_request: Mutex<Option<HubRequest>>,
    /// This spoke's link to the hub, which also carries its workers' hub channels.
    pub spoke_link: Arc<Mutex<Option<Arc<LinkRequester>>>>,
    pub devices: Option<DeviceRegistry>,
    /// Receives owned sessions without a worker so the daemon can restart them; `None` disables restarts.
    pub crashed_sessions: Option<tokio::sync::mpsc::UnboundedSender<RestartRequest>>,
    pub worker_requests: Option<tokio::sync::mpsc::UnboundedSender<WorkerRequest>>,
    /// Owned sessions not reopened yet after startup.
    pub restoring: super::server_restore::RestoringSessions,
    pub logins: super::server_logins::PendingLogins,
}

/// An owned session whose worker crashed, or whose reopen failed after a server start.
#[derive(Debug, Clone)]
pub struct RestartRequest {
    pub session_id: JsString,
    pub project_file: Option<JsString>,
    pub cwd: JsString,
    pub reason: crate::cli::args::ServerRestart,
}

pub struct CommandContext<'a> {
    pub frame: &'a JsObject,
    pub client: &'a Arc<Mutex<Client>>,
    pub state: &'a ServerState,
}

impl CommandContext<'_> {
    pub fn respond(&self, data: JsValue) {
        self.send(success_frame(self.frame, data));
    }

    pub fn fail(&self, code: impl Into<JsString>, message: impl Into<JsString>) {
        self.send(failure_frame(self.frame, code, message, None));
    }

    pub fn publish_updates(&self) {
        (self.state.publish_updates)();
    }

    fn send(&self, frame: JsValue) {
        let send = Arc::clone(&self.client.lock().expect("client lock").send);
        send(frame);
    }
}

pub(super) fn success_frame(frame: &JsObject, data: JsValue) -> JsValue {
    let mut response = response_frame(frame, true);
    response.insert("data".into(), data);
    JsValue::Object(response)
}

pub(super) fn failure_frame(
    frame: &JsObject,
    code: impl Into<JsString>,
    message: impl Into<JsString>,
    data: Option<JsValue>,
) -> JsValue {
    let mut error = JsObject::new();
    error.insert("code".into(), JsValue::String(code.into()));
    error.insert("message".into(), JsValue::String(message.into()));
    let mut response = response_frame(frame, false);
    response.insert("error".into(), JsValue::Object(error));
    if let Some(data) = data {
        response.insert("data".into(), data);
    }
    JsValue::Object(response)
}

fn response_frame(frame: &JsObject, success: bool) -> JsObject {
    let mut response = JsObject::new();
    response.insert("type".into(), JsValue::String("response".into()));
    if let Some(id) = frame.get("id") {
        response.insert("id".into(), id.clone());
    }
    if let Some(command) = frame.get("type") {
        response.insert("command".into(), command.clone());
    }
    response.insert("success".into(), JsValue::Bool(success));
    response
}

/// Shared daemon state pieces needed to drop a dead worker's hub channels on pipe EOF.
#[derive(Clone)]
pub struct WorkerHubCleanup {
    pub channels: WorkerHubChannels,
    pub hub: Arc<Mutex<Option<crate::cli::server_hub::ServerHub>>>,
    pub workers: Arc<Mutex<IndexMap<JsString, SharedWorker>>>,
    pub clients: ServerClients,
}

pub struct WorkerRequestQueue {
    pub(crate) source: std::sync::Weak<Mutex<Worker>>,
    pub(crate) sender: tokio::sync::mpsc::UnboundedSender<WorkerRequest>,
    /// Daemon hub state for dropping this worker's hub channels when its pipe closes.
    pub(crate) hub_cleanup: WorkerHubCleanup,
    /// The daemon answers the worker's computer use checks (project workers and remote children).
    pub(crate) computer_use: bool,
}

impl WorkerRequestQueue {
    /// The private request pipe every daemon worker gets; `None` when the daemon serves no requests.
    pub(crate) fn bind(state: &ServerState, worker: &SharedWorker, computer_use: bool) -> Option<Self> {
        let sender = state.worker_requests.clone()?;
        Some(Self {
            source: Arc::downgrade(worker),
            sender,
            hub_cleanup: WorkerHubCleanup {
                channels: Arc::clone(&state.worker_hub_channels),
                hub: Arc::clone(&state.hub),
                workers: Arc::clone(&state.workers),
                clients: Arc::clone(&state.clients),
            },
            computer_use,
        })
    }
}

pub struct WorkerProcess {
    terminate: Mutex<Option<oneshot::Sender<oneshot::Sender<bool>>>>,
    exited: watch::Receiver<Option<ExitStatus>>,
}

impl WorkerProcess {
    pub fn new(terminate: oneshot::Sender<oneshot::Sender<bool>>, exited: watch::Receiver<Option<ExitStatus>>) -> Self {
        Self {
            terminate: Mutex::new(Some(terminate)),
            exited,
        }
    }

    /// Sends SIGTERM, returning only after the process watcher attempts to deliver it.
    pub async fn kill(&self) -> bool {
        let terminate = self.terminate.lock().expect("worker termination lock").take();
        let Some(terminate) = terminate else {
            return false;
        };
        let (acknowledge, acknowledged) = oneshot::channel();
        if terminate.send(acknowledge).is_err() {
            return false;
        }
        acknowledged.await.unwrap_or(false)
    }

    pub async fn wait_exit(&self) -> Option<ExitStatus> {
        let mut exited = self.exited.clone();
        loop {
            if let Some(status) = *exited.borrow_and_update() {
                return Some(status);
            }
            if exited.changed().await.is_err() {
                return None;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTurn {
    pub busy: bool,
    pub since: JsString,
    /// Provisional until agent_settled; never published while busy.
    pub outcome: Option<&'static str>,
    /// A goal waits for its next Supervisor review; never published while busy.
    pub supervisor_wait: bool,
}

/// An open `select`, `confirm`, `input` or `editor` dialog of a worker.
pub struct PendingDialog {
    pub frame: JsValue,
    pub created_at: JsString,
}

/// Only the attach snapshot needs a copy of the pending dialogs.
pub struct PendingRpc {
    pub sender: oneshot::Sender<WorkerReply>,
    pub capture_dialogs: bool,
}

/// Capture the watermark when parsing the reply, before the next stdout line can advance it.
pub struct WorkerReply {
    pub frame: JsValue,
    pub sequence: u64,
    pub pending_dialogs: Vec<JsValue>,
}

/// Keep the pipe identity even if the same session ID restarts before dispatch.
pub struct WorkerRequest {
    pub(crate) source: SharedWorker,
    pub(crate) id: JsString,
    pub(crate) frame: Option<JsValue>,
}

pub struct Worker {
    pub child: Option<Arc<WorkerProcess>>,
    /// OS process id of the spawned worker; `None` when spawning failed.
    pub pid: Option<u32>,
    /// Kernel start-time identity captured at spawn, not reconstructed from a later PID.
    pub process_identity: Option<crate::core::runtime_process::ProcessIdentity>,
    /// Host identities of detached runners reported by this project worker when it bound its pipe.
    #[cfg(target_os = "linux")]
    pub project_runners: Vec<crate::core::runtime_process::ProcessIdentity>,
    pub stdin: Option<Arc<AsyncMutex<ChildStdin>>>,
    pub session_id: JsString,
    pub session_path: Option<JsString>,
    pub cwd: JsString,
    pub name: Option<JsString>,
    pub runtime_instance_id: JsString,
    /// Main agent dispatch state, independent of heartbeat health.
    pub turn: SessionTurn,
    pub sequence: u64,
    pub request_number: u64,
    /// Held for a whole unload attempt, so a repeated request joins it.
    pub unload: Arc<AsyncMutex<()>>,
    pub pending: IndexMap<JsString, PendingRpc>,
    pub clients: Vec<Arc<Mutex<Client>>>,
    pub direct_questions: IndexMap<JsString, DirectQuestion>,
    pub pending_dialogs: IndexMap<JsString, PendingDialog>,
    pub answered_direct_questions: IndexMap<JsString, AnsweredDirectQuestion>,
    pub stderr: JsString,
    /// Remote tool worker, excluded from ordinary session listings and restart ownership.
    pub tool_session: bool,
    /// The launcher owns this worker's private session state, not the hub database.
    pub project_worker: bool,
    #[cfg(target_os = "linux")]
    pub deployment: Option<super::server_deployments::Lease>,
    pub project_inbox: Option<tokio::sync::mpsc::Sender<()>>,
    pub request_queue: Option<WorkerRequestQueue>,
    pub project_model: Option<JsString>,
    pub project_goal_active: bool,
    /// This worker asked for its own release until a scheduled time.
    pub waits_for_schedule: bool,
    pub project_agents: IndexMap<JsString, JsValue>,
    /// Originating process, when the tool caller reports its identity.
    pub tool_owner: Option<ToolOwner>,
    /// In-memory digest of the issued grant used to admit this remote tool worker, if required.
    pub remote_tool_grant_hash: Option<String>,
    /// A spawn failure not yet reported. Node's stdin still accepts the first write, so the
    /// first command is answered by the exit response that carries `spawn <file> <code>`.
    pub spawn_error: bool,
    pub message_updates: MessageUpdateThrottle,
}

/// The `message_update` held back from server clients until its 100 ms interval ends.
#[derive(Default)]
pub struct MessageUpdateThrottle {
    pub(crate) pending: Option<JsValue>,
    pub(crate) last_forwarded: Option<tokio::time::Instant>,
}
