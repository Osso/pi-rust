//! `pi server key fingerprint` and `pi server capability sign`: clients of the capability socket.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::SocketAddr;
use std::time::Duration;

use pi_js_compat::js_json::JsString;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::server_capability::socket_name;

const SIGN_USAGE: &str = "Usage: pi server capability sign --verifier <niri|browser> --op <key>=<value>...";

/// Runs `pi server key …` and `pi server capability …`; `None` for other server arguments.
pub(super) async fn run(args: &[String]) -> Option<Result<(), JsString>> {
    let name = socket_name();
    let output = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["server", "key", "fingerprint"] => key_fingerprint(&name).await,
        ["server", "capability", "sign", ..] => match parse_sign_args(&args[3..]) {
            Ok((verifier, op)) => request_token(&name, &verifier, op).await,
            Err(usage) => Err(usage),
        },
        ["server", "key" | "capability", ..] => Err(format!("{SIGN_USAGE}\n       pi server key fingerprint")),
        _ => return None,
    };
    Some(
        output
            .map(|text| crate::main_runner::write_stdout(&format!("{text}\n")))
            .map_err(JsString::from),
    )
}

/// One request line to the capability socket named `name`, one reply line back.
pub(super) async fn call(name: &str, frame: &Value) -> io::Result<Value> {
    let addr = SocketAddr::from_abstract_name(name)?;
    let stream = std::os::unix::net::UnixStream::connect_addr(&addr)?;
    stream.set_nonblocking(true)?;
    let mut stream = UnixStream::from_std(stream)?;
    let exchange = async {
        stream.write_all(format!("{frame}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(&mut stream).read_line(&mut line).await?;
        serde_json::from_str(&line).map_err(io::Error::other)
    };
    tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .map_err(|_| io::Error::other("pi server did not answer"))?
}

async fn call_ok(name: &str, frame: &Value) -> Result<Value, String> {
    let reply = call(name, frame)
        .await
        .map_err(|error| format!("capability socket @{name}: {error}"))?;
    if reply["status"] == "ok" {
        return Ok(reply);
    }
    let text = |key: &str| reply[key].as_str().unwrap_or("unknown").to_owned();
    Err(format!("{}: {}", text("code"), text("message")))
}

/// The fingerprint line, then `ed25519 <public key> <host id>`.
pub(super) async fn key_fingerprint(name: &str) -> Result<String, String> {
    let reply = call_ok(name, &json!({"type":"public_key"})).await?;
    let field = |key: &str| reply[key].as_str().unwrap_or_default().to_owned();
    Ok(format!(
        "{}\ned25519 {} {}",
        field("fingerprint"),
        field("publicKey"),
        field("host")
    ))
}

pub(super) async fn request_token(name: &str, verifier: &str, op: Map<String, Value>) -> Result<String, String> {
    let reply = call_ok(name, &json!({"type":"sign","verifier":verifier,"op":op})).await?;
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
