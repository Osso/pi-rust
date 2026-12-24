//! The helper grants a 90-second lease for one worker scope, never a session tree. A scope can outlive
//! its worker across a daemon restart, so each session's leased scopes are saved in the control DB.
use super::*;
use crate::cli::server_command_handlers::find_worker;
use crate::cli::server_local_network::{live_scope_units, run_helper, scope_unit_for_process_tree};
use crate::cli::server_stall_log::watch_polls;

fn control_db() -> Result<JsString, JsString> {
    control_db_path().map_err(|error| error.message().clone())
}

pub(super) async fn change(
    state: &ServerState,
    target: &Target,
    permission: ReleasePermission,
    enabled: bool,
) -> Result<(), JsString> {
    let db = control_db()?;
    let worker = find_worker(state, &target.id);
    if let Some(worker) = &worker
        && Target::from_worker(&worker.lock().expect("worker lock")).as_ref() != Some(target)
    {
        return Err("Deployment target changed during lookup".into());
    }
    if !target.managed {
        return target.save(&db, permission, enabled).await;
    }
    if !enabled {
        target.save(&db, permission, false).await?;
        if target.eligible() && target.read_endpoint_required(&db)? {
            return Ok(());
        }
        return revoke(worker.as_ref(), Some(target)).await;
    }
    // An unloaded session has no worker scope. Its next registration applies the choice.
    let Some(worker) = worker.filter(|worker| !has_live_lease(worker)) else {
        return target.save(&db, permission, true).await;
    };
    grant(&worker, target).await?;
    if let Err(error) = target.save(&db, permission, true).await {
        revoke_and_log(&worker, target).await;
        return Err(error);
    }
    Ok(())
}

async fn forget_scope(db: &JsString, scope: &str) -> Result<(), JsString> {
    write_when_unlocked(db, || forget_release_scope(db, scope))
        .await
        .map_err(|error| error.message().clone())
}

fn worker_scope(worker: &SharedWorker) -> Option<String> {
    let pid = worker.lock().expect("worker lock").pid;
    pid.and_then(scope_unit_for_process_tree)
}

async fn grant(worker: &SharedWorker, target: &Target) -> Result<(), JsString> {
    let scope = worker_scope(worker).ok_or_else(|| JsString::from("No live deployment scope"))?;
    if let Err(error) = lease_worker_scope(worker, target, &scope).await {
        revoke_and_log(worker, target).await;
        return Err(error);
    }
    renew_surviving_scopes(target, &scope).await
}

async fn lease_worker_scope(worker: &SharedWorker, target: &Target, scope: &str) -> Result<(), JsString> {
    let lease = Lease::new(scope.to_owned());
    run_helper(scope, ["deploy-on"]).await?;
    worker.lock().expect("worker lock").deployment = Some(lease);
    let db = control_db()?;
    write_when_unlocked(&db, || save_release_scope(&db, scope, &target.path, &target.id))
        .await
        .map_err(|error| error.message().clone())
}

/// Gets the lease that `worker` still needs for a saved choice.
pub(super) async fn obtain(worker: &SharedWorker, target: &Target, db: &JsString) -> Result<(), JsString> {
    let lease = async {
        let _guard = CHANGES.lock().await;
        if has_live_lease(worker) || !target.read_endpoint_required(db)? {
            return Ok(());
        }
        let scope = worker_scope(worker).ok_or_else(|| JsString::from("No live deployment scope"))?;
        lease_worker_scope(worker, target, &scope).await
    };
    tokio::time::timeout(LEASE_WAIT, lease)
        .await
        .unwrap_or_else(|_| Err(format!("not ready within {} seconds", LEASE_WAIT.as_secs()).into()))
}

/// Renews the session's scopes from before a daemon restart, whose jobs still run, and forgets empty ones.
async fn renew_surviving_scopes(target: &Target, current: &str) -> Result<(), JsString> {
    let db = control_db()?;
    let mut saved = target.saved_scopes(&db)?;
    saved.retain(|scope| scope != current);
    if saved.is_empty() {
        return Ok(());
    }
    let live = live_scope_units().map_err(|error| JsString::from(error.to_string()))?;
    for scope in saved {
        if live.contains(&scope) {
            run_helper(&scope, ["deploy-on"]).await?;
        } else {
            forget_scope(&db, &scope).await?;
        }
    }
    Ok(())
}

