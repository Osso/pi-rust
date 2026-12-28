//! The daemon's background tasks: started beside the accept loop, stopped in order at shutdown.

use super::*;
use crate::cli::server_stall_log::watch_polls;

/// The daemon's state before its socket is bound, with what its background tasks start from.
pub(super) struct PreparedDaemon {
    pub(super) state: Arc<ServerState>,
    pub(super) clients: ServerClients,
    pub(super) host_id: JsString,
    pub(super) settings: ServerSettings,
    pub(super) crashed_receiver: mpsc::UnboundedReceiver<RestartRequest>,
    pub(super) push_task: Option<JoinHandle<()>>,
}

pub(super) fn prepare_daemon(
    mut settings: ServerSettings,
    host_id: JsString,
    default_worker_executable: PathBuf,
) -> Result<PreparedDaemon, JsString> {
    let clients: ServerClients = Arc::new(Mutex::new(Vec::new()));
    let (crashed_sender, crashed_receiver) = tokio::sync::mpsc::unbounded_channel();
    let (push, push_queue) = settings.push.take().map(open_push_queue).unzip();
    let state = initialize_server_state(
        &settings,
        &host_id,
        &clients,
        default_worker_executable,
        crashed_sender,
        push,
    )?;
    let push_task = push_queue.map(|queue| tokio::spawn(run_push_sender(queue, Arc::clone(&state))));
    Ok(PreparedDaemon {
        state,
        clients,
        host_id,
        settings,
        crashed_receiver,
        push_task,
    })
}

impl PreparedDaemon {
    /// Starts every background task beside the accept loop; the sender signals their shutdown.
    pub(super) async fn start_tasks(
        self,
        #[cfg(unix)] bind_worker: &Path,
        device_socket: Option<TcpListener>,
    ) -> Result<(watch::Sender<bool>, DaemonTasks), JsString> {
        #[cfg(target_os = "linux")]
        crate::core::session_grants::install_server_grant_revoker(crate::cli::server_session_grants::revoke_root);
        #[cfg(target_os = "linux")]
        let attestation = crate::cli::server_attest::launch(Arc::clone(&self.state), &self.host_id);
        #[cfg(target_os = "linux")]
        crate::cli::server_approve::launch(&self.state);
        let (shutdown_sender, shutdown_receiver) = watch::channel(false);
        #[cfg(target_os = "linux")]
        crate::cli::server_local_network::ordinary::refresh(&self.state).await?;
        let sessions = SessionTasks::start(
            &self.state,
            &self.host_id,
            shutdown_receiver,
            self.crashed_receiver,
            self.push_task,
        );
        let spoke_link = launch_configured_spoke(&self.settings, &self.host_id, &self.state, &self.clients)?;
        #[cfg(unix)]
        let federation = launch_configured_federation(
            self.settings.federation,
            self.host_id,
            bind_worker,
            shutdown_sender.subscribe(),
        )
        .await;
        let devices = launch_device_listener(device_socket, &self.state, &self.clients, &shutdown_sender);
        let links = LinkTasks {
            #[cfg(target_os = "linux")]
            attestation,
            devices,
            #[cfg(unix)]
            federation,
            spoke_link,
        };
        Ok((shutdown_sender, DaemonTasks { links, sessions }))
    }
}

pub(super) struct DaemonTasks {
    pub(super) links: LinkTasks,
    pub(super) sessions: SessionTasks,
}

impl DaemonTasks {
    pub(super) async fn stop(self) {
        name_slow_stop("links to other hosts and devices", self.links.stop()).await;
        name_slow_stop("session timers and restore", self.sessions.stop()).await;
    }
}

/// Listeners and links to other processes and machines.
pub(super) struct LinkTasks {
    #[cfg(target_os = "linux")]
    pub(super) attestation: Option<JoinHandle<()>>,
    pub(super) devices: Option<JoinHandle<()>>,
    #[cfg(unix)]
    pub(super) federation: Option<JoinHandle<()>>,
    pub(super) spoke_link: Option<SpokeLinkTask>,
}

impl LinkTasks {
    async fn stop(self) {
        #[cfg(target_os = "linux")]
        if let Some(task) = self.attestation {
            task.abort();
            let _ = task.await;
        }
        if let Some(task) = self.devices {
            let _ = task.await;
        }
        #[cfg(unix)]
        if let Some(task) = self.federation {
            let _ = task.await;
        }
        if let Some((stop, task)) = self.spoke_link {
            let _ = stop.send(true);
            let _ = task.await;
        }
    }
}

/// Timers, session restore, and crash restarts.
pub(super) struct SessionTasks {
    pub(super) update: JoinHandle<()>,
    pub(super) push: Option<JoinHandle<()>>,
    pub(super) owner: JoinHandle<()>,
    pub(super) load: JoinHandle<()>,
    idle: JoinHandle<()>,
    #[cfg(target_os = "linux")]
    network: Option<JoinHandle<()>>,
    #[cfg(target_os = "linux")]
    deployments: JoinHandle<()>,
    pub(super) restore: JoinHandle<()>,
    pub(super) crash_restart: JoinHandle<()>,
}

impl SessionTasks {
    fn start(
        state: &Arc<ServerState>,
        host_id: &JsString,
        shutdown: watch::Receiver<bool>,
        crashed_receiver: mpsc::UnboundedReceiver<RestartRequest>,
        push: Option<JoinHandle<()>>,
    ) -> Self {
        let update = tokio::spawn(update_timer(Arc::clone(state)));
        let owner = tokio::spawn(watch_polls(
            "tool owner timer",
            tool_owner_timer(Arc::clone(state), host_id.clone(), shutdown.clone()),
        ));
        let load = tokio::spawn(load_timer(Arc::clone(state)));
        let idle = tokio::spawn(super::idle_unload::idle_unload_timer(
            Arc::clone(state),
            shutdown.clone(),
        ));
        // Before any client is served: an attach to a session still waiting for its restore waits for it.
        state.restoring.mark_recorded();
        let restore = tokio::spawn(watch_polls(
            "session restore",
            reopen_server_sessions(Arc::clone(state), shutdown),
        ));
        let crash_restart = tokio::spawn(restart_crashed_sessions(Arc::clone(state), crashed_receiver));
        Self {
            update,
            push,
            owner,
            load,
            idle,
            #[cfg(target_os = "linux")]
            network: crate::cli::server_local_network::ordinary::launch(state),
            #[cfg(target_os = "linux")]
            deployments: crate::cli::server_deployments::launch(state),
            restore,
            crash_restart,
        }
    }

    async fn stop(self) {
        self.update.abort();
        if let Some(task) = self.push {
            task.abort();
        }
        let _ = self.owner.await;
        self.load.abort();
        self.idle.abort();
        let _ = self.idle.await;
        #[cfg(target_os = "linux")]
        if let Some(network) = self.network {
            network.abort();
        }
        #[cfg(target_os = "linux")]
        self.deployments.abort();
        self.restore.abort();
        let _ = self.restore.await;
        // Stop restarting first, so the workers terminated below are not taken for crashes.
        self.crash_restart.abort();
        let _ = self.crash_restart.await;
    }
}
