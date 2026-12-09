//! Best-effort grant cleanup while the session metadata still exists.
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::Duration;

use pi_coding_agent_base::server_wire::{server_host_id, socket_path};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

use super::session_control_db::{read_session_metadata, read_session_root_ref};

// Only the server process installs this callback. Calling its own socket from
// a synchronous archive operation could otherwise block the server executor.
static SERVER_REVOKE: OnceLock<fn(&str)> = OnceLock::new();

pub fn install_server_grant_revoker(revoke: fn(&str)) {
    SERVER_REVOKE
        .set(revoke)
        .expect("server grant revoker already installed");
}

pub fn revoke_session_root_before_removal(db: &JsString, path: &JsString) {
    let result = revoke_root_for_path(db, path, |id, root| {
        if let Some(revoke) = SERVER_REVOKE.get() {
            revoke(root);
        } else {
            revoke_through_server(id);
        }
    });
    if let Err(error) = result {
        eprintln!(
            "Cannot resolve grants before removing {}: {}",
            path.to_utf8_lossy(),
            error.message().to_utf8_lossy()
        );
    }
}

fn revoke_root_for_path(
    db: &JsString,
    path: &JsString,
    revoke: impl FnOnce(&JsString, &str),
) -> Result<(), super::session_control_db::ControlDbError> {
    let Some(metadata) = read_session_metadata(db, path)? else {
        return Ok(());
    };
    let Some(root) = read_session_root_ref(db, &metadata.id)? else {
        return Ok(());
    };
    let local_root = format!("{}/{}", server_host_id().to_utf8_lossy(), metadata.id.to_utf8_lossy());
    if root == local_root {
        revoke(&metadata.id, &root);
    }
    Ok(())
}

fn revoke_through_server(id: &JsString) {
    let label = id.to_utf8_lossy();
    for source in ["broker", "network"] {
        match request_revoke(id, source) {
            Ok(reply) if reply["success"] == true && reply["data"]["status"] == "ok" => {}
            Ok(reply) => eprintln!("Session grants {label}: {source} revoke: {reply}"),
            Err(error) => eprintln!("Session grants {label}: {source} revoke: {error}"),
        }
    }
}

fn request_revoke(id: &JsString, source: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let mut stream = UnixStream::connect(socket_path()?)?;
    let timeout = Some(Duration::from_secs(8));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let request = json!({"type":"session_grants","id":"archive-grants","sessionId":id.to_utf8_lossy(),"source":source,"action":"revoke"});
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).take(65536).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}
