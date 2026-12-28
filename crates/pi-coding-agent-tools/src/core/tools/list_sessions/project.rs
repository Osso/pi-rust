//! The host control DB retains pre-move archives. Only the daemon owns live managed workers.
use super::{JsString, JsValue, SessionDirectoryEntry, js_json};
use crate::core::extensions::types::WorkerRpc;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FRAME_CAP: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

fn exchange(socket: &Path, frame: &str) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(frame.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(stream.take(FRAME_CAP as u64)).read_line(&mut reply)?;
    if !reply.ends_with('\n') {
        return Err(std::io::Error::other("Incomplete mailbox reply"));
    }
    Ok(reply)
}

pub fn request(socket: &Path, value: &JsValue) -> Result<JsValue, JsString> {
    let mut frame = js_json::stringify_lossless(value);
    frame.push('\n');
    if frame.len() > FRAME_CAP {
        return Err("Project message exceeds 1 MiB".into());
    }
    let line = exchange(socket, &frame).map_err(|e| JsString::from(e.to_string()))?;
    let reply = js_json::parse_lossless(&line).map_err(|e| JsString::from(e.to_string()))?;
    if reply.get("ok") != Some(&JsValue::Bool(true)) {
        return Err(reply
            .get("error")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_else(|| "Project message refused".into()));
    }
    Ok(reply)
}

pub fn host_socket() -> Option<PathBuf> {
    pi_coding_agent_base::server_wire::socket_path()
        .ok()
        .map(|p| p.with_file_name("project-models").join("mailbox.sock"))
}

/// The daemon's mailbox socket; `None` when no daemon with managed projects runs here.
fn active_host_socket() -> Result<Option<PathBuf>, JsString> {
    let Some(path) = host_socket() else {
        return Ok(None);
    };
    let exists = path.try_exists().map_err(|e| JsString::from(e.to_string()))?;
    Ok(exists.then_some(path))
}

/// Whether text for the main `id` goes through the daemon, also while that main is not running.
pub async fn is_routed(rpc: Option<&WorkerRpc>, id: &JsString) -> Result<bool, JsString> {
    if let Some(rpc) = rpc {
        let known = rpc
            .request("mailbox_target", pi_js_compat::js_json!({"sessionId": id}))
            .await?;
        return Ok(known.as_bool() == Some(true));
    }
    let Some(path) = active_host_socket()? else {
        return Ok(false);
    };
    let reply = request(&path, &pi_js_compat::js_json!({"action":"target","sessionId":id}))?;
    Ok(reply["managed"].as_bool() == Some(true))
}

pub async fn running(rpc: Option<&WorkerRpc>) -> Result<Vec<SessionDirectoryEntry>, JsString> {
    if let Some(rpc) = rpc {
        let rows = rpc.request("mailbox_list", pi_js_compat::js_json!({})).await?;
        return js_json::from_value(&rows).map_err(|e| JsString::from(e.to_string()));
    }
    if crate::config::is_project_worker() {
        return Err("Project worker RPC is unavailable".into());
    }
    on_host()
}

/// Project mains of the daemon on this host.
pub fn on_host() -> Result<Vec<SessionDirectoryEntry>, JsString> {
    let Some(path) = active_host_socket()? else {
        return Ok(Vec::new());
    };
    let reply = request(&path, &pi_js_compat::js_json!({"action":"list"}))?;
    let entries = reply
        .get("sessions")
        .ok_or_else(|| JsString::from("Missing project sessions"))?;
    js_json::from_value(entries).map_err(|e| JsString::from(e.to_string()))
}

pub fn merge(mut local: Vec<SessionDirectoryEntry>, live: Vec<SessionDirectoryEntry>) -> Vec<SessionDirectoryEntry> {
    let ids: std::collections::HashSet<_> = live.iter().map(|row| &row.session_id).collect();
    local.retain(|row| !ids.contains(&row.session_id));
    local.extend(live);
    local
}
