//! Project sessions report their state over RPC, not through the host control DB.
use super::*;

pub(super) fn project_summary_for(workers: &IndexMap<JsString, SharedWorker>, id: &JsString) -> Option<JsObject> {
    let worker = workers.get(id)?.lock().expect("worker state lock");
    if !worker.project_worker || worker.session_id.is_empty() || &worker.session_id != id {
        return None;
    }
    Some(JsObject::from([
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
