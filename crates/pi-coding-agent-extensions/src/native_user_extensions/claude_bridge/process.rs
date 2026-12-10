//! The subset of the Agent SDK subprocess protocol used by the bridge.
use super::logging::{self, CliDebug};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_readline::LineBuffer;
use pi_js_compat::{process_env, string::js_trim};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

pub const CLAUDE_MD_EXCLUDES: [&str; 3] = ["**/CLAUDE.md", "**/AGENTS.md", "**/.claude/rules/**"];

pub struct LaunchOptions {
    pub executable: PathBuf,
    pub cli_debug: Option<CliDebug>,
    pub cwd: PathBuf,
    pub model: String,
    pub provider: JsValue,
    pub append: Option<JsString>,
    pub summary_system_prompt: Option<JsString>,
    pub summary: bool,
    pub effort: Option<String>,
    pub resume: Option<String>,
    pub preserve_shared_session: bool,
    pub oauth_token: JsString,
    pub account_profile: Option<String>,
    pub isolated: bool,
    pub mcp_manifest: Option<JsValue>,
}

impl LaunchOptions {
    fn build_command(
        &self,
        env: BTreeMap<String, String>,
        sdk_debug_file: Option<&Path>,
    ) -> Result<Command, CallbackError> {
        let script = [b".js".as_slice(), b".mjs", b".tsx", b".ts", b".jsx"]
            .iter()
            .any(|suffix| self.executable.as_os_str().as_encoded_bytes().ends_with(suffix));
        let mut command = if script {
            let mut command = Command::new("node");
            command.arg(&self.executable);
            command
        } else {
            Command::new(&self.executable)
        };
        command
            .args(self.arguments(sdk_debug_file)?)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(env)
            .env(
                "CLAUDE_CODE_OAUTH_TOKEN",
                self.oauth_token
                    .to_utf8()
                    .map_err(|e| CallbackError::new(e.to_string()))?,
            )
            .env(DISABLE_NONESSENTIAL_TRAFFIC.0, DISABLE_NONESSENTIAL_TRAFFIC.1)
            .env("ENABLE_CLAUDEAI_MCP_SERVERS", "0")
            .env("DISABLE_AUTO_COMPACT", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command)
    }

