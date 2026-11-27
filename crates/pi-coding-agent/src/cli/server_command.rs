//! Server command state types mapped from `coding-agent/src/cli/server-command.ts`.

use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::cli::server_hub::HubClient;

pub type ClientSend = Arc<dyn Fn(JsValue) + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub struct DirectQuestion {
    pub dialog_id: JsString,
    pub tool_call_id: JsString,
    pub blocking: bool,
    pub created_at: JsString,
    pub questions: JsValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnsweredDirectQuestion {
    pub answers: JsObject,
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
    pub buffering: bool,
    pub events: Vec<BufferedEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subscription {
    Sessions,
    Questions,
    Machines,
}

pub struct Client {
    pub send: ClientSend,
    pub attachments: Mutex<IndexMap<JsString, Attachment>>,
    pub subscriptions: Mutex<IndexSet<Subscription>>,
    pub hub_client: Option<HubClient>,
}

/// One worker process and the server-owned question and attachment state associated with it.
pub type SharedWorker = Arc<AsyncMutex<Worker>>;
pub type ServerSessionSummary = JsObject;

pub struct WorkerProcess {
    terminate: Mutex<Option<oneshot::Sender<()>>>,
}

impl WorkerProcess {
    pub fn new(terminate: oneshot::Sender<()>) -> Self {
        Self {
            terminate: Mutex::new(Some(terminate)),
        }
    }

    pub fn kill(&self) -> bool {
        self.terminate
            .lock()
            .expect("worker termination lock")
            .take()
            .is_some_and(|terminate| terminate.send(()).is_ok())
    }
}

pub struct Worker {
    pub child: Option<Arc<WorkerProcess>>,
    pub stdin: Option<Arc<AsyncMutex<ChildStdin>>>,
    pub session_id: JsString,
    pub session_path: Option<JsString>,
    pub cwd: JsString,
    pub name: Option<JsString>,
    pub runtime_instance_id: JsString,
    pub sequence: u64,
    pub request_number: u64,
    pub pending: IndexMap<JsString, oneshot::Sender<JsValue>>,
    pub clients: Vec<Arc<Mutex<Client>>>,
    pub direct_questions: IndexMap<JsString, DirectQuestion>,
    pub answered_direct_questions: IndexMap<JsString, AnsweredDirectQuestion>,
    pub stderr: JsString,
}
