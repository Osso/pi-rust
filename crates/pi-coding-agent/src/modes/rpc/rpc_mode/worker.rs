//! The daemon replies on stdin independently of the command queue, including during startup.
use super::*;
use crate::core::extensions::types::{WORKER_REQUEST_CAP, WorkerTransport};
use tokio::sync::mpsc;

#[derive(Default)]
struct Routes {
    pending: HashMap<JsString, oneshot::Sender<JsValue>>,
    subscribers: HashMap<JsString, mpsc::UnboundedSender<JsValue>>,
}

/// Records the daemon's pipe binding as `<pid>:<computerUse>`. `restart_self` execs in place
/// (same PID, same stdio) and passes the environment on, so the new image binds the same pipe
/// again; a child process inherits the value but not the PID.
const WORKER_PIPE_ENV: &str = "PI_WORKER_PIPE";
const SERVER_WORKER_ENV: &str = "PI_SERVER_WORKER";

/// `pi server` started this process, in a directory that it checked.
pub(crate) fn is_server_worker() -> bool {
    pi_js_compat::process_env::get(SERVER_WORKER_ENV).as_deref() == Some("1")
}

pub(super) fn bind_daemon_pipe(state: &RpcState, computer_use: bool) -> Result<(), CallbackError> {
    crate::core::extensions::types::bind_worker_pipe(
        state.worker.clone(),
        state.worker.project_rpc().is_some(),
        computer_use,
    )?;
    pi_js_compat::process_env::set(WORKER_PIPE_ENV, &format!("{}:{computer_use}", std::process::id()));
    Ok(())
}

pub(super) fn read_project_runner_report(session_id: &JsString) -> Option<JsValue> {
    if !crate::config::is_project_worker() {
        return None;
    }
    use crate::cli::server_worker::{control_db_path, project_runners::read_local_report};
    let report = control_db_path().and_then(|db| read_local_report(&db, session_id));
    match report {
        Ok(data) => data,
        Err(error) => {
            eprintln!(
                "pi worker: read detached runners for {}: {error}",
                session_id.to_utf8_lossy()
            );
            None
        }
    }
}

/// Bind the daemon transport. A newly launched worker gets its startup schedule with the bind command.
pub(super) fn bind_startup_daemon_pipe(state: &RpcState) -> Result<bool, CallbackError> {
    let binding = pi_js_compat::process_env::get(WORKER_PIPE_ENV);
    if let Some((pid, computer_use)) = binding.as_deref().and_then(|binding| binding.split_once(':'))
        && pid == std::process::id().to_string()
    {
        bind_daemon_pipe(state, computer_use == "true")?;
        return Ok(false);
    }
    let await_daemon_bind = is_server_worker() || crate::config::is_project_worker();
    if await_daemon_bind {
        bind_daemon_pipe(state, false)?;
    }
    Ok(await_daemon_bind)
}

pub(super) struct WorkerBroker {
    routes: Mutex<Option<Routes>>,
    emit: Box<dyn Fn(&JsValue) + Send + Sync>,
}

impl WorkerBroker {
    pub(super) fn new(emit: impl Fn(&JsValue) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            routes: Mutex::new(Some(Routes::default())),
            emit: Box::new(emit),
        })
    }

    pub(super) fn project_rpc(self: &Arc<Self>) -> Option<WorkerRpc> {
        #[cfg(target_os = "linux")]
        if crate::config::is_project_worker() {
            return Some(self.clone());
        }
        None
    }

    pub(super) fn close(&self) {
        lock(&self.routes).take();
    }

    pub(super) fn intercept(&self, value: &JsValue) -> bool {
        let Some(kind) = value.get("type").and_then(JsValue::as_string) else {
            return false;
        };
        if kind == "worker_response" {
            if let Some(id) = value["id"].as_string()
                && let Some(sender) = lock(&self.routes).as_mut().and_then(|r| r.pending.remove(id))
            {
                let _ = sender.send(value.clone());
            }
        } else if kind == "worker_event" {
            if let Some(channel) = value["channel"].as_string()
                && let Some(routes) = lock(&self.routes).as_mut()
            {
                // The daemon closed the channel (its hub link ended): end the subscriber's stream.
                if value["closed"].as_bool() == Some(true) {
                    routes.subscribers.remove(channel);
                } else if let Some(sender) = routes.subscribers.get(channel) {
                    let _ = sender.send(value["frame"].clone());
                }
            }
        } else {
            return false;
        }
        true
    }
}

