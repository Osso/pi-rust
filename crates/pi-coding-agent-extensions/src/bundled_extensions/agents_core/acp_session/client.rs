//! JSON-RPC over the stdin and stdout of an Agent Client Protocol program, one object per line.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const EXIT_WAIT: Duration = Duration::from_secs(5);
const STDERR_TAIL_BYTES: usize = 2_000;
const AUTHENTICATION_REQUIRED: i64 = -32_000;
const METHOD_NOT_FOUND: i64 = -32_601;

pub(super) enum Incoming {
    Response { id: u64, result: Result<Value, JsString> },
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
}

pub(super) struct AcpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
}

impl AcpClient {
    pub(super) fn spawn(command: &[String], cwd: &JsString) -> Result<Self, JsString> {
        let (program, args) = command.split_first().ok_or("The acp command is empty")?;
        let mut process = Command::new(program);
        process
            .args(args)
            .current_dir(encode_node_utf8(cwd))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Its own group lets close_agent also stop the commands that the program started.
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process
            .spawn()
            .map_err(|error| JsString::from(format!("Could not start {program}: {error}")))?;
        let stdin = child.stdin.take().ok_or("ACP stdin is missing")?;
        let stdout = child.stdout.take().ok_or("ACP stdout is missing")?;
        let stderr = child.stderr.take().ok_or("ACP stderr is missing")?;
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(keep_tail(stderr, Arc::clone(&stderr_tail)));
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            stderr_tail,
            next_id: 0,
        })
    }

    pub(super) async fn send_request(&mut self, method: &str, params: Value) -> Result<u64, JsString> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    /// Sends a request and waits for its response; for the start, when nothing else needs an answer.
    pub(super) async fn call(&mut self, method: &str, params: Value) -> Result<Value, JsString> {
        let expected = self.send_request(method, params).await?;
        loop {
            match self.next().await? {
                Incoming::Response { id, result } if id == expected => return result,
                Incoming::Request { id, method, .. } => self.reject_request(id, &method).await?,
                Incoming::Response { .. } | Incoming::Notification { .. } => {}
            }
        }
    }

    pub(super) async fn notify(&mut self, method: &str, params: Value) -> Result<(), JsString> {
        self.write(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await
    }

    pub(super) async fn respond(&mut self, id: Value, result: Value) -> Result<(), JsString> {
        self.write(json!({"jsonrpc":"2.0","id":id,"result":result})).await
    }

    pub(super) async fn reject_request(&mut self, id: Value, method: &str) -> Result<(), JsString> {
        let error = json!({"code":METHOD_NOT_FOUND,"message":format!("{method} is not supported")});
        self.write(json!({"jsonrpc":"2.0","id":id,"error":error})).await
    }

    pub(super) async fn next(&mut self) -> Result<Incoming, JsString> {
        let line = self
            .stdout
            .next_line()
            .await
            .map_err(|error| JsString::from(format!("Could not read from the ACP program: {error}")))?;
        let Some(line) = line else {
            return Err(self.exit_error().await);
        };
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| JsString::from(format!("The ACP program sent invalid JSON: {error}")))?;
        read_incoming(message)
    }

    /// Stops the program and everything in its process group.
    pub(super) async fn stop(&mut self) -> Result<(), JsString> {
        self.kill_group();
        match tokio::time::timeout(EXIT_WAIT, self.child.wait()).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(JsString::from(format!("Could not stop the ACP program: {error}"))),
            Err(_) => Err("The ACP program did not stop within 5 seconds".into()),
        }
    }

    fn kill_group(&self) {
        // The ID is absent after the process was reaped, so a reused ID is never killed.
        if let Some(pid) = self.child.id() {
            crate::utils::shell::kill_process_tree(pid);
        }
    }

    async fn write(&mut self, message: Value) -> Result<(), JsString> {
        let line = format!("{message}\n");
        if self.stdin.write_all(line.as_bytes()).await.is_err() {
            return Err(self.exit_error().await);
        }
        Ok(())
    }

    async fn exit_error(&mut self) -> JsString {
        let status = match tokio::time::timeout(EXIT_WAIT, self.child.wait()).await {
            Ok(Ok(status)) => status.to_string(),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "output closed, process still running".to_owned(),
        };
        let tail = self
            .stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tail = String::from_utf8_lossy(&tail).trim().to_owned();
        JsString::from(format!(
            "The ACP program ended before its turn was complete ({status}). {tail}"
        ))
        .trim()
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        self.kill_group();
    }
}

async fn keep_tail(mut stderr: tokio::process::ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut buffer = [0_u8; 1024];
    while let Ok(read @ 1..) = stderr.read(&mut buffer).await {
        let mut tail = tail.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tail.extend_from_slice(&buffer[..read]);
        let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
        tail.drain(..excess);
    }
}

fn read_incoming(mut message: Value) -> Result<Incoming, JsString> {
    let params = message["params"].take();
    if let Some(method) = message["method"].as_str().map(str::to_owned) {
        return Ok(match message["id"].take() {
            Value::Null => Incoming::Notification { method, params },
            id => Incoming::Request { id, method, params },
        });
    }
    let id = message["id"]
        .as_u64()
        .ok_or("The ACP program sent a message without a method or a known ID")?;
    let result = match message.get("error") {
        Some(error) => Err(describe_error(error)),
        None => Ok(message["result"].take()),
    };
    Ok(Incoming::Response { id, result })
}

fn describe_error(error: &Value) -> JsString {
    let text = JsString::from(error["message"].as_str().unwrap_or("unknown error"));
    let code = error["code"].as_i64().unwrap_or_default();
    if code == AUTHENTICATION_REQUIRED {
        return js_format!(
            "{}. The user must log in to the ACP program on this host (Antigravity: agy acp --login).",
            text
        );
    }
    js_format!("The ACP program returned error {}: {}", code.to_string(), text)
}
