//! Preview the exact checkout and session group before transferring ownership.
use super::*;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

struct Session {
    id: JsString,
    path: JsString,
    new_cwd: PathBuf,
    summary: JsObject,
    running: bool,
}

struct Plan {
    project: String,
    source: PathBuf,
    destination: PathBuf,
    create: Option<Vec<String>>,
    sessions: Vec<Session>,
}

pub(super) async fn dispatch(context: &CommandContext<'_>) -> bool {
    let kind = context.frame.get("type").and_then(JsValue::as_string);
    let confirm = kind.is_some_and(|k| k == "project_move");
    if !confirm && !kind.is_some_and(|k| k == "preview_project_move") {
        return false;
    }
    if !cfg!(target_os = "linux")
        || !context.state.file_manager_pilot
        || targets_spoke(context)
        || context.client.lock().expect("client lock").via_hub_link
    {
        context.fail("not_allowed", "Project moves require a local managed server");
    } else {
        static MOVES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = MOVES.lock().await;
        match plan(context).await {
            Ok(plan) if confirm => execute::confirm(context, plan).await,
            Ok(plan) => context.respond(plan.preview(&context.state.server_instance_id)),
            Err(message) => context.fail("invalid_request", message),
        }
    }
    true
}

fn field<'a>(frame: &'a JsObject, key: &str) -> Result<&'a JsString, JsString> {
    frame
        .get(key)
        .and_then(JsValue::as_string)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("Missing {key}").into())
}

fn source_directory(context: &CommandContext<'_>) -> Result<PathBuf, JsString> {
    let worker = find_worker(context.state, field(context.frame, "sessionId")?)
        .ok_or_else(|| JsString::from("Select a live session"))?;
    let worker = worker.lock().expect("worker state lock");
    if worker.project_worker
        || worker.tool_session
        || &worker.runtime_instance_id != field(context.frame, "runtimeInstanceId")?
    {
        return Err("Select a current ordinary main session".into());
    }
    let source = PathBuf::from(encode_node_utf8(&worker.cwd));
    let home = PathBuf::from(encode_node_utf8(
        &pi_js_compat::node_os::homedir().map_err(|e| e.message)?,
    ));
    let allowed = ["Projects", ".worktrees"].iter().any(|root| {
        source
            .strip_prefix(home.join(root))
            .is_ok_and(|p| p.file_name().is_some())
    });
    if !allowed || source.canonicalize().ok().as_ref() != Some(&source) || source.starts_with("/syncthing") {
        return Err("Only real directories under ~/Projects or ~/.worktrees can move; Syncthing is excluded".into());
    }
    Ok(source)
}

async fn plan(context: &CommandContext<'_>) -> Result<Plan, JsString> {
    let source = source_directory(context)?;
    let project = encode_node_utf8(field(context.frame, "projectId")?);
    if !crate::cli::server_worker::valid_project_id(&project) || project.len() > 31 {
        return Err("Invalid project ID".into());
    }
    let create = match context.frame.get("create").and_then(JsValue::as_bool) {
        Some(true) => Some(project_quotas::write_arguments(context.frame, "create")?),
        Some(false) => None,
        None => return Err("Expected create flag".into()),
    };
    let folder = if create.is_some() {
        "src"
    } else {
        source
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| JsString::from("Invalid directory name"))?
    };
    let destination = Path::new("/home/osso").join(&project).join(folder);
    let sessions = affected(context, &source, &destination).await?;
    Ok(Plan {
        source,
        project,
        destination,
        create,
        sessions,
    })
}

async fn affected(context: &CommandContext<'_>, source: &Path, dest: &Path) -> Result<Vec<Session>, JsString> {
    let workers = worker_snapshot(context.state);
    let summaries = session_summaries(&workers).map_err(|e| e.message().clone())?;
    let mut sessions = Vec::new();
    for summary in summaries {
        let cwd = PathBuf::from(encode_node_utf8(field(&summary, "cwd")?));
        let Ok(relative) = cwd.strip_prefix(source) else {
            continue;
        };
        let id = field(&summary, "sessionId")?.clone();
        let path = field(&summary, "sessionPath")?.clone();
        crate::cli::server_move_source::check_project_move(context, &id).await?;
        let new_cwd = if relative.as_os_str().is_empty() {
            dest.to_owned()
        } else {
            dest.join(relative)
        };
        sessions.push(Session {
            running: workers.contains_key(&id),
            id,
            path,
            new_cwd,
            summary,
        });
    }
    let selected = field(context.frame, "sessionId")?;
    if !sessions.iter().any(|s| s.running && &s.id == selected) {
        return Err("Selected main session is unavailable".into());
    }
    sessions.sort_by_key(|s| encode_node_utf8(&s.id));
    Ok(sessions)
}

impl Session {
    fn preview(&self) -> JsValue {
        let value = |key: &str| self.summary.get(key).cloned().unwrap_or(JsValue::Null);
        JsValue::object([
            ("sessionId", JsValue::String(self.id.clone())),
            ("name", value("name")),
            ("cwd", value("cwd")),
            (
                "newCwd",
                JsValue::String(self.new_cwd.to_string_lossy().as_ref().into()),
            ),
            ("running", JsValue::Bool(self.running)),
        ])
    }
}

impl Plan {
    fn preview(&self, instance: &JsString) -> JsValue {
        let mut result = JsObject::from([
            ("projectId".into(), JsValue::String(self.project.clone().into())),
            (
                "source".into(),
                JsValue::String(self.source.to_string_lossy().as_ref().into()),
            ),
            (
                "destination".into(),
                JsValue::String(self.destination.to_string_lossy().as_ref().into()),
            ),
            (
                "sessions".into(),
                JsValue::Array(self.sessions.iter().map(Session::preview).collect()),
            ),
        ]);
        let mut hash = Sha256::new();
        hash.update(encode_node_utf8(instance));
        hash.update(stringify_lossless(&JsValue::Object(result.clone())));
        hash.update(format!("{:?}", self.create));
        for session in &self.sessions {
            hash.update(encode_node_utf8(&session.path));
            if let Some(runtime) = session.summary.get("runtimeInstanceId").and_then(JsValue::as_string) {
                hash.update(encode_node_utf8(runtime));
            }
        }
        result.insert(
            "planId".into(),
            JsValue::String(format!("{:x}", hash.finalize()).into()),
        );
        JsValue::Object(result)
    }
}

mod execute;
mod history;
