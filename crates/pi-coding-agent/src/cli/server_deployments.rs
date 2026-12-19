//! A saved preference is not a signing grant. Only a live worker with a current API lease can sign.
use super::server_command::{ClientPeer, CommandContext, ServerState, SharedWorker};
use super::server_worker::{control_db_path, project_location, read_projects_mapping, valid_project_id};
use crate::core::session_control_db::{
    ControlDbError, list_deployment_permissions, read_deployment_permission, write_deployment_permission,
};
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod leases;
pub(super) use leases::{launch, register, release, shutdown};

// Registration, refresh and toggles all span an asynchronous helper call.
static CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

fn read_enrollment() -> Option<HashSet<String>> {
    use std::io::Read;
    let override_path = std::env::var_os("PI_PROJECT_DEPLOY_ENABLED_FILE");
    let path = override_path
        .as_deref()
        .unwrap_or_else(|| std::ffi::OsStr::new("/etc/pi-projects/deploy-enabled"));
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.mode() & 0o022 != 0 || (override_path.is_none() && meta.uid() != 0) {
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    let mapping = read_projects_mapping().ok()?;
    enrolled_projects(&text, &mapping)
}

fn enrolled_projects(text: &str, mapping: &str) -> Option<HashSet<String>> {
    let mut projects = HashSet::new();
    for id in text.lines() {
        if !valid_project_id(id) || !projects.insert(id.to_owned()) {
            return None;
        }
    }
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
        if !valid_project_id(id) || !root.starts_with('/') || !registered.insert(id) || !owners.insert(uid) {
            return None;
        }
    }
    projects.retain(|project| registered.contains(project.as_str()));
    Some(projects)
}

pub(super) fn mark_permissions(summaries: &mut [JsObject]) -> Result<(), ControlDbError> {
    let enrolled = read_enrollment().unwrap_or_default();
    let saved = list_deployment_permissions(&control_db_path()?)?;
    for summary in summaries {
        let Some(target) = Target::from_summary(summary) else {
            continue;
        };
        if enrolled.contains(&target.project) {
            summary.insert("deployEligible".into(), JsValue::Bool(true));
        }
        if saved
            .iter()
            .any(|row| row.session_id == target.id && row.session_path == target.path)
        {
            summary.insert("allowDeployments".into(), JsValue::Bool(true));
        }
    }
    Ok(())
}

#[derive(PartialEq)]
struct Target {
    id: JsString,
    path: JsString,
    project: String,
}

impl Target {
    fn from_summary(summary: &JsObject) -> Option<Self> {
        let id = summary.get("sessionId")?.as_string()?.clone();
        let path = summary.get("sessionPath")?.as_string()?.clone();
        let project = summary.get("projectId")?.as_string()?.to_utf8().ok()?;
        (project_location(&path)?.0 == project).then_some(Self { id, path, project })
    }

    fn from_worker(worker: &super::server_command::Worker) -> Option<Self> {
        if !worker.project_worker || worker.tool_session || worker.tool_owner.is_some() || worker.session_id.is_empty()
        {
            return None;
        }
        let path = worker.session_path.clone()?;
        let project = project_location(&worker.cwd)?.0;
        (project_location(&path)?.0 == project).then(|| Self {
            id: worker.session_id.clone(),
            path,
            project,
        })
    }

    fn eligible(&self) -> bool {
        read_enrollment().is_some_and(|projects| projects.contains(&self.project))
    }

    fn read_choice(&self, db: &JsString) -> Result<bool, JsString> {
        read_deployment_permission(db, &self.path, &self.id, &self.project).map_err(|e| e.message().clone())
    }

    fn save(&self, db: &JsString, enabled: bool) -> Result<(), JsString> {
        write_deployment_permission(db, &self.path, &self.id, &self.project, enabled).map_err(|e| e.message().clone())
    }
}

pub(super) fn can_sign(state: &ServerState, db: &JsString, id: &JsString, project: &str) -> bool {
    let Some(worker) = super::server_command_handlers::find_worker(state, id) else {
        return false;
    };
    let Some(target) = Target::from_worker(&worker.lock().expect("worker lock")) else {
        return false;
    };
    if target.id != *id || target.project != project || !target.eligible() || target.read_choice(db) != Ok(true) {
        return false;
    }
    let worker = worker.lock().expect("worker lock");
    worker
        .deployment
        .as_ref()
        .is_some_and(|lease| lease.expires > Instant::now())
}

pub(super) async fn dispatch(context: &CommandContext<'_>, remote: bool) -> bool {
    let Some(kind) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let set = kind == "set_allow_deployments";
    if !set && kind != "list_allow_deployments" {
        return false;
    }
    let authorized = {
        let client = context.client.lock().expect("client lock");
        let trusted = matches!(client.peer, ClientPeer::User) && client.peer_details.pid.is_some();
        !remote && !client.via_hub_link && (!set || trusted)
    };
    if !authorized {
        context.fail(
            "not_allowed",
            "Only a local user client can change deployment permission",
        );
        return true;
    }
    let result = if set {
        set_permission(context).await
    } else {
        list(context)
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

fn list(context: &CommandContext<'_>) -> Result<(), JsString> {
    let db = control_db_path().map_err(|e| e.message().clone())?;
    let rows = list_deployment_permissions(&db).map_err(|e| e.message().clone())?;
    let sessions = rows
        .into_iter()
        .map(|row| js_json!({"sessionId":row.session_id,"sessionPath":row.session_path,"updatedAt":row.updated_at}))
        .collect();
    context.respond(js_json!({"sessions":JsValue::Array(sessions)}));
    Ok(())
}

async fn set_permission(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(enabled) = context.frame.get("enabled").and_then(JsValue::as_bool) else {
        context.fail("invalid_request", "set_allow_deployments needs a boolean enabled");
        return Ok(());
    };
    let guard = CHANGES.lock().await;
    let Some(summary) = super::server_session_admin::find_admin_session(context)? else {
        return Ok(());
    };
    let Some(target) = Target::from_summary(&summary).filter(|t| !enabled || t.eligible()) else {
        context.fail("not_allowed", "Deployment requires an enrolled managed project main");
        return Ok(());
    };
    let result = leases::change(context.state, &target, enabled).await;
    drop(guard);
    context.publish_updates();
    result?;
    context.respond(js_json!({}));
    Ok(())
}
