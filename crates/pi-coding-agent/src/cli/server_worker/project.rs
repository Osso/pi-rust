//! Project sessions report their state over RPC, not through the host control DB.
use super::*;

pub(crate) fn valid_project_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Only interpret a path as a project after the caller established managed ownership.
pub(crate) fn project_location(path: &JsString) -> Option<(String, std::path::PathBuf)> {
    let path = std::path::PathBuf::from(path.to_utf8().ok()?);
    let mut parts = path.strip_prefix("/home/osso").ok()?.components();
    let id = parts.next()?.as_os_str().to_str()?;
    if !valid_project_id(id) || parts.clone().any(|part| part == std::path::Component::ParentDir) {
        return None;
    }
    let relative = parts.as_path();
    Some((
        id.to_owned(),
        if relative.as_os_str().is_empty() {
            ".".into()
        } else {
            relative.to_owned()
        },
    ))
}

/// The launcher's `<project> <uid> <root>` rows. `PI_PROJECTS_MAPPING` replaces the path for tests.
pub(crate) fn read_projects_mapping() -> std::io::Result<String> {
    let path = std::env::var_os("PI_PROJECTS_MAPPING").unwrap_or_else(|| "/etc/pi-projects/projects".into());
    std::fs::read_to_string(path)
}

/// The `(uid, root)` fields of `project`'s mapping row.
pub(crate) fn project_mapping_row<'a>(mapping: &'a str, project: &str) -> Option<(&'a str, &'a str)> {
    mapping.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        if fields.next() != Some(project) {
            return None;
        }
        Some((fields.next()?, fields.next()?))
    })
}

/// The host file behind a project file recorded at its in-sandbox `/home/osso/<project>` path.
/// Symlinks are resolved, and the result must stay under the project's mapped root.
pub(crate) fn host_project_file(project: &str, path: &JsString) -> Result<JsString, JsString> {
    use pi_js_compat::js_format;
    let outside = || js_format!("Session file is outside project {}: {}", project, path);
    let io_error = |error: std::io::Error| JsString::from(error.to_string());
    let (_, relative) = project_location(path)
        .filter(|(owner, _)| owner == project)
        .ok_or_else(outside)?;
    let mapping = read_projects_mapping().map_err(io_error)?;
    let (_, root) = project_mapping_row(&mapping, project).ok_or_else(|| js_format!("Unknown project {}", project))?;
    let root = std::fs::canonicalize(root).map_err(io_error)?;
    let mapped = JsString::from(root.join(relative).to_string_lossy().as_ref());
    let source = crate::core::session_transcript::read_session_transcript_path(mapped);
    let file = std::fs::canonicalize(encode_node_utf8(&source)).map_err(io_error)?;
    if !file.starts_with(&root) {
        return Err(outside());
    }
    Ok(file.to_string_lossy().as_ref().into())
}

pub(super) fn project_summary_for(workers: &IndexMap<JsString, SharedWorker>, id: &JsString) -> Option<JsObject> {
    let worker = workers.get(id)?.lock().expect("worker state lock");
    if !worker.project_worker || worker.session_id.is_empty() || &worker.session_id != id {
        return None;
    }
    let (project, _) = project_location(&worker.cwd)?;
    let mut summary = JsObject::from([
        ("projectId".into(), JsValue::String(project.into())),
        ("sessionId".into(), JsValue::String(id.clone())),
        ("sessionPath".into(), JsValue::String(worker.session_path.clone()?)),
        (
            "name".into(),
            worker.name.clone().map_or(JsValue::Null, JsValue::String),
        ),
        ("cwd".into(), JsValue::String(worker.cwd.clone())),
        ("status".into(), JsValue::String("running".into())),
        ("owner".into(), JsValue::String("server".into())),
        ("attachment".into(), JsValue::String("rpc".into())),
        (
            "runtimeInstanceId".into(),
            JsValue::String(worker.runtime_instance_id.clone()),
        ),
        (
            "turn".into(),
            JsValue::object([
                ("busy", JsValue::Bool(worker.turn.busy)),
                ("since", JsValue::String(worker.turn.since.clone())),
            ]),
        ),
        ("checkStatus".into(), JsValue::String("ok".into())),
        ("eligibleToReceive".into(), JsValue::Bool(false)),
    ]);
    if let Some(model) = &worker.project_model {
        summary.insert("model".into(), JsValue::String(model.clone()));
    }
    summary.insert(
        "agents".into(),
        JsValue::Array(worker.project_agents.values().cloned().collect()),
    );
    Some(summary)
}

pub(super) fn enqueue_request(worker: &Worker, frame: JsValue, bytes: usize) {
    use crate::cli::server_command::WorkerRequest;
    use crate::core::extensions::types::WORKER_REQUEST_CAP;
    let Some(queue) = &worker.request_queue else { return };
    let Some(source) = queue.source.upgrade() else { return };
    let Some(id) = frame["id"].as_string().cloned() else {
        return;
    };
    // Include the LF removed by the stdout reader. Never queue an oversized payload.
    let request = WorkerRequest {
        source,
        id,
        frame: (bytes < WORKER_REQUEST_CAP).then_some(frame),
    };
    if queue.sender.send(request).is_err() {
        eprintln!("Worker request dispatcher closed");
    }
}

fn running_goal(status: Option<&JsValue>) -> bool {
    status
        .and_then(JsValue::as_string)
        .is_some_and(crate::bundled_extensions::goal::goal_presentation::running_goal_status)
}

fn observe_project_name(worker: &mut Worker, name: Option<&JsString>) {
    if worker.name.as_ref() == name {
        return;
    }
    worker.name = name.cloned();
    // Registration saves the initial snapshot once the worker file is known.
    if let Some(file) = &worker.session_path
        && let Err(error) = crate::cli::server_restore::update_project_name(&worker.session_id, file, name)
    {
        eprintln!("pi server: cannot save managed session name: {}", error.to_utf8_lossy());
    }
}

