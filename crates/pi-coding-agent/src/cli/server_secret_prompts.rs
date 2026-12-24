//! Open secret dialogs listed for the Inbox: a pointer to the session, never a value.

use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use super::server_command::{PendingDialog, SharedWorker, Worker};

/// Lists the open secret dialogs of this server's workers.
pub(super) fn local_secret_prompts(workers: &IndexMap<JsString, SharedWorker>) -> Vec<JsObject> {
    workers
        .values()
        .flat_map(|worker| worker_secret_prompts(&worker.lock().expect("worker state lock")))
        .collect()
}

fn worker_secret_prompts(worker: &Worker) -> Vec<JsObject> {
    worker
        .pending_dialogs
        .iter()
        .filter(|(_, dialog)| dialog.frame.get("secret").and_then(JsValue::as_bool) == Some(true))
        .map(|(dialog_id, dialog)| secret_prompt(&worker.session_id, dialog_id, dialog))
        .collect()
}

fn secret_prompt(session_id: &JsString, dialog_id: &JsString, dialog: &PendingDialog) -> JsObject {
    let title = dialog.frame.get("title").and_then(JsValue::as_string).cloned();
    JsObject::from([
        ("sessionId".into(), JsValue::String(session_id.clone())),
        ("dialogId".into(), JsValue::String(dialog_id.clone())),
        ("title".into(), JsValue::String(title.unwrap_or_default())),
        ("createdAt".into(), JsValue::String(dialog.created_at.clone())),
    ])
}
