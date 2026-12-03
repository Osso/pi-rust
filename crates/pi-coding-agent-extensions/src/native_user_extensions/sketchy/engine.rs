//! JSONL adapter to the installed Sketchy JavaScript engine.
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

// Exact exports from Sketchy c2fe8d53d0fbed92aa30be6585a18d3d8655b852,
// patterns.ts (MIT, see patterns.LICENSE). Asset SHA-256 hashes respectively:
// 75357097868277ea2474f660ede3af38987c9c166edf966c4f61bfdb2e777529
// 7e6e2c0167e3cf7ed37b43e2da0826f1a8b76e66611653fa7ec2e5106c0d5d3a
// 9d3f46ee5ce5b98c25c37f6e5f463d603f60fe878cfc46ed207b4198a25a1251
pub(super) const COMPACT_INSTRUCTIONS: &str = include_str!("compact_instructions.txt");
pub(super) const COMPACT_SYNTAX: &str = include_str!("compact_syntax.txt");
pub(super) const EDIT_SYNTAX: &str = include_str!("edit_syntax.txt");

const INSTALL_ROOT: &str = "/home/osso/Repos/sketchy";
const BRIDGE_SOURCE: &str = include_str!("engine.mjs");
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_MAX_BYTES: usize = 32 * 1024 * 1024;
const RESPONSE_MAX_BYTES: usize = 64 * 1024 * 1024;
const STDERR_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
pub(super) struct RenderResult {
    pub scene: Value,
    pub layout: Value,
    pub html: String,
    pub title: Option<String>,
    pub steps: usize,
    pub summary: String,
    pub issues: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchResult {
    pub text: String,
    pub details: Value,
}

#[derive(Debug)]
pub(super) struct EngineError {
    pub message: String,
    pub layout: Option<Value>,
}

impl From<String> for EngineError {
    fn from(message: String) -> Self {
        Self { message, layout: None }
    }
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Request<'a> {
    Render {
        source: &'a str,
        previous_layout: Option<&'a Value>,
    },
    Patch {
        previous_scene: &'a Value,
        previous_layout: Option<&'a Value>,
        changes: &'a str,
    },
    Search {
        query: &'a str,
    },
    #[cfg(test)]
    Describe,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Response<T> {
    Ok { result: T },
    Error { message: String, layout: Option<Value> },
}

/// Owns a lazy engine process and its cached parts catalog and HTML template.
/// Until the first tool call no Node subprocess or files are needed.
pub(super) struct Engine {
    root: PathBuf,
    editor: String,
    bridge: Mutex<Option<Bridge>>,
}

impl Engine {
    pub(super) fn new() -> Self {
        Self::with_root(PathBuf::from(INSTALL_ROOT))
    }

    pub(super) fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            editor: std::env::var("SKETCHY_EDITOR").unwrap_or_default(),
            bridge: Mutex::new(None),
        }
    }

    pub(super) async fn render(
        &self,
        source: &str,
        previous_layout: Option<&Value>,
    ) -> Result<RenderResult, EngineError> {
        self.invoke(&Request::Render {
            source,
            previous_layout,
        })
        .await
    }

    pub(super) async fn patch(
        &self,
        previous_scene: &Value,
        previous_layout: Option<&Value>,
        changes: &str,
    ) -> Result<RenderResult, EngineError> {
        self.invoke(&Request::Patch {
            previous_scene,
            previous_layout,
            changes,
        })
        .await
    }

    pub(super) async fn search(&self, query: &str) -> Result<SearchResult, EngineError> {
        self.invoke(&Request::Search { query }).await
    }

    pub(super) async fn close(&self) {
        if let Some(mut bridge) = self.bridge.lock().await.take() {
            let _ = bridge.child.kill().await;
        }
    }

    async fn invoke<T: DeserializeOwned>(&self, request: &Request<'_>) -> Result<T, EngineError> {
        let mut input = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        input.push(b'\n');
        if input.len() > REQUEST_MAX_BYTES {
            return Err("Sketchy engine request exceeds the 32 MiB limit".to_owned().into());
        }
        let mut slot = self.bridge.lock().await;
        // Own the process throughout the exchange. If the request is dropped
        // or times out partway through a response, the process is killed and
        // cannot desynchronize the following request.
        let mut bridge = match slot.take() {
            Some(bridge) => bridge,
            None => {
                Bridge::spawn(&self.root, &self.editor).map_err(|e| format!("Sketchy engine failed to start: {e}"))?
            }
        };
        let output = tokio::time::timeout(REQUEST_TIMEOUT, bridge.exchange(&input))
            .await
            .map_err(|_| "Sketchy engine request timed out after 60 seconds".to_owned())?
            .map_err(|e| format!("Sketchy engine communication failed: {e}"))?;
        let response: Response<T> =
            serde_json::from_slice(&output).map_err(|e| format!("Invalid Sketchy engine response: {e}"))?;
        *slot = Some(bridge);
        match response {
            Response::Ok { result } => Ok(result),
            Response::Error { message, layout } => Err(EngineError { message, layout }),
        }
    }
}

struct Bridge {
    _script: tempfile::NamedTempFile,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: JoinHandle<io::Result<Vec<u8>>>,
}

impl Bridge {
    fn spawn(root: &std::path::Path, editor: &str) -> io::Result<Self> {
        let mut script = tempfile::Builder::new().suffix(".mjs").tempfile()?;
        script.write_all(BRIDGE_SOURCE.as_bytes())?;
        let mut child = Command::new("node")
            .arg(script.path())
            .arg(root)
            .arg(editor)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing Node stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing Node stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing Node stderr"))?;
        Ok(Self {
            _script: script,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: tokio::spawn(read_bounded(stderr, STDERR_MAX_BYTES)),
        })
    }

    async fn exchange(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        self.stdin.write_all(input).await?;
        let mut output = Vec::new();
        (&mut self.stdout)
            .take((RESPONSE_MAX_BYTES + 1) as u64)
            .read_until(b'\n', &mut output)
            .await?;
        if output.len() > RESPONSE_MAX_BYTES {
            return Err(io::Error::other("Sketchy engine response exceeds the 64 MiB limit"));
        }
        if output.last() != Some(&b'\n') {
            return Err(self.closed_response_error().await);
        }
        Ok(output)
    }

    async fn closed_response_error(&mut self) -> io::Error {
        match (&mut self.stderr).await {
            Ok(Ok(stderr)) if !stderr.is_empty() => io::Error::other(format!(
                "Node closed its output: {}",
                String::from_utf8_lossy(&stderr).trim()
            )),
            Ok(Err(error)) => error,
            Err(error) => io::Error::other(error),
            _ => io::Error::other("Node closed its output without a complete response"),
        }
    }
}

async fn read_bounded(reader: impl AsyncRead + Unpin, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take((max + 1) as u64).read_to_end(&mut bytes).await?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Sketchy engine output exceeds its byte limit",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