    fn arguments(&self, sdk_debug_file: Option<&Path>) -> Result<Vec<String>, CallbackError> {
        let mut args = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
        ]
        .map(str::to_owned)
        .to_vec();
        self.append_sdk_arguments(&mut args, sdk_debug_file)?;
        self.append_extra_arguments(&mut args);
        args.extend(["--settings".into(), js_json::stringify_lossless(&self.settings())]);
        Ok(args)
    }

    fn append_sdk_arguments(&self, args: &mut Vec<String>, sdk_debug_file: Option<&Path>) -> Result<(), CallbackError> {
        if let Some(effort) = &self.effort {
            args.extend(["--effort".into(), effort.clone()]);
        }
        if self.summary {
            args.extend(["--max-turns".into(), "1".into(), "--model".into(), self.model.clone()]);
        }
        self.append_debug_arguments(args, sdk_debug_file)?;
        if let Some(resume) = &self.resume {
            args.push(format!("--resume={resume}"));
        }
        self.append_tool_arguments(args);
        if !self.summary {
            args.extend(["--permission-mode".into(), "bypassPermissions".into()]);
        }
        if !self.summary {
            args.push("--include-partial-messages".into());
        }
        if self.isolated {
            args.push("--no-session-persistence".into());
        }
        Ok(())
    }

    fn append_debug_arguments(
        &self,
        args: &mut Vec<String>,
        sdk_debug_file: Option<&Path>,
    ) -> Result<(), CallbackError> {
        let explicit = self.cli_debug.as_ref().and_then(|debug| debug.debug_file.as_deref());
        if let Some(path) = explicit.or(sdk_debug_file) {
            let path = path
                .to_str()
                .ok_or_else(|| CallbackError::new("Invalid Claude debug path"))?;
            args.extend(["--debug-file".into(), path.into()]);
        }
        Ok(())
    }

    fn append_tool_arguments(&self, args: &mut Vec<String>) {
        if self.summary {
            args.extend([
                "--tools".into(),
                "".into(),
                "--setting-sources=".into(),
                "--strict-mcp-config".into(),
            ]);
        } else {
            args.extend(["--tools".into(), "WebSearch".into()]);
        }
    }

    fn append_extra_arguments(&self, args: &mut Vec<String>) {
        if self.summary {
            return;
        }
        if self.model.len() > 1 && self.model.starts_with('-') {
            args.push(format!("--model={}", self.model));
        } else {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if self.provider.get("strictMcpConfig").and_then(JsValue::as_bool) != Some(false) {
            args.push("--strict-mcp-config".into());
        }
        if self.effort.is_some() {
            args.extend(["--thinking-display".into(), "summarized".into()]);
        }
    }

    fn settings(&self) -> JsValue {
        if self.summary {
            return JsValue::object([("autoMemoryEnabled", JsValue::Bool(false))]);
        }
        let mut fields = vec![
            (
                "autoMemoryEnabled",
                JsValue::Bool(
                    self.provider
                        .get("autoMemoryEnabled")
                        .and_then(JsValue::as_bool)
                        .unwrap_or(false),
                ),
            ),
            (
                "claudeMdExcludes",
                JsValue::Array(CLAUDE_MD_EXCLUDES.map(|v| JsValue::String(v.into())).to_vec()),
            ),
        ];
        fields.push(("includeGitInstructions", JsValue::Bool(false)));
        JsValue::object(fields)
    }

    fn initialize(&self) -> JsValue {
        let mut request = vec![("subtype", JsValue::String("initialize".into()))];
        if !self.summary {
            request.push((
                "hooks",
                js_json::parse_lossless(r#"{"PostToolBatch":[{"hookCallbackIds":["hook_0"]}]}"#)
                    .expect("static hook JSON"),
            ));
            if let Some(manifest) = &self.mcp_manifest {
                request.push((
                    "sdkMcpServers",
                    JsValue::Array(vec![JsValue::String("custom-tools".into())]),
                ));
                request.push((
                    "sdkMcpServerManifests",
                    JsValue::object([("custom-tools", manifest.clone())]),
                ));
            }
        }
        if let Some(append) = &self.append {
            request.push(("appendSystemPrompt", JsValue::String(append.clone())));
        }
        if self.summary {
            let system = self.summary_system_prompt.clone().unwrap_or_default();
            request.push(("systemPrompt", JsValue::Array(vec![JsValue::String(system)])));
        }
        if self.summary {
            request.push(("skills", JsValue::Array(Vec::new())));
        }
        JsValue::object([
            ("request_id", JsValue::String("1".into())),
            ("type", JsValue::String("control_request".into())),
            ("request", JsValue::object(request)),
        ])
    }
}

// SDK fT and ProcessTransport.initialize: preserve caller values except Node/debug plumbing.
/// Bridge activation sets this on its own process.env (index.ts:2891), so every
/// Claude Code child it spawns inherits it.
pub const DISABLE_NONESSENTIAL_TRAFFIC: (&str, &str) = ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");

fn sdk_environment() -> BTreeMap<String, String> {
    let mut env: BTreeMap<_, _> = process_env::vars().into_iter().collect();
    for (key, value) in [
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-ts"),
        ("CLAUDE_AGENT_SDK_VERSION", "0.3.293"),
    ] {
        if env.get(key).is_none_or(String::is_empty) {
            env.insert(key.into(), value.into());
        }
    }
    let session_state = "CLAUDE_CODE_SDK_READS_SESSION_STATE";
    if !env.keys().any(|key| key.eq_ignore_ascii_case(session_state)) {
        env.insert(session_state.into(), "1".into());
    }
    env.remove("NODE_OPTIONS");
    env.remove("DEBUG");
    if env.get("DEBUG_CLAUDE_AGENT_SDK").is_some_and(|value| {
        let value = js_trim(value);
        ["1", "true", "yes", "on"]
            .iter()
            .any(|flag| value.eq_ignore_ascii_case(flag))
    }) {
        env.insert("DEBUG".into(), "1".into());
    }
    env
}

async fn collect_child_stderr(
    mut stderr: ChildStderr,
    bridge_debug: Option<CliDebug>,
    sdk_debug_file: Option<&Path>,
) -> std::io::Result<String> {
    let mut text = String::new();
    let mut decoder = pi_js_compat::text_decoder::Utf8StreamDecoder::new();
    let mut bytes = [0; 4096];
    loop {
        let count = stderr.read(&mut bytes).await?;
        let chunk = if count == 0 {
            decoder.finish()
        } else {
            decoder.decode(&bytes[..count])
        };
        if !chunk.is_empty()
            && let Some(path) = sdk_debug_file
        {
            logging::append_sdk_debug_line(path, &chunk);
        }
        if let Some(debug) = &bridge_debug {
            debug
                .stderr(&chunk)
                .map_err(|e| std::io::Error::other(encode_node_utf8(&e.message)))?;
        }
        text.push_str(&chunk);
        if count == 0 {
            return Ok(text);
        }
    }
}

struct ClaudeStdout {
    pipe: ChildStdout,
    lines: LineBuffer,
    ready: std::vec::IntoIter<String>,
}

impl ClaudeStdout {
    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        let mut bytes = [0; 4096];
        loop {
            if let Some(line) = self.ready.next() {
                return Ok(Some(line));
            }
            let count = self.pipe.read(&mut bytes).await?;
            if count == 0 {
                let lines = std::mem::take(&mut self.lines).finish();
                return Ok(lines.into_iter().next());
            }
            self.lines.feed(&bytes[..count], None);
            self.ready = self.lines.take_completed_lines().into_iter();
        }
    }
}

