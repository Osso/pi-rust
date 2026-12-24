//! A saved preference is not a signing grant. Only a live worker can sign, and a managed one needs a current API lease.
use super::server_command::{ClientPeer, CommandContext, ServerState, SharedWorker};
use super::server_worker::{control_db_path, project_location, read_projects_mapping, valid_project_id};
use crate::core::session_control_db::{
    ControlDbError, ReleasePermission, SessionCapability, forget_release_scope, list_release_scopes,
    list_session_capability, read_session_identity, save_release_scope, write_when_unlocked,
};
use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod leases;
pub(super) use leases::{launch, register, release, shutdown};

// Registration, refresh and toggles all span an asynchronous helper call.
static CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Registrations and renewals wait here before they take `CHANGES`, so a signature or a toggle
/// waits for at most one of them.
static BACKGROUND: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The longest time that a signature waits for a missing lease.
pub(super) const LEASE_WAIT: Duration = Duration::from_secs(20);

pub struct Lease {
    scope: String,
    expires: Instant,
}

impl Lease {
    pub(super) fn new(scope: String) -> Self {
        Self {
            scope,
            expires: Instant::now() + Duration::from_secs(90),
        }
    }
}

fn read_registered_projects() -> Option<HashSet<String>> {
    let mapping = read_projects_mapping().ok()?;
    let mut registered = HashSet::new();
    let mut owners = HashSet::new();
    for row in mapping
        .lines()
        .filter(|row| !row.trim().is_empty() && !row.trim_start().starts_with('#'))
    {
        let mut fields = row.split_whitespace();
        let id = fields.next()?;
        let uid = fields.next()?.parse::<u32>().ok()?;
        let root = fields.next()?;
        if !valid_project_id(id) || !root.starts_with('/') || !registered.insert(id.to_owned()) || !owners.insert(uid) {
            return None;
        }
    }
    Some(registered)
}

/// The administrator's `<project> <session id>` rows for ordinary sessions of this host, by session ID.
/// A session can change its directory but not its attested ID. `PI_PROJECT_SESSIONS` replaces the path for tests.
fn read_host_sessions() -> HashMap<JsString, String> {
    let path = std::env::var_os("PI_PROJECT_SESSIONS").unwrap_or_else(|| "/etc/pi-projects/sessions".into());
    std::fs::read_to_string(path)
        .ok()
        .and_then(|rows| parse_host_sessions(&rows))
        .unwrap_or_default()
}

/// One invalid or repeated row makes every ordinary session ineligible.
fn parse_host_sessions(rows: &str) -> Option<HashMap<JsString, String>> {
    let mut sessions = HashMap::new();
    for row in rows
        .lines()
        .filter(|row| !row.trim().is_empty() && !row.trim_start().starts_with('#'))
    {
        let [project, session] = row.split_whitespace().collect::<Vec<_>>().try_into().ok()?;
        if !valid_project_id(project) || sessions.insert(session.into(), project.to_owned()).is_some() {
            return None;
        }
    }
    Some(sessions)
}

pub(super) fn read_host_session_project(id: &JsString) -> Option<String> {
    read_host_sessions().remove(id)
}

pub(super) fn mark_permissions(summaries: &mut [JsObject]) -> Result<(), ControlDbError> {
    let host_sessions = read_host_sessions();
    let targets = summaries
        .iter_mut()
        .filter_map(|summary| Target::from_summary(summary, &host_sessions).map(|target| (summary, target)))
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return Ok(());
    }
    let registered = read_registered_projects().unwrap_or_default();
    let db = control_db_path()?;
    let deployments = ReleasePermission::Deployments.list(&db)?;
    let journal = ReleasePermission::Journal.list(&db)?;
    for (summary, target) in targets {
        if !target.managed || registered.contains(&target.project) {
            summary.insert("deployEligible".into(), JsValue::Bool(true));
        }
        for (field, rows) in [("allowDeployments", &deployments), ("journalAccess", &journal)] {
            if rows
                .iter()
                .any(|row| row.session_id == target.id && row.session_path == target.path)
            {
                summary.insert(field.into(), JsValue::Bool(true));
            }
        }
    }
    Ok(())
}

