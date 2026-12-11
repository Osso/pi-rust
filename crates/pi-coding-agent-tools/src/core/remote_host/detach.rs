//! Caller-side handle that moves a running remote tool call to a background job on its worker.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};

use super::{CacheEntry, field_string};
use crate::core::tool_detach_registry::{DetachSubscription, ToolDetachHandle, ToolDetachRegistry};

/// The caller's detach registry and model tool call for a remote call that the worker can move to
/// a background job (bash, Pyrun).
pub struct RemoteToolDetach {
    pub registry: Arc<ToolDetachRegistry>,
    pub tool_call_id: JsString,
}

/// The caller's handle for one running remote call. Detaching asks the remote worker to move its
/// running tool to a background job; the pending `call_tool` then returns that job's result.
struct RemoteToolDetachHandle {
    entry: CacheEntry,
    tool_call_id: JsString,
    // The registry's auto-detach timer calls `detach` from a plain thread.
    runtime: tokio::runtime::Handle,
    requested: AtomicBool,
}

impl ToolDetachHandle for RemoteToolDetachHandle {
    fn detach(&self) -> Result<bool, pi_js_compat::callback_error::CallbackError> {
        if self.requested.swap(true, Ordering::SeqCst) {
            return Ok(false);
        }
        let entry = Arc::clone(&self.entry);
        self.runtime.spawn(async move {
            if let Err(error) = request_remote_detach(entry).await {
                eprintln!(
                    "Remote tool call did not move to the background: {}",
                    encode_node_utf8(&error)
                );
            }
        });
        Ok(true)
    }

    fn tool_call_id(&self) -> Option<JsString> {
        Some(self.tool_call_id.clone())
    }
}

pub(super) fn register_remote_detach(
    entry: &CacheEntry,
    detach: Option<&RemoteToolDetach>,
) -> Option<DetachSubscription> {
    let detach = detach?;
    Some(detach.registry.register(Arc::new(RemoteToolDetachHandle {
        entry: Arc::clone(entry),
        tool_call_id: detach.tool_call_id.clone(),
        runtime: tokio::runtime::Handle::current(),
        requested: AtomicBool::new(false),
    })))
}

/// Sends `detach_running_tool` to the worker running the call.
async fn request_remote_detach(entry: CacheEntry) -> Result<(), JsString> {
    let cached = entry.as_ref().clone().await?;
    let session = cached.session();
    let command = pi_js_compat::js_json!({"type":"detach_running_tool"});
    let response = cached
        .hub
        .request(
            "session_rpc",
            pi_js_compat::js_json!({
                "hostId":cached.host,"sessionId":session.session_id,
                "runtimeInstanceId":session.runtime_instance_id,"command":command
            }),
        )
        .await?;
    let rpc_response = response.get("response");
    let field = |key: &str| rpc_response.and_then(|response| response.get(key));
    if field("success").and_then(JsValue::as_bool) != Some(true) {
        let error = field_string(field("error"))?;
        return Err(js_format!("detach_running_tool failed on {}: {}", cached.host, error));
    }
    match field("data")
        .and_then(|data| data.get("detached"))
        .and_then(JsValue::as_bool)
    {
        Some(true) => Ok(()),
        _ => Err(js_format!(
            "{} has no running tool to move to the background",
            cached.host
        )),
    }
}
