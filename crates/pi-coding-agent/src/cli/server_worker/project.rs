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
    Some(JsObject::from([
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
    ]))
}

pub(super) fn append_project_workers(workers: &IndexMap<JsString, SharedWorker>, summaries: &mut Vec<JsObject>) {
    summaries.extend(workers.keys().filter_map(|id| project_summary_for(workers, id)));
}