fn take_child_pipes(
    child: &mut Child,
) -> Result<(ChildStdin, tokio::process::ChildStdout, tokio::process::ChildStderr), CallbackError> {
    let input = child
        .stdin
        .take()
        .ok_or_else(|| CallbackError::new("Claude stdin unavailable"))?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| CallbackError::new("Claude stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CallbackError::new("Claude stderr unavailable"))?;
    Ok((input, output, stderr))
}

pub struct ClaudeProcess {
    child: Child,
    input: Option<ChildStdin>,
    output: ClaudeStdout,
    stderr: Option<tokio::task::JoinHandle<Result<String, std::io::Error>>>,
    sdk_debug_file: Option<&'static Path>,
}

impl ClaudeProcess {
    pub fn spawn_child(options: &LaunchOptions) -> Result<Self, CallbackError> {
        let env = sdk_environment();
        let sdk_debug_file = logging::sdk_debug_file(&env)?;
        let mut command = options.build_command(env, sdk_debug_file)?;
        if let Some(path) = sdk_debug_file {
            logging::log_sdk_spawn(path, command.as_std());
        }
        let mut child = command
            .spawn()
            .map_err(|e| CallbackError::new(format!("Failed to spawn Claude Code: {e}")))?;
        let (input, output, stderr) = take_child_pipes(&mut child)?;
        let stderr = tokio::spawn(collect_child_stderr(stderr, options.cli_debug.clone(), sdk_debug_file));
        Ok(Self {
            child,
            input: Some(input),
            output: ClaudeStdout {
                pipe: output,
                lines: LineBuffer::default(),
                ready: Default::default(),
            },
            stderr: Some(stderr),
            sdk_debug_file,
        })
    }

    pub async fn initialize(&mut self, options: &LaunchOptions) -> Result<(), CallbackError> {
        self.write(&options.initialize()).await?;
        loop {
            let frame = self
                .read()
                .await?
                .ok_or_else(|| CallbackError::new("Claude Code closed before initialize"))?;
            if super::stream::string(&frame, "type") == "control_response" {
                let response = frame.get("response").unwrap_or(&pi_js_compat::js_json::JS_NULL);
                if super::stream::string(response, "subtype") == "error" {
                    return Err(CallbackError::new(super::stream::string(response, "error")));
                }
                break;
            }
        }
        Ok(())
    }

    pub async fn write(&mut self, frame: &JsValue) -> Result<(), CallbackError> {
        let mut line = js_json::stringify_lossless(frame);
        line.push('\n');
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| CallbackError::new("Claude Code stdin: already closed"))?;
        input
            .write_all(line.as_bytes())
            .await
            .map_err(|e| CallbackError::new(format!("Claude Code stdin: {e}")))?;
        input
            .flush()
            .await
            .map_err(|e| CallbackError::new(format!("Claude Code stdin: {e}")))
    }

    pub async fn write_control_reply(&mut self, frame: &JsValue) -> Result<(), CallbackError> {
        // The SDK can settle callbacks after endInput, when no reply can reach the CLI.
        if self.input.is_some() {
            self.write(frame).await?;
        }
        Ok(())
    }

    pub async fn read(&mut self) -> Result<Option<JsValue>, CallbackError> {
        while let Some(line) = self
            .output
            .read_line()
            .await
            .map_err(|e| CallbackError::new(format!("Claude Code stdout: {e}")))?
        {
            // SDK ProcessTransport.readMessages skips wrapper banners and blank lines.
            if js_trim(&line).is_empty() {
                continue;
            }
            if let Ok(frame) = js_json::parse_lossless(line.as_str()) {
                return Ok(Some(frame));
            }
            if let Some(path) = self.sdk_debug_file {
                logging::append_sdk_debug_line(path, &format!("Non-JSON stdout: {line}"));
            }
        }
        Ok(None)
    }

    pub fn end_input(&mut self) {
        // Every write flushes. Dropping the pipe sends EOF without closing stdout.
        self.input = None;
    }

    pub async fn close(&mut self) -> Result<(), CallbackError> {
        self.end_input();
        let status = self.child.wait().await.map_err(|e| CallbackError::new(e.to_string()))?;
        let stderr = self.read_stderr().await?;
        if !status.success() {
            return Err(CallbackError::new(format!(
                "Claude Code process exited with code {}{}",
                status.code().unwrap_or(1),
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                }
            )));
        }
        Ok(())
    }

    pub async fn terminate(&mut self) -> Result<(), CallbackError> {
        self.child.kill().await.map_err(|e| CallbackError::new(e.to_string()))?;
        if self.stderr.is_some() {
            self.read_stderr().await?;
        }
        Ok(())
    }

    async fn read_stderr(&mut self) -> Result<String, CallbackError> {
        let task = self
            .stderr
            .as_mut()
            .ok_or_else(|| CallbackError::new("Claude stderr already consumed"))?;
        let result = task.await;
        self.stderr = None;
        result
            .map_err(|e| CallbackError::new(e.to_string()))?
            .map_err(|e| CallbackError::new(e.to_string()))
    }

    pub async fn cancel(&mut self) -> Result<(), CallbackError> {
        // The SDK starts interrupt without awaiting it, then closes the query.
        // Do not let a full stdin pipe prevent that close from reaping the child.
        tokio::select! {
            biased;
            _ = self.interrupt() => {},
            _ = std::future::ready(()) => {},
        }
        self.terminate().await
    }

    pub async fn interrupt(&mut self) -> Result<(), CallbackError> {
        self.write(
            &js_json::parse_lossless(
                r#"{"type":"control_request","request_id":"interrupt","request":{"subtype":"interrupt"}}"#,
            )
            .expect("static interrupt JSON"),
        )
        .await
    }
}

/// SDK `query()` with a string prompt writes this record (sdk.mjs:142 `mT`).
pub fn string_prompt_message(text: JsString) -> JsValue {
    JsValue::object([
        ("type", JsValue::String("user".into())),
        ("session_id", JsValue::String("".into())),
        (
            "message",
            JsValue::object([
                ("role", JsValue::String("user".into())),
                (
                    "content",
                    JsValue::Array(vec![JsValue::object([
                        ("type", JsValue::String("text".into())),
                        ("text", JsValue::String(text)),
                    ])]),
                ),
            ]),
        ),
        ("parent_tool_use_id", JsValue::Null),
    ])
}

pub fn user_message(content: JsValue, steer: bool) -> JsValue {
    let mut fields = vec![
        ("type", JsValue::String("user".into())),
        (
            "message",
            JsValue::object([("role", JsValue::String("user".into())), ("content", content)]),
        ),
        ("parent_tool_use_id", JsValue::Null),
    ];
    if steer {
        fields.push(("priority", JsValue::String("next".into())));
    }
    JsValue::object(fields)
}
