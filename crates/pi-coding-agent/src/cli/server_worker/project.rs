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

// Apply snapshots and events in wire order, before waking the caller awaiting a reply.
pub(super) fn observe_frame(worker: &mut Worker, kind: &JsString, frame: &JsValue) {
    if kind == "agent_updated" {
        update_agent(worker, &frame["agent"]);
        return;
    }
    if kind != "response" || frame["success"].as_bool() != Some(true) {
        return;
    }
    let Some(command) = frame["command"].as_string() else {
        return;
    };
    let data = &frame["data"];
    match command.to_utf8_lossy().as_str() {
        "get_state" => worker.project_model = model_name(&data["model"]),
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

pub(crate) fn stopped_project(id: &JsString) -> Result<Option<JsObject>, ControlDbError> {
    Ok(stopped_summaries()?
        .into_iter()
        .find(|s| s.get("sessionId").and_then(JsValue::as_string) == Some(id)))
}

fn stopped_summaries() -> Result<Vec<JsObject>, ControlDbError> {
    let records = crate::cli::server_restore::stopped_projects().map_err(ControlDbError::new)?;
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
    let enabled = list_session_computer_use(control_db_path()?)?
        .into_iter()
        .map(|s| (s.session_path, s.session_id))
        .collect::<IndexMap<_, _>>();
    for summary in summaries {
        if let Some(path) = summary.get("sessionPath").and_then(JsValue::as_string)
            && let Some(id) = enabled.get(path)
            && summary.get("sessionId").and_then(JsValue::as_string) == Some(id)
        {
            summary.insert("computerUse".into(), JsValue::Bool(true));
        }
    }
    Ok(())
}

pub(super) fn append_project_workers(
    workers: &IndexMap<JsString, SharedWorker>,
    summaries: &mut Vec<JsObject>,
) -> Result<(), ControlDbError> {
    let start = summaries.len();
    summaries.extend(workers.keys().filter_map(|id| project_summary_for(workers, id)));
    summaries.extend(stopped_summaries()?.into_iter().filter(|s| {
        s.get("sessionId")
            .and_then(JsValue::as_string)
            .is_some_and(|id| !workers.contains_key(id))
    }));
    mark_project_permissions(&mut summaries[start..])
}
