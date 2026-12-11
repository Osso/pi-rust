//! Stops tool sessions whose remote owner process is gone.

use super::*;

pub(super) const OWNER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
pub(super) async fn tool_owner_timer(
    state: Arc<ServerState>,
    host_id: JsString,
    hub_host: Option<JsString>,
    hub_command: Option<Vec<JsString>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(UPDATE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut connection = None;
    let mut stops = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => break,
            Some(_) = stops.join_next() => continue,
            _ = interval.tick() => {}
        }
        let owners = snapshot_tool_owners(&state);
        let (local, remote): (Vec<_>, Vec<_>) = owners.into_iter().partition(|(_, owner)| owner.host_id == host_id);
        let mut dead_workers: Vec<_> = local
            .into_iter()
            .filter(|(_, owner)| read_process_identity_liveness(&owner.process) == Some(false))
            .map(|(worker, _)| worker)
            .collect();
        dead_workers
            .extend(find_dead_remote_owners(&mut connection, hub_host.as_ref(), hub_command.as_ref(), remote).await);
        for worker in dead_workers {
            spawn_tool_owner_stop(&mut stops, &state, worker);
        }
    }
    close_owner_probe_connection(&mut connection);
    // end_worker removes its worker from the map before waiting for its process to exit.
    while stops.join_next().await.is_some() {}
}

/// Probes relayed owners through the hub; an unreachable hub or host reports no deaths.
pub(super) async fn find_dead_remote_owners(
    connection: &mut Option<HubConnection>,
    hub_host: Option<&JsString>,
    hub_command: Option<&Vec<JsString>>,
    remote: Vec<(SharedWorker, ToolOwner)>,
) -> Vec<SharedWorker> {
    if remote.is_empty() {
        close_owner_probe_connection(connection);
        return Vec::new();
    }
    let Some(hub_host) = hub_host.filter(|host| !host.is_empty()) else {
        return Vec::new();
    };
    let Some(hub) = open_owner_probe_connection(connection, hub_host, hub_command).await else {
        return Vec::new();
    };
    let (dead_workers, timed_out) = probe_remote_tool_owners(hub, remote).await;
    if timed_out {
        close_owner_probe_connection(connection);
    }
    dead_workers
}

pub(super) fn snapshot_tool_owners(state: &ServerState) -> Vec<(SharedWorker, ToolOwner)> {
    let workers = state.workers.lock().expect("server worker map lock");
    workers
        .values()
        .filter_map(|worker| {
            let guard = worker.lock().expect("worker state lock");
            guard.tool_owner.clone().map(|owner| (Arc::clone(worker), owner))
        })
        .collect()
}

pub(super) fn spawn_tool_owner_stop(stops: &mut JoinSet<()>, state: &Arc<ServerState>, worker: SharedWorker) {
    let state = Arc::clone(state);
    stops.spawn(async move {
        if let Err(error) = end_worker(&worker, &state).await {
            eprintln!("pi server: stopping orphaned tool worker: {}", encode_node_utf8(&error));
        }
    });
}

pub(super) fn close_owner_probe_connection(connection: &mut Option<HubConnection>) {
    if let Some(hub) = connection.take() {
        hub.close();
    }
}

pub(super) async fn open_owner_probe_connection<'a>(
    connection: &'a mut Option<HubConnection>,
    host: &JsString,
    command: Option<&Vec<JsString>>,
) -> Option<&'a HubConnection> {
    if connection.as_ref().is_none_or(HubConnection::is_closed) {
        close_owner_probe_connection(connection);
        *connection = tokio::time::timeout(
            OWNER_PROBE_TIMEOUT,
            HubConnection::open_configured(host.clone(), command.cloned()),
        )
        .await
        .ok()
        .and_then(Result::ok);
    }
    connection.as_ref()
}

pub(super) async fn probe_remote_tool_owners(
    hub: &HubConnection,
    owners: Vec<(SharedWorker, ToolOwner)>,
) -> (Vec<SharedWorker>, bool) {
    let probes = owners.into_iter().map(|(worker, owner)| {
        tokio::time::timeout(OWNER_PROBE_TIMEOUT, async move {
            let fields = pi_js_compat::js_json!({"version":PROTOCOL_VERSION,"hostId":owner.host_id,"toolOwner":owner});
            let reply = hub.request("hello", fields).await.ok()?;
            (reply.get("toolOwnerAlive") == Some(&JsValue::Bool(false))).then_some(worker)
        })
    });
    let replies = futures_util::future::join_all(probes).await;
    let timed_out = replies.iter().any(Result::is_err);
    let dead_workers = replies.into_iter().flatten().flatten().collect();
    (dead_workers, timed_out)
}