#[derive(PartialEq)]
struct Target {
    id: JsString,
    path: JsString,
    project: String,
    /// False for an ordinary session that the administrator listed. It has no sandbox, so no lease.
    managed: bool,
}

impl Target {
    fn from_summary(summary: &JsObject, host_sessions: &HashMap<JsString, String>) -> Option<Self> {
        let id = summary.get("sessionId")?.as_string()?.clone();
        let path = summary.get("sessionPath")?.as_string()?.clone();
        let Some(project) = summary.get("projectId") else {
            let project = host_sessions.get(&id)?.clone();
            return Some(Self {
                id,
                path,
                project,
                managed: false,
            });
        };
        let project = project.as_string()?.to_utf8().ok()?;
        (project_location(&path)?.0 == project).then_some(Self {
            id,
            path,
            project,
            managed: true,
        })
    }

    fn from_worker(worker: &super::server_command::Worker) -> Option<Self> {
        if worker.tool_session || worker.tool_owner.is_some() || worker.session_id.is_empty() {
            return None;
        }
        let path = worker.session_path.clone()?;
        if !worker.project_worker {
            return Some(Self {
                id: worker.session_id.clone(),
                path,
                project: read_host_session_project(&worker.session_id)?,
                managed: false,
            });
        }
        let project = project_location(&worker.cwd)?.0;
        (project_location(&path)?.0 == project).then(|| Self {
            id: worker.session_id.clone(),
            path,
            project,
            managed: true,
        })
    }

    fn eligible(&self) -> bool {
        !self.managed || read_registered_projects().is_some_and(|projects| projects.contains(&self.project))
    }

    fn read_choice(&self, db: &JsString, permission: ReleasePermission) -> Result<bool, JsString> {
        permission
            .read(db, &self.path, &self.id, &self.project)
            .map_err(|e| e.message().clone())
    }

    fn read_endpoint_required(&self, db: &JsString) -> Result<bool, JsString> {
        Ok(
            self.read_choice(db, ReleasePermission::Deployments)?
                || self.read_choice(db, ReleasePermission::Journal)?,
        )
    }

    fn saved_scopes(&self, db: &JsString) -> Result<Vec<String>, JsString> {
        list_release_scopes(db, &self.path, &self.id).map_err(|e| e.message().clone())
    }

    async fn save(&self, db: &JsString, permission: ReleasePermission, enabled: bool) -> Result<(), JsString> {
        write_when_unlocked(db, || {
            permission.write(db, &self.path, &self.id, &self.project, enabled)
        })
        .await
        .map_err(|e| e.message().clone())
    }
}

/// Whether a session of this host has Allow deployments on and is still eligible for it.
pub(super) fn allows_deployments(db: &JsString, id: &JsString, path: &JsString) -> Result<bool, JsString> {
    let (project, managed) = match read_host_session_project(id) {
        Some(project) => (project, false),
        None => match project_location(path) {
            Some((project, _)) => (project, true),
            None => return Ok(false),
        },
    };
    let target = Target {
        id: id.clone(),
        path: path.clone(),
        project,
        managed,
    };
    Ok(target.eligible() && target.read_choice(db, ReleasePermission::Deployments)?)
}

/// Why a session cannot sign a Release Manager request now.
pub(super) enum SignRefusal {
    /// The saved choice is off.
    Off,
    Ineligible,
    Unavailable(JsString),
}

/// Checks the saved choice and gets the lease of a managed worker that has none yet, as after a restart.
pub(super) async fn check_signing(
    state: &ServerState,
    db: &JsString,
    id: &JsString,
    project: &str,
    permission: ReleasePermission,
) -> Result<(), SignRefusal> {
    let worker = super::server_command_handlers::find_worker(state, id).ok_or(SignRefusal::Ineligible)?;
    let target = Target::from_worker(&worker.lock().expect("worker lock"))
        .filter(|target| target.id == *id && target.project == project && target.eligible())
        .ok_or(SignRefusal::Ineligible)?;
    let require_choice = || match target.read_choice(db, permission) {
        Ok(true) => Ok(()),
        Ok(false) => Err(SignRefusal::Off),
        Err(error) => Err(SignRefusal::Unavailable(error)),
    };
    require_choice()?;
    if !target.managed || has_live_lease(&worker) {
        return Ok(());
    }
    leases::obtain(&worker, &target, db)
        .await
        .map_err(|error| SignRefusal::Unavailable(JsString::from("no network lease: ") + &error))?;
    // The user can turn the choice off during the wait.
    require_choice()
}

