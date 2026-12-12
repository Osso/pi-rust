//! Local session-grant transport to authd's authsudo socket.
use std::io::{self, Cursor};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// A grant waits while authd asks the user for explicit approval.
const GRANT_DEADLINE: Duration = Duration::from_secs(620);
const READ_CHUNK: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) enum Action {
    List,
    Grant(u32, u64),
    Revoke,
}

#[derive(Serialize)]
enum Request<'a> {
    PiGrant(&'a str, Action),
}

#[derive(Deserialize)]
enum Reply {
    State(bool),
    Unavailable,
    Error(String),
}

pub(super) async fn request(socket: &Path, root: &str, action: Action) -> Result<Value, String> {
    let deadline = match action {
        Action::Grant(..) => GRANT_DEADLINE,
        Action::List | Action::Revoke => super::SHORT_DEADLINE,
    };
    let request = rmp_serde::to_vec(&Request::PiGrant(root, action)).map_err(|error| format!("authsudo: {error}"))?;
    tokio::time::timeout(deadline, exchange(socket, &request))
        .await
        .map_err(|_| "authsudo: request timed out".to_string())?
}

async fn exchange(socket: &Path, request: &[u8]) -> Result<Value, String> {
    let mut stream = match UnixStream::connect(socket).await {
        Ok(stream) => stream,
        Err(error) if super::unavailable(&error) => return Ok(json!({"status":"unavailable"})),
        Err(error) => return Err(format!("authsudo: {error}")),
    };
    // The write side stays open: authd replies without waiting for EOF.
    stream
        .write_all(request)
        .await
        .map_err(|error| format!("authsudo: {error}"))?;
    match read_reply(&mut stream).await? {
        Reply::State(granted) => Ok(json!({"status":"ok","granted":granted})),
        Reply::Unavailable => Ok(json!({"status":"unavailable"})),
        Reply::Error(message) => Err(format!("authsudo: {message}")),
    }
}

async fn read_reply(stream: &mut UnixStream) -> Result<Reply, String> {
    let mut response = Vec::new();
    let mut chunk = [0; READ_CHUNK];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| format!("authsudo: {error}"))?;
        if read == 0 {
            return Err("authsudo: connection closed before reply".into());
        }
        response.extend_from_slice(&chunk[..read]);
        if response.len() > super::RESPONSE_LIMIT {
            return Err("authsudo: reply too large".into());
        }
        if let Some(reply) = decode_reply(&response)? {
            return Ok(reply);
        }
    }
}

/// Returns `None` while the buffered bytes are a prefix of one reply.
fn decode_reply(response: &[u8]) -> Result<Option<Reply>, String> {
    let mut decoder = rmp_serde::Deserializer::new(Cursor::new(response));
    match Reply::deserialize(&mut decoder) {
        Ok(_) if decoder.position() != response.len() as u64 => Err("authsudo: unexpected bytes after reply".into()),
        Ok(reply) => Ok(Some(reply)),
        Err(error) if incomplete(&error) => Ok(None),
        Err(error) => Err(format!("authsudo: invalid reply: {error}")),
    }
}

fn incomplete(error: &rmp_serde::decode::Error) -> bool {
    use rmp_serde::decode::Error::{InvalidDataRead, InvalidMarkerRead};
    matches!(error, InvalidMarkerRead(error) | InvalidDataRead(error) if error.kind() == io::ErrorKind::UnexpectedEof)
}