// Apply snapshots and events in wire order, before waking the caller awaiting a reply.
pub(super) fn observe_frame(worker: &mut Worker, kind: &JsString, frame: &JsValue) {
    if kind == "extension_ui_request" {
        if frame["method"].as_string().is_some_and(|method| method == "setStatus")
            && frame["statusKey"].as_string().is_some_and(|key| key == "goal")
        {
            worker.project_goal_active = running_goal(frame.get("statusText"));
        }
        return;
    }
    if kind == "session_info_changed" {
        observe_project_name(worker, frame["name"].as_string());
        return;
    }
    if kind == "agent_updated" {
        update_agent(worker, &frame["agent"]);
        return;
    }
    if kind != "response" || frame["success"].as_bool() != Some(true) {
        return;
    }
    observe_project_response(worker, frame);
}

fn observe_project_response(worker: &mut Worker, frame: &JsValue) {
    let Some(command) = frame["command"].as_string() else {
        return;
    };
    let data = &frame["data"];
    match command.to_utf8_lossy().as_str() {
        "get_state" => {
            observe_project_name(worker, data["sessionName"].as_string());
            worker.project_model = model_name(&data["model"]);
            worker.project_goal_active =
                running_goal(data.get("extensionStatuses").and_then(|statuses| statuses.get("goal")));
        }
        "set_model" => worker.project_model = model_name(data),
        "cycle_model" if !data.is_null() => worker.project_model = model_name(&data["model"]),
        "get_agents" => {
            if let JsValue::Array(agents) = &data["agents"] {
                worker.project_agents.clear();
                for agent in agents {
                    update_agent(worker, agent);
                }
            }
        }
        _ => {}
    }
}

fn model_name(model: &JsValue) -> Option<JsString> {
    let provider = model["provider"].as_string()?;
    let id = model["id"].as_string()?;
    Some(pi_js_compat::js_format!("{}/{}", provider, id))
}

fn update_agent(worker: &mut Worker, agent: &JsValue) {
    let Some(id) = agent["id"].as_string() else { return };
    if let Some(summary) = crate::cli::server_session_agents::rpc_agent_summary(agent) {
        worker.project_agents.insert(id.clone(), summary);
    } else {
        worker.project_agents.shift_remove(id);
    }
}

pub(crate) fn saved_project(id: &JsString) -> Result<Option<JsObject>, ControlDbError> {
    Ok(saved_project_summaries()?
        .into_iter()
        .find(|s| s.get("sessionId").and_then(JsValue::as_string) == Some(id)))
}

// A saved project without a worker can resume after a stop or a failed crash restart.
pub(crate) fn saved_project_summaries() -> Result<Vec<JsObject>, ControlDbError> {
    let records = crate::cli::server_restore::saved_sessions().map_err(ControlDbError::new)?;
    Ok(records
        .into_iter()
        .filter_map(|mut row| {
            let (project, _) = project_location(row.get("cwd")?.as_string()?)?;
            let file = row.shift_remove("projectFile")?;
            row.shift_remove("stopped");
            row.insert("sessionPath".into(), file);
            row.insert("projectId".into(), JsValue::String(project.into()));
            for (key, value) in [
                ("status", "ended"),
                ("owner", "external"),
                ("attachment", "none"),
                ("checkStatus", "dead"),
            ] {
                row.insert(key.into(), JsValue::String(value.into()));
            }
            row.insert("eligibleToReceive".into(), JsValue::Bool(false));
            Some(row)
        })
        .collect())
}

pub(super) fn mark_project_permissions(summaries: &mut [JsObject]) -> Result<(), ControlDbError> {
    if summaries.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    crate::cli::server_deployments::mark_permissions(summaries)?;
    let mut flags = Vec::new();
    for flag in SessionCapability::ALL {
        let rows = list_session_capability(control_db_path()?, flag)?
            .into_iter()
            .map(|s| (s.session_path, s.session_id))
            .collect::<IndexMap<_, _>>();
        flags.push((flag.field(), rows));
    }
    let idle_unloaded = list_idle_unloaded_session_paths(control_db_path()?)?;
    for summary in summaries {
        let (Some(path), Some(id)) = (
            summary.get("sessionPath").and_then(JsValue::as_string).cloned(),
            summary.get("sessionId").and_then(JsValue::as_string).cloned(),
        ) else {
            continue;
        };
        for (field, rows) in &flags {
            if rows.get(&path) == Some(&id) {
                summary.insert((*field).into(), JsValue::Bool(true));
            }
        }
        if !summary.contains_key("runtimeInstanceId") && idle_unloaded.contains(&path) {
            summary.insert("unloaded".into(), JsValue::Bool(true));
        }
    }
    Ok(())
}

pub(super) fn append_project_workers(
    workers: &IndexMap<JsString, SharedWorker>,
    summaries: &mut Vec<JsObject>,
) -> Result<(), ControlDbError> {
    let mut projects = workers
        .keys()
        .filter_map(|id| project_summary_for(workers, id).map(|row| (id.clone(), row)))
        .collect::<IndexMap<_, _>>();
    for mut saved in saved_project_summaries()? {
        let Some(id) = saved.get("sessionId").and_then(JsValue::as_string).cloned() else {
            continue;
        };
        // A resume reserves the ID before the worker can supply a live summary.
        projects.entry(id.clone()).or_insert_with(|| {
            if workers.contains_key(&id) {
                saved.insert("loading".into(), JsValue::Bool(true));
            }
            saved
        });
    }
    let start = summaries.len();
    summaries.extend(projects.into_values());
    mark_project_permissions(&mut summaries[start..])
}