fn has_live_lease(worker: &SharedWorker) -> bool {
    worker
        .lock()
        .expect("worker lock")
        .deployment
        .as_ref()
        .is_some_and(|lease| lease.expires > Instant::now())
}

pub(super) async fn dispatch(context: &CommandContext<'_>, remote: bool) -> bool {
    let Some(kind) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let (permission, set) = match kind.to_utf8_lossy().as_str() {
        "set_allow_deployments" => (ReleasePermission::Deployments, true),
        "list_allow_deployments" => (ReleasePermission::Deployments, false),
        "set_journal_access" => (ReleasePermission::Journal, true),
        "list_journal_access" => (ReleasePermission::Journal, false),
        _ => return false,
    };
    let (forwarded, peer, pid) = {
        let client = context.client.lock().expect("client lock");
        (client.via_hub_link, client.peer.clone(), client.peer_details.pid)
    };
    if remote || forwarded || (set && pid.is_none()) {
        context.fail(
            "not_allowed",
            "Release Manager permissions require a direct local client",
        );
        return true;
    }
    let result = if set {
        set_permission(context, permission, &peer).await
    } else {
        list(context, permission)
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

fn list(context: &CommandContext<'_>, permission: ReleasePermission) -> Result<(), JsString> {
    let db = control_db_path().map_err(|e| e.message().clone())?;
    let rows = permission.list(&db).map_err(|e| e.message().clone())?;
    let sessions = rows
        .into_iter()
        .map(|row| js_json!({"sessionId":row.session_id,"sessionPath":row.session_path,"updatedAt":row.updated_at}))
        .collect();
    context.respond(js_json!({"sessions":JsValue::Array(sessions)}));
    Ok(())
}

// General server control can come from a parent or another host. Release writes cannot.
fn owns_local_control(context: &CommandContext<'_>, peer: &ClientPeer) -> Result<bool, ControlDbError> {
    let ClientPeer::Agent(agent) = peer else {
        return Ok(matches!(peer, ClientPeer::User));
    };
    let id = &agent.session_id;
    if agent.host_id != server_host_id() || context.frame.get("sessionId").and_then(JsValue::as_string) == Some(id) {
        return Ok(false);
    }
    let db = control_db_path()?;
    let Some(identity) = read_session_identity(&db, id)? else {
        return Ok(false);
    };
    let own_root = format!("{}/{}", agent.host_id.to_utf8_lossy(), id.to_utf8_lossy());
    if !identity.is_main || identity.state != "active" || identity.root_ref != own_root {
        return Ok(false);
    }
    let rows = list_session_capability(&db, SessionCapability::ServerControl)?;
    Ok(rows
        .iter()
        .any(|row| &row.session_id == id && row.session_path == identity.session_path.as_str()))
}

async fn set_permission(
    context: &CommandContext<'_>,
    permission: ReleasePermission,
    peer: &ClientPeer,
) -> Result<(), JsString> {
    let Some(enabled) = context.frame.get("enabled").and_then(JsValue::as_bool) else {
        context.fail("invalid_request", "Release Manager permission needs a boolean enabled");
        return Ok(());
    };
    let guard = CHANGES.lock().await;
    if !owns_local_control(context, peer).map_err(|error| error.message().clone())? {
        context.fail("not_allowed", "Only a local user or a local main with its own server control can change another session's Release Manager permissions");
        return Ok(());
    }
    let Some(summary) = super::server_session_admin::find_admin_session(context)? else {
        return Ok(());
    };
    let user_revocation = !enabled && matches!(peer, ClientPeer::User);
    let Some(target) =
        Target::from_summary(&summary, &read_host_sessions()).filter(|t| user_revocation || t.eligible())
    else {
        context.fail(
            "not_allowed",
            "Release Manager access requires a registered managed project main or a main listed in /etc/pi-projects/sessions",
        );
        return Ok(());
    };
    let result = leases::change(context.state, &target, permission, enabled).await;
    drop(guard);
    context.publish_updates();
    result?;
    context.respond(js_json!({}));
    Ok(())
}
