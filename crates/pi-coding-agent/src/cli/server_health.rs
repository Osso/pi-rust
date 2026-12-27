//! `pi server health`: proves that the local pi server answers.

use std::io;
use std::path::Path;
use std::time::Duration;

use pi_coding_agent_base::local_ipc::LocalStream;
use pi_coding_agent_base::server_wire::socket_path;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::server_command::PROTOCOL_VERSION;

const USAGE: &str = "Usage: pi server health

Send `hello` to the local pi server. Exit 0 when it answers within 5 seconds,
otherwise print the reason on stderr and exit 1. Starts no server and no session.";
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_ID: &str = "health";

/// Returns the line to print on success; `args` are the arguments after `health`.
pub(super) async fn run(args: &[String]) -> Result<String, String> {
    match args {
        [] => {}
        [flag] if matches!(flag.as_str(), "--help" | "-h") => return Ok(USAGE.to_owned()),
        _ => return Err(USAGE.to_owned()),
    }
    let path = socket_path().map_err(|error| error.to_string())?;
    let host = tokio::time::timeout(ANSWER_TIMEOUT, request_hello(&path))
        .await
        .map_err(|_| format!("no answer within {} s", ANSWER_TIMEOUT.as_secs()))??;
    Ok(format!("ok {host}"))
}

/// Returns the host ID that the server at `path` reports.
async fn request_hello(path: &Path) -> Result<String, String> {
    let (reader, mut writer) = LocalStream::connect(path)
        .await
        .map_err(|error| format!("connect {}: {error}", path.display()))?
        .into_split();
    let hello = json!({"type":"hello","id":REQUEST_ID,"version":PROTOCOL_VERSION});
    let lost = |error: io::Error| format!("connection lost: {error}");
    writer.write_all(format!("{hello}\n").as_bytes()).await.map_err(lost)?;
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines.next_line().await.map_err(lost)? {
        let frame: Value = serde_json::from_str(&line).map_err(|error| format!("invalid answer: {error}"))?;
        if frame["id"] == REQUEST_ID {
            return read_host_id(&frame);
        }
    }
    Err("the server closed the connection without an answer".to_owned())
}

fn read_host_id(response: &Value) -> Result<String, String> {
    if response["success"] != true {
        let message = response["error"]["message"].as_str().unwrap_or("unknown error");
        return Err(format!("hello refused: {message}"));
    }
    response["data"]["hostId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "invalid answer: no host ID".to_owned())
}
