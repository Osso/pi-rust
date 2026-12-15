//! Renew short-lived grants for ordinary workers and any surviving detached runners.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::JsString;
use tokio::task::JoinHandle;

use super::{ServerState, SessionCapability, is_process_identity_alive, read_cgroup, read_server_runner_identities};
use crate::cli::server_attest::origin_local_network;
use crate::core::session_control_db::{read_session_capability, read_session_identity};

// The helper atomically replaces this daemon UID's complete set. Serialize snapshot through
// commit so a late renewal cannot undo a toggle. Clear any surviving leases on the first pass.
static MAY_HAVE_GRANTS: tokio::sync::Mutex<bool> = tokio::sync::Mutex::const_new(true);
const RENEW_INTERVAL: Duration = Duration::from_secs(3);

pub(crate) fn enabled() -> bool {
    std::env::var_os("PI_WORKER_NETWORK").as_deref() == Some(std::ffi::OsStr::new("1"))
}

pub(crate) fn launch(state: &Arc<ServerState>) -> Option<JoinHandle<()>> {
    if !enabled() {
        return None;
    }
    let state = Arc::clone(state);
    Some(tokio::spawn(async move {
        let mut timer = tokio::time::interval(RENEW_INTERVAL);
        loop {
            timer.tick().await;
            refresh_and_log(&state).await;
        }
    }))
}

pub(crate) async fn refresh_and_log(state: &ServerState) {
    if let Err(error) = refresh(state).await {
        eprintln!("pi server: worker network: {}", error.to_utf8_lossy());
    }
}

pub(crate) async fn refresh(state: &ServerState) -> Result<(), JsString> {
    if !enabled() {
        return Ok(());
    }
    let mut may_have_grants = MAY_HAVE_GRANTS.lock().await;
    let db = crate::cli::server_worker::control_db_path().map_err(|error| error.message().clone())?;
    let mut grants = Grants::default();
    for (unit, session) in live_scopes(state, &db)? {
        grants.add_session(&db, unit, &session)?;
    }
    grants.query_origins(state).await;
    if *may_have_grants || !grants.allowed.is_empty() {
        *may_have_grants = true;
        super::run_helper("--workers", &grants.allowed).await?;
        *may_have_grants = !grants.allowed.is_empty();
    }
    Ok(())
}

fn live_scopes(state: &ServerState, db: &JsString) -> Result<BTreeMap<String, JsString>, JsString> {
    let mut processes = read_server_runner_identities(db).map_err(|error| error.message().clone())?;
    {
        let workers = state.workers.lock().expect("server worker map lock");
        for worker in workers.values() {
            let worker = worker.lock().expect("worker state lock");
            if !worker.project_worker
                && worker.session_path.is_some()
                && let Some(identity) = &worker.process_identity
            {
                processes.push((identity.clone(), worker.session_id.clone()));
            }
        }
    }
    Ok(processes
        .into_iter()
        .filter_map(|(process, session)| {
            let cgroup = read_cgroup(process.pid)?;
            let (_, name) = cgroup.trim().split_once("/piworker.slice/")?;
            let unit = name.split('/').next()?;
            if !unit.starts_with("pi-worker-") || !unit.ends_with(".scope") || !is_process_identity_alive(&process) {
                return None;
            }
            Some((unit.to_owned(), session))
        })
        .collect())
}

#[derive(Default)]
struct Grants {
    allowed: BTreeSet<String>,
    foreign: BTreeMap<String, Vec<String>>,
}

impl Grants {
    fn add_session(&mut self, db: &JsString, unit: String, id: &JsString) -> Result<(), JsString> {
        let Some(session) = read_session_identity(db, id).map_err(|error| error.message().clone())? else {
            return Ok(());
        };
        if session.state != "active" {
            return Ok(());
        }
        let Some((host, root)) = session.root_ref.split_once('/') else {
            return Ok(());
        };
        if host != server_host_id().to_utf8_lossy() {
            self.foreign.entry(session.root_ref).or_default().push(unit);
            return Ok(());
        }
        let flag = SessionCapability::LocalNetwork;
        let local = read_session_capability(db, flag, session.session_path).map_err(|error| error.message().clone())?;
        // A tool call can return to its root host via a foreign child, without a local parent path.
        if local || (root != session.session_id && root_enabled(db, root)?) {
            self.allowed.insert(unit);
        }
        Ok(())
    }

    async fn query_origins(&mut self, state: &ServerState) {
        let Some(hub) = state.hub_request.lock().expect("hub request lock").clone() else {
            return;
        };
        let host = server_host_id().to_utf8_lossy();
        let (hub, host) = (&hub, host.as_str());
        let queries = self.foreign.iter().map(|(root, units)| async move {
            let (owner, id) = root.split_once('/').expect("validated root");
            origin_local_network(hub, host, owner, id).await.then_some(units)
        });
        let answers = futures_util::future::join_all(queries).await;
        self.allowed.extend(answers.into_iter().flatten().flatten().cloned());
    }
}

fn root_enabled(db: &JsString, id: &str) -> Result<bool, JsString> {
    let Some(root) = read_session_identity(db, &id.into()).map_err(|error| error.message().clone())? else {
        return Ok(false);
    };
    read_session_capability(db, SessionCapability::LocalNetwork, root.session_path)
        .map_err(|error| error.message().clone())
}
