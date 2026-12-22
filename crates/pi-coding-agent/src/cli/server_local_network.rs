//! Apply the local network flag to project and ordinary worker scopes through the root helper.

pub(super) mod ordinary;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use tokio::process::Command;

use crate::cli::server_command::ServerState;
use crate::core::runtime_process::is_process_identity_alive;
use crate::core::session_control_db::{
    SessionCapability, list_descendant_session_paths, list_session_capability, read_server_runner_identities,
    read_session_metadata,
};

const HELPER_COMMAND: &str = "PI_PROJECT_NETWORK_COMMAND";
const DEFAULT_HELPER: &str = "sudo -n /usr/local/libexec/pi-project-network";

/// The scope units of every live managed worker and detached runner in the session tree.
pub(crate) fn session_tree_scopes(
    state: &ServerState,
    db: &JsString,
    main_path: &JsString,
) -> Result<BTreeSet<String>, JsString> {
    let mut paths = vec![main_path.clone()];
    paths
        .extend(list_descendant_session_paths(db.clone(), main_path.clone()).map_err(|error| error.message().clone())?);
    let mut identities = Vec::new();
    {
        let workers = state.workers.lock().expect("server worker map lock");
        for worker in workers.values() {
            let worker = worker.lock().expect("worker state lock");
            if !worker.project_worker {
                continue;
            }
            let Some(path) = worker.session_path.as_ref() else {
                continue;
            };
            if !paths.contains(path) {
                continue;
            }
            if let Some(pid) = worker.pid {
                identities.push(pid);
            }
        }
    }
    let runners = read_server_runner_identities(db).map_err(|error| error.message().clone())?;
    // A runner belongs to this tree when its session is the main session or a descendant.
    // Project sessions have no metadata row, so the runner's owner session id is matched
    // against the ids of the tree's metadata rows plus the live worker's id.
    let mut tree_ids: BTreeSet<String> = paths
        .iter()
        .filter_map(|path| read_session_metadata(db.clone(), path.clone()).ok().flatten())
        .map(|meta| encode_node_utf8(&meta.id))
        .collect();
    {
        let workers = state.workers.lock().expect("server worker map lock");
        for worker in workers.values() {
            let worker = worker.lock().expect("worker state lock");
            if worker.project_worker
                && let Some(path) = worker.session_path.as_ref()
                && paths.contains(path)
            {
                tree_ids.insert(encode_node_utf8(&worker.session_id));
            }
        }
    }
    for (identity, session_id) in runners {
        if is_process_identity_alive(&identity) && tree_ids.contains(&encode_node_utf8(&session_id)) {
            identities.push(identity.pid);
        }
    }
    let mut scopes = BTreeSet::new();
    for pid in identities {
        if let Some(unit) = scope_unit_for_process_tree(pid) {
            scopes.insert(unit);
        }
    }
    Ok(scopes)
}

/// The daemon's worker pid is `sudo`, which stays in the daemon's cgroup; the launcher it
/// forks (and everything below) runs in the project scope. Search the pid, then its
/// descendants breadth-first, a few levels deep.
pub(super) fn scope_unit_for_process_tree(pid: u32) -> Option<String> {
    let mut level = vec![pid];
    for _ in 0..4 {
        if let Some(unit) = level.iter().find_map(|pid| scope_unit_for_pid(*pid)) {
            return Some(unit);
        }
        level = level.iter().flat_map(|pid| child_pids(*pid)).collect();
    }
    None
}

/// Every project scope that still has a process.
pub(super) fn live_scope_units() -> std::io::Result<BTreeSet<String>> {
    Ok(std::fs::read_dir("/proc")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter_map(scope_unit_for_pid)
        .collect())
}

fn child_pids(pid: u32) -> Vec<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .map(|text| text.split_whitespace().filter_map(|pid| pid.parse().ok()).collect())
        .unwrap_or_default()
}

pub(crate) fn scope_unit_for_pid(pid: u32) -> Option<String> {
    let cgroup = read_cgroup(pid)?;
    parse_scope_unit(&cgroup)
}

pub(crate) fn read_cgroup(pid: u32) -> Option<String> {
    if let Some(root) = std::env::var_os("PI_PROJECT_SCOPE_CGROUP_ROOT") {
        let root = PathBuf::from(root);
        if let Ok(text) = std::fs::read_to_string(root.join(pid.to_string())) {
            return Some(text);
        }
        return None;
    }
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()
}

/// The `pi-project-*.scope` unit named by a cgroup's last component, when the path
/// sits under a `pi-project.slice` parent as the root helper requires.
pub(crate) fn parse_scope_unit(cgroup: &str) -> Option<String> {
    for line in cgroup.lines() {
        let Some(path) = line.rsplit(':').next() else { continue };
        let path = path.trim();
        let Some(component) = Path::new(path).file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !component.starts_with("pi-project-") || !component.ends_with(".scope") {
            continue;
        }
        if path.contains("/pi-project.slice/") || std::env::var_os("PI_PROJECT_SCOPE_CGROUP_ROOT").is_some() {
            return Some(component.to_owned());
        }
    }
    None
}

pub(crate) fn helper_argv_prefix() -> Vec<String> {
    let configured = std::env::var(HELPER_COMMAND).unwrap_or_else(|_| DEFAULT_HELPER.to_owned());
    configured.split_whitespace().map(str::to_owned).collect()
}

