//! Linux grant revocation through the pi server socket or its installed callback.
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::Duration;

use pi_coding_agent_base::server_wire::{server_host_id, socket_path};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

use crate::core::session_control_db::{ControlDbError, read_session_metadata, read_session_root_ref};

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
) -> Result<(), ControlDbError> {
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
            // Without a running pi server (a standalone setup) no grant was made through it.
            Ok(None) => return,
            Ok(Some(reply)) if reply["success"] == true && reply["data"]["status"] == "ok" => {}
            Ok(Some(reply)) => eprintln!("Session grants {label}: {source} revoke: {reply}"),
            Err(error) => eprintln!("Session grants {label}: {source} revoke: {error}"),
        }
    }
}

/// The server's reply, or `None` when no pi server is listening.
fn request_revoke(id: &JsString, source: &str) -> Result<Option<Value>, Box<dyn std::error::Error>> {
    let mut stream = match UnixStream::connect(socket_path()?) {
        Ok(stream) => stream,
        Err(error) if is_no_server(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let timeout = Some(Duration::from_secs(8));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let request = json!({"type":"session_grants","id":"archive-grants","sessionId":id.to_utf8_lossy(),"source":source,"action":"revoke"});
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).take(65536).read_line(&mut line)?;
    Ok(Some(serde_json::from_str(&line)?))
}

fn is_no_server(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}
