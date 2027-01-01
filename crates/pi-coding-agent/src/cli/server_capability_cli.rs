//! `pi server key fingerprint` and `pi server capability sign`: clients of the capability socket.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_js_compat::js_json::JsString;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::server_capability::SOCKET;
use super::server_deployments::LEASE_WAIT;

fn socket_path() -> Result<PathBuf, JsString> {
    if crate::config::is_project_worker() {
        return Ok(Path::new("/opt/pi-project/models").join(SOCKET));
    }
    pi_coding_agent_base::server_wire::socket_path()
        .map(|path| path.with_file_name("project-models").join(SOCKET))
        .map_err(|error| error.to_string().into())
}

/// How long a request waits for a pi server that restarts.
const RESTART_WAIT: Duration = Duration::from_secs(10);

const SIGN_USAGE: &str =
    "Usage: pi server capability sign --verifier <niri|browser|enpass|deploy> --op <key>=<value>...";
const KEY_USAGE: &str = "       pi server key fingerprint";

/// Runs `pi server key …` and `pi server capability …`; `None` for other server arguments.
pub(super) async fn run(args: &[String]) -> Option<Result<(), JsString>> {
    if !matches!(args.get(1).map(String::as_str), Some("key" | "capability")) {
        return None;
    }
    if matches!(args.last().map(String::as_str), Some("--help" | "-h")) {
        crate::main_runner::write_stdout(format!("{SIGN_USAGE}\n{KEY_USAGE}\n"));
        return Some(Ok(()));
    }
    let name = match socket_path() {
        Ok(path) => path,
        Err(error) => return Some(Err(error)),
    };
    let output = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["server", "key", "fingerprint"] => key_fingerprint(&name).await,
        ["server", "capability", "sign", ..] => match parse_sign_args(&args[3..]) {
            Ok((verifier, op)) => request_token(&name, &verifier, op).await,
            Err(usage) => Err(usage),
        },
        ["server", "key" | "capability", ..] => Err(format!("{SIGN_USAGE}\n{KEY_USAGE}")),
        _ => return None,
    };
    Some(
        output
            .map(|text| crate::main_runner::write_stdout(format!("{text}\n")))
            .map_err(JsString::from),
    )
}

/// One request to the capability socket at `path`. A server restart closes the socket for a moment;
/// asking again is safe, because a token that did not arrive was never used.
pub(super) async fn call(path: &Path, frame: &Value) -> io::Result<Value> {
    let restart_deadline = tokio::time::Instant::now() + RESTART_WAIT;
    loop {
        match exchange_once(path, frame).await {
            Err(error) if is_server_restart(&error) && tokio::time::Instant::now() < restart_deadline => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            result => return result,
        }
    }
}

fn is_server_restart(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
    )
}

/// One request line, one reply line back.
async fn exchange_once(path: &Path, frame: &Value) -> io::Result<Value> {
    let exchange = async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(format!("{frame}\n").as_bytes()).await?;
        let mut line = String::new();
        if BufReader::new(&mut stream).read_line(&mut line).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        serde_json::from_str(&line).map_err(io::Error::other)
    };
    tokio::time::timeout(LEASE_WAIT + Duration::from_secs(5), exchange)
        .await
        .map_err(|_| io::Error::other("pi server did not answer"))?
}

async fn call_ok(path: &Path, frame: &Value) -> Result<Value, String> {
    let reply = call(path, frame)
        .await
        .map_err(|error| format!("capability socket {}: {error}", path.display()))?;
    if reply["status"] == "ok" {
        return Ok(reply);
    }
    let text = |key: &str| reply[key].as_str().unwrap_or("unknown").to_owned();
    Err(format!("{}: {}", text("code"), text("message")))
}

/// The fingerprint line, then `ed25519 <public key> <host id>`.
pub(super) async fn key_fingerprint(path: &Path) -> Result<String, String> {
    let reply = call_ok(path, &json!({"type":"public_key"})).await?;
    let field = |key: &str| reply[key].as_str().unwrap_or_default().to_owned();
    Ok(format!(
        "{}\ned25519 {} {}",
        field("fingerprint"),
        field("publicKey"),
        field("host")
    ))
}

pub(super) async fn request_token(path: &Path, verifier: &str, op: Map<String, Value>) -> Result<String, String> {
    let reply = call_ok(path, &json!({"type":"sign","verifier":verifier,"op":op})).await?;
    reply["token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "unavailable: reply without a token".to_owned())
}

/// `--verifier <name>` and repeated `--op <key>=<value>`; the value may contain `=`.
pub(super) fn parse_sign_args(args: &[String]) -> Result<(String, Map<String, Value>), String> {
    let mut verifier = None;
    let mut op = Map::new();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(SIGN_USAGE)?;
        match flag.as_str() {
            "--verifier" => verifier = Some(value.clone()),
            "--op" => {
                let (key, value) = value.split_once('=').ok_or(SIGN_USAGE)?;
                op.insert(key.to_owned(), Value::String(value.to_owned()));
            }
            _ => return Err(SIGN_USAGE.to_owned()),
        }
    }
    Ok((verifier.ok_or(SIGN_USAGE)?, op))
}