pub(super) async fn run_helper(
    unit: &str,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
) -> Result<(), JsString> {
    let prefix = helper_argv_prefix();
    if prefix.is_empty() {
        return Err(JsString::from("Local network helper is not configured"));
    }
    let output = Command::new(&prefix[0])
        .args(&prefix[1..])
        .arg(unit)
        .args(args)
        .output()
        .await
        .map_err(|error| js_format!("Local network helper failed for {}: {}", unit, error.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let code = output
        .status
        .code()
        .map_or_else(|| "unknown".to_owned(), |code| code.to_string());
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(js_format!(
        "Local network helper failed for {} with exit code {}: {}",
        unit,
        code,
        stderr
    ))
}

/// Runs the helper with `on`/`off` for every distinct scope unit in the tree.
pub(crate) async fn apply_local_network(
    state: &ServerState,
    db: &JsString,
    main_path: &JsString,
    enabled: bool,
) -> Result<(), JsString> {
    let scopes = session_tree_scopes(state, db, main_path)?;
    // A stopped session has no worker; registration applies the flag when it starts.
    if scopes.is_empty() && main_session_id(state, main_path).is_some() {
        return Err(js_format!(
            "No live project scope found for {}",
            encode_node_utf8(main_path)
        ));
    }
    for unit in &scopes {
        run_helper(unit, [if enabled { "on" } else { "off" }]).await?;
    }
    Ok(())
}

/// Whether the main session's own local network row is on.
pub(crate) fn main_local_network_on(db: &JsString, main_path: &JsString, main_id: &JsString) -> Result<bool, JsString> {
    let rows = list_session_capability(db.clone(), SessionCapability::LocalNetwork)
        .map_err(|error| error.message().clone())?;
    Ok(rows
        .iter()
        .any(|row| &row.session_path == main_path && &row.session_id == main_id))
}

/// Applies `on` after a managed worker registers, when the main flag is on.
pub(crate) async fn apply_on_registration(state: &ServerState, main_path: &JsString) {
    let Ok(db) = crate::cli::server_worker::control_db_path() else {
        return;
    };
    let Some(main_id) = main_session_id(state, main_path) else {
        return;
    };
    let enabled = match main_local_network_on(&db, main_path, &main_id) {
        Ok(enabled) => enabled,
        Err(error) => {
            eprintln!(
                "pi server: local network check failed for {}: {}",
                encode_node_utf8(main_path),
                encode_node_utf8(&error)
            );
            return;
        }
    };
    if !enabled {
        return;
    }
    if let Err(error) = apply_local_network(state, &db, main_path, true).await {
        eprintln!(
            "pi server: warning: local network on failed for {}: {}",
            encode_node_utf8(main_path),
            encode_node_utf8(&error)
        );
    }
}

fn main_session_id(state: &ServerState, main_path: &JsString) -> Option<JsString> {
    let workers = state.workers.lock().expect("server worker map lock");
    for worker in workers.values() {
        let worker = worker.lock().expect("worker state lock");
        if worker.project_worker && worker.session_path.as_ref() == Some(main_path) {
            return Some(worker.session_id.clone());
        }
    }
    None
}

/// Startup reconcile: `on` for every managed session whose flag is on.
pub(crate) async fn reconcile_local_network(state: &ServerState) {
    let Ok(db) = crate::cli::server_worker::control_db_path() else {
        return;
    };
    let Ok(rows) = list_session_capability(db.clone(), SessionCapability::LocalNetwork) else {
        return;
    };
    let mut done = BTreeSet::new();
    for row in rows {
        if !done.insert(row.session_path.clone()) {
            continue;
        }
        // Only managed project sessions: a live project worker owns the path.
        let managed = {
            let workers = state.workers.lock().expect("server worker map lock");
            workers.values().any(|worker| {
                let worker = worker.lock().expect("worker state lock");
                worker.project_worker && worker.session_path.as_ref() == Some(&row.session_path)
            })
        };
        if !managed {
            continue;
        }
        if let Err(error) = apply_local_network(state, &db, &row.session_path, true).await {
            eprintln!(
                "pi server: warning: local network reconcile failed for {}: {}",
                encode_node_utf8(&row.session_path),
                encode_node_utf8(&error)
            );
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn scope_unit_parsing_requires_the_project_slice_in_production() {
        let escaped = "pi-project-file\\x2dmanager-42001.scope";
        let decoded = "pi-project-file-manager-42001.scope";
        let good = format!("0::/pi.slice/pi-project.slice/pi-project-file\\x2dmanager.slice/{escaped}\n");
        assert_eq!(parse_scope_unit(&good).as_deref(), Some(escaped));
        let _ = decoded;
        assert_eq!(
            parse_scope_unit("0::/user.slice/user-1000.slice/user@1000.service/app.scope\n"),
            None
        );
        assert_eq!(
            parse_scope_unit("0::/pi.slice/other.slice/pi-project-x-1.scope\n"),
            None
        );
        assert_eq!(
            parse_scope_unit("0::/pi.slice/pi-project.slice/pi-project-file\\x2dmanager.slice\n"),
            None
        );
    }

    #[test]
    fn a_dead_pid_yields_no_scope() {
        assert_eq!(scope_unit_for_pid(2_000_000_000), None);
    }
}
