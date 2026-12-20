//! The helper grants a 90-second lease for one live worker scope, never a session tree.
use super::*;
use crate::cli::server_command_handlers::find_worker;
use crate::cli::server_local_network::{run_helper, scope_unit_for_process_tree};

pub(super) async fn change(
    state: &ServerState,
    target: &Target,
    permission: ReleasePermission,
    enabled: bool,
) -> Result<(), JsString> {
    let db = control_db_path().map_err(|e| e.message().clone())?;
    let Some(worker) = find_worker(state, &target.id) else {
        // An unloaded session has no scope. Its next registration applies the choice.
        return target.save(&db, permission, enabled);
    };
    if Target::from_worker(&worker.lock().expect("worker lock")).as_ref() != Some(target) {
        return Err("Deployment target changed during lookup".into());
    }
    if !enabled {
        target.save(&db, permission, false)?;
        if target.eligible() && target.read_endpoint_required(&db)? {
            return Ok(());
        }
        return revoke(&worker).await;
    }
    if has_live_lease(&worker) {
        return target.save(&db, permission, true);
    }
    grant(&worker).await?;
    if let Err(error) = target.save(&db, permission, true) {
        revoke_and_log(&worker).await;
        return Err(error);
    }
    Ok(())
}

async fn grant(worker: &SharedWorker) -> Result<(), JsString> {
    let pid = worker.lock().expect("worker lock").pid;
    let scope = pid
        .and_then(scope_unit_for_process_tree)
        .ok_or_else(|| JsString::from("No live deployment scope"))?;
    let lease = Lease::new(scope);
    if let Err(error) = run_helper(&lease.scope, ["deploy-on"]).await {
        revoke_and_log(worker).await;
        return Err(error);
    }
    worker.lock().expect("worker lock").deployment = Some(lease);
    Ok(())
}

async fn revoke(worker: &SharedWorker) -> Result<(), JsString> {
    let lease = worker.lock().expect("worker lock").deployment.take();
    if let Some(lease) = lease {
        run_helper(&lease.scope, ["deploy-off"]).await?;
    }
    Ok(())
}

async fn revoke_and_log(worker: &SharedWorker) {
    if let Err(error) = revoke(worker).await {
        eprintln!("pi server: deployment revoke: {}", error.to_utf8_lossy());
    }
}

pub(in crate::cli) async fn release(worker: &SharedWorker) {
    let _guard = CHANGES.lock().await;
    revoke_and_log(worker).await;
}

async fn reconcile(state: &ServerState, id: &JsString, worker: &SharedWorker) -> Result<(), JsString> {
    if !find_worker(state, id).is_some_and(|current| Arc::ptr_eq(&current, worker)) {
        return Ok(());
    }
    let target = Target::from_worker(&worker.lock().expect("worker lock"));
    let Some(target) = target.filter(|target| target.id == *id && target.eligible()) else {
        return revoke(worker).await;
    };
    let db = control_db_path().map_err(|e| e.message().clone())?;
    if target.read_endpoint_required(&db)? {
        grant(worker).await
    } else {
        revoke(worker).await
    }
}

pub(in crate::cli) async fn register(state: &ServerState, id: &JsString, worker: &SharedWorker) {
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
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let workers = state.workers.lock().expect("worker map").clone();
            for (id, worker) in workers {
                if worker.lock().expect("worker lock").project_worker {
                    register(&state, &id, &worker).await;
                }
            }
        }
    })
}

pub(in crate::cli) async fn shutdown(state: &ServerState) {
    let _guard = CHANGES.lock().await;
    let workers = state.workers.lock().expect("worker map").clone();
    for worker in workers.values() {
        revoke_and_log(worker).await;
    }
}