/// Ends the lease of the worker's scope and of every saved scope of the session.
async fn revoke(worker: Option<&SharedWorker>, target: Option<&Target>) -> Result<(), JsString> {
    let db = control_db()?;
    let lease = worker.and_then(|worker| worker.lock().expect("worker lock").deployment.take());
    let mut scopes = target.map_or_else(|| Ok(Vec::new()), |target| target.saved_scopes(&db))?;
    if let Some(lease) = lease.filter(|lease| !scopes.contains(&lease.scope)) {
        scopes.push(lease.scope);
    }
    let mut result = Ok(());
    for scope in scopes {
        // A scope that is no longer saved is not renewed, so its lease ends even if the helper fails.
        let forgotten = forget_scope(&db, &scope).await;
        result = result.and(forgotten).and(run_helper(&scope, ["deploy-off"]).await);
    }
    result
}

async fn revoke_and_log(worker: &SharedWorker, target: &Target) {
    if let Err(error) = revoke(Some(worker), Some(target)).await {
        eprintln!("pi server: deployment revoke: {}", error.to_utf8_lossy());
    }
}

/// Ends the leases of a worker that exits. After `shutdown` the worker has no lease to end.
pub(in crate::cli) async fn release(worker: &SharedWorker) {
    let _guard = CHANGES.lock().await;
    let target = {
        let worker = worker.lock().expect("worker lock");
        worker.deployment.as_ref().and_then(|_| Target::from_worker(&worker))
    };
    if let Some(target) = target {
        revoke_and_log(worker, &target).await;
    }
}

async fn reconcile(state: &ServerState, id: &JsString, worker: &SharedWorker) -> Result<(), JsString> {
    if !find_worker(state, id).is_some_and(|current| Arc::ptr_eq(&current, worker)) {
        return Ok(());
    }
    let target = Target::from_worker(&worker.lock().expect("worker lock")).filter(|target| target.id == *id);
    let db = control_db()?;
    if let Some(target) = &target
        && target.eligible()
        && target.read_endpoint_required(&db)?
    {
        return grant(worker, target).await;
    }
    // Scope names repeat after a reboot. A session without access must not keep another one's record.
    if let Some(scope) = worker_scope(worker) {
        forget_scope(&db, &scope).await?;
    }
    revoke(Some(worker), target.as_ref()).await
}

pub(in crate::cli) async fn register(state: &ServerState, id: &JsString, worker: &SharedWorker) {
    let _turn = BACKGROUND.lock().await;
    let _guard = CHANGES.lock().await;
    if let Err(error) = reconcile(state, id, worker).await {
        eprintln!(
            "pi server: deployment lease for {}: {}",
            id.to_utf8_lossy(),
            error.to_utf8_lossy()
        );
    }
}

pub(in crate::cli) fn launch(state: &Arc<ServerState>) -> tokio::task::JoinHandle<()> {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        // A cycle takes one helper call per scope. That time counts toward the period, so a lease does
        // not expire while the other scopes are renewed.
        let period = Duration::from_secs(30);
        let mut cycles = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        cycles.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            cycles.tick().await;
            let workers = state.workers.lock().expect("worker map").clone();
            for (id, worker) in workers {
                if worker.lock().expect("worker lock").project_worker {
                    watch_polls("deployment lease timer", register(&state, &id, &worker)).await;
                }
            }
        }
    })
}

/// Leaves the leases to expire: jobs in the worker scopes outlive a daemon restart, and the next
/// daemon renews the saved scopes.
pub(in crate::cli) async fn shutdown(state: &ServerState) {
    let _guard = CHANGES.lock().await;
    let workers = state.workers.lock().expect("worker map").clone();
    for worker in workers.values() {
        worker.lock().expect("worker lock").deployment = None;
    }
}
