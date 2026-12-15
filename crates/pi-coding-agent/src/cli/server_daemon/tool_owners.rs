//! Stops tool sessions whose remote owner process is gone.

use super::*;

pub(super) const OWNER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn tool_owner_timer(state: Arc<ServerState>, host_id: JsString, mut shutdown: watch::Receiver<bool>) {
    let mut interval = tokio::time::interval(UPDATE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
        dead_workers.extend(find_dead_remote_owners(&state, remote).await);
        for worker in dead_workers {
            spawn_tool_owner_stop(&mut stops, &state, worker);
        }
    }
    // end_worker removes its worker from the map before waiting for its process to exit.
    while stops.join_next().await.is_some() {}
}

/// Probes relayed owners through the daemon's hub request path (the spoke link, or the hub itself);
/// an unlinked daemon, an unreachable host or a timeout reports no deaths.
pub(super) async fn find_dead_remote_owners(
    state: &ServerState,
    remote: Vec<(SharedWorker, ToolOwner)>,
) -> Vec<SharedWorker> {
    if remote.is_empty() {
        return Vec::new();
    }
    let Some(hub) = state.hub_request.lock().expect("hub request lock").clone() else {
        return Vec::new();
    };
    let probes = remote.into_iter().map(|(worker, owner)| {
        let hub = hub.clone();
        async move {
            let frame = pi_js_compat::js_json!({"type":"hello","version":PROTOCOL_VERSION,"hostId":owner.host_id,"toolOwner":owner});
            let frame = frame.as_object()?.clone();
            let reply = tokio::time::timeout(OWNER_PROBE_TIMEOUT, hub.request(frame)).await.ok()?;
            let owner_exited = reply.get("success") == Some(&JsValue::Bool(true))
                && reply.get("data").and_then(|data| data.get("toolOwnerAlive")) == Some(&JsValue::Bool(false));
            owner_exited.then_some(worker)
        }
    });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect()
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