impl WorkerTransport for WorkerBroker {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        Box::pin(async move {
            let id = JsString::from(random_uuid().map_err(|e| JsString::from(e.to_string()))?);
            let frame =
                pi_js_compat::js_json!({"type":"worker_request","id":id.clone(),"method":method,"payload":payload});
            let line = serialize_json_line(&frame).map_err(|e| JsString::from(e.to_string()))?;
            if line.len() > WORKER_REQUEST_CAP {
                return Err("Worker request exceeds 1 MiB".into());
            }
            let (sender, receiver) = oneshot::channel();
            lock(&self.routes)
                .as_mut()
                .ok_or("Worker stdin closed")?
                .pending
                .insert(id, sender);
            (self.emit)(&frame);
            let response = receiver.await.map_err(|_| JsString::from("Worker stdin closed"))?;
            if response["success"].as_bool() == Some(true) {
                return Ok(response["data"].clone());
            }
            Err(response["error"]
                .as_string()
                .cloned()
                .unwrap_or_else(|| "Worker request failed".into()))
        })
    }

    fn subscribe(&self, channel: JsString) -> mpsc::UnboundedReceiver<JsValue> {
        let (sender, receiver) = mpsc::unbounded_channel();
        if let Some(routes) = lock(&self.routes).as_mut() {
            routes.subscribers.insert(channel, sender);
        }
        receiver
    }

    fn unregister(&self, channel: &JsString) {
        if let Some(routes) = lock(&self.routes).as_mut() {
            routes.subscribers.remove(channel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Arc<WorkerBroker>, input::StartupInput, mpsc::UnboundedReceiver<JsValue>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let broker = WorkerBroker::new(move |frame| tx.send(frame.clone()).unwrap());
        let (commands, _) = mpsc::unbounded_channel();
        let input = input::StartupInput::new(DialogBroker::default(), Some(broker.clone()), commands);
        (broker, input, rx)
    }

    #[tokio::test]
    async fn worker_rpc_correlates_out_of_order_replies_and_channel_events() {
        let (broker, input, mut requests) = fixture();
        let mut events = broker.subscribe("hub".into());
        let mut first = broker.request("mailbox_list", JsValue::Null);
        let mut second = broker.request("mailbox_send", JsValue::Null);
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        let a = requests.try_recv().unwrap();
        let b = requests.try_recv().unwrap();
        assert_ne!(a["id"], b["id"]);
        assert_eq!(a["type"], JsValue::String("worker_request".into()));
        let failure = pi_js_compat::js_json!({"type":"worker_response","id":b["id"],"success":false,"error":"refused"});
        input.receive_line(js_json::stringify_lossless(&failure)).unwrap();
        assert_eq!(second.await.unwrap_err(), "refused");
        input.start().unwrap();
        input
            .receive_line(r#"{"type":"worker_event","channel":"hub","frame":42}"#.into())
            .unwrap();
        assert_eq!(events.try_recv().unwrap(), JsValue::Number(42.0));
        broker.unregister(&"hub".into());
        assert!(events.is_closed());
        let success = pi_js_compat::js_json!({"type":"worker_response","id":a["id"],"success":true,"data":[]});
        input.receive_line(js_json::stringify_lossless(&success)).unwrap();
        assert_eq!(first.await.unwrap(), JsValue::Array(vec![]));
    }

    #[tokio::test]
    async fn worker_rpc_eof_cancels_pending_and_closes_channels() {
        let (broker, input, mut requests) = fixture();
        let events = broker.subscribe("test".into());
        let mut request = broker.request("mailbox_list", JsValue::Null);
        assert!(futures_util::poll!(&mut request).is_pending());
        requests.try_recv().unwrap();
        input.end();
        assert!(events.is_closed());
        assert_eq!(request.await.unwrap_err(), "Worker stdin closed");
        assert!(broker.request("mailbox_list", JsValue::Null).await.is_err());
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn worker_rpc_rejects_oversize_frames_before_output() {
        let (broker, _input, mut requests) = fixture();
        let body = JsValue::String("x".repeat(1024 * 1024).into());
        assert_eq!(
            broker.request("mailbox_send", body).await.unwrap_err(),
            "Worker request exceeds 1 MiB"
        );
        assert!(requests.try_recv().is_err());
    }
}
