//! Bash execution with streaming and truncation (`core/bash-executor.ts`).

use crate::utils::paths::node_join;
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use pi_agent_core::agent::ToolError;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::text_decoder::Utf8StreamDecoder;

use crate::core::tools::bash::{BashExecOptions, BashOperationError, BashOperations};
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, truncate_tail};
use crate::utils::ansi::{for_each_ansi_free_span, split_incomplete_ansi_suffix};
use crate::utils::private_paths::create_private_file;
use crate::utils::secret_filter::{SecretFilter, SecretStreamFilter};
use crate::utils::shell::is_shell_display_unit;

/// Streaming chunk callback.
pub type BashChunkCallback =
    Arc<dyn Fn(&JsString) -> Result<(), pi_js_compat::callback_error::CallbackError> + Send + Sync>;

/// `BashExecutorOptions`.
#[derive(Clone, Default)]
pub struct BashExecutorOptions {
    /// Callback for streaming output chunks (already sanitized).
    pub on_chunk: Option<BashChunkCallback>,
    /// Cancellation token mapped from `AbortSignal`.
    pub signal: Option<AbortSignal>,
}

/// `BashResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashResult {
    /// Combined stdout + stderr output (sanitized, possibly truncated).
    pub output: JsString,
    /// JavaScript-number exit code; `None` when killed or cancelled.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    pub exit_code: Option<f64>,
    pub cancelled: bool,
    pub truncated: bool,
    /// Temp file containing the full output when it exceeded the truncation threshold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_output_path: Option<JsString>,
}

/// `executeBashWithOperations`.
pub async fn execute_bash_with_operations(
    command: &JsString,
    cwd: &JsString,
    operations: Arc<dyn BashOperations>,
    options: &BashExecutorOptions,
) -> Result<BashResult, BashOperationError> {
    execute_bash_with_environment(command, cwd, operations, options, None).await
}

/// Execute a user shell command with the current Pi session's display labels and computer use flag.
pub async fn execute_user_bash_with_operations(
    command: &JsString,
    cwd: &JsString,
    operations: Arc<dyn BashOperations>,
    options: &BashExecutorOptions,
    session_id: JsString,
    computer_use: bool,
) -> Result<BashResult, BashOperationError> {
    let mut env = operations.load_user_environment()?;
    env.extend(crate::utils::shell::tool_context_env(
        session_id,
        "user_bash",
        computer_use,
    ));
    execute_bash_with_environment(command, cwd, operations, options, Some(env)).await
}

async fn execute_bash_with_environment(
    command: &JsString,
    cwd: &JsString,
    operations: Arc<dyn BashOperations>,
    options: &BashExecutorOptions,
    env: Option<indexmap::IndexMap<JsString, Option<JsString>>>,
) -> Result<BashResult, BashOperationError> {
    let collector = OutputCollector::new(options.on_chunk.clone());
    let on_data: crate::core::tools::bash::BashDataCallback = {
        let collector = collector.clone();
        Arc::new(move |data: &[u8]| collector.push(data))
    };
    let result = operations
        .exec(
            command,
            cwd,
            BashExecOptions {
                on_data,
                signal: options.signal.clone(),
                timeout: None,
                env,
                detach: None,
            },
        )
        .await;
    match result {
        Ok(result) => collector
            .finish(options.signal.as_ref(), result.exit_code)
            .map_err(BashOperationError::from),
        Err(_) if options.signal.as_ref().is_some_and(AbortSignal::aborted) => collector
            .finish(options.signal.as_ref(), None)
            .map_err(BashOperationError::from),
        Err(error) => {
            collector.close();
            Err(error)
        }
    }
}

#[derive(Clone)]
struct OutputCollector {
    state: Arc<std::sync::Mutex<CollectorState>>,
}

struct CollectorState {
    on_chunk: Option<BashChunkCallback>,
    output_chunks: VecDeque<JsString>,
    retained_units: usize,
    total_bytes: usize,
    temp_file_path: Option<JsString>,
    temp_file: SpillFile,
    secrets: SecretStreamFilter,
    decoder: Utf8StreamDecoder,
    pending_ansi: JsString,
}

enum SpillFile {
    Absent,
    Open(File),
    Closed,
    Failed,
}

impl OutputCollector {
    fn new(on_chunk: Option<BashChunkCallback>) -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(CollectorState {
                on_chunk,
                output_chunks: VecDeque::new(),
                retained_units: 0,
                total_bytes: 0,
                temp_file_path: None,
                temp_file: SpillFile::Absent,
                secrets: SecretStreamFilter::new(SecretFilter::from_environment()),
                decoder: Utf8StreamDecoder::new(),
                pending_ansi: JsString::default(),
            })),
        }
    }

    fn push(&self, data: &[u8]) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        let notification = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.total_bytes += data.len();
            let data = state.secrets.push(data);
            let decoded = JsString::from(state.decoder.decode(&data));
            let raw_text = state.pending_ansi.clone() + decoded;
            let (complete, pending) = split_incomplete_ansi_suffix(&raw_text)
                .map_err(|error| pi_js_compat::callback_error::CallbackError::new(error.to_string()))?;
            state.pending_ansi = pending;
            state.append_output(&complete)
        };
        match notification {
            Some((on_chunk, text)) => on_chunk(&text),
            None => Ok(()),
        }
    }

    fn finish(&self, signal: Option<&AbortSignal>, exit_code: Option<f64>) -> Result<BashResult, ToolError> {
        self.flush_output()?;
        let result = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let truncation = truncate_tail(state.retained_output(), TruncationOptions::default());
            if truncation.truncated {
                state.ensure_temp_file();
            }
            state.close_temp_file();
            let cancelled = signal.is_some_and(AbortSignal::aborted);
            BashResult {
                output: truncation.content,
                exit_code: if cancelled { None } else { exit_code },
                cancelled,
                truncated: truncation.truncated,
                full_output_path: if matches!(&state.temp_file, SpillFile::Failed) {
                    None
                } else {
                    state.temp_file_path.clone()
                },
            }
        };
        Ok(result)
    }

    fn flush_output(&self) -> Result<(), ToolError> {
        let notification = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let kept_back = state.secrets.finish();
            let decoded = JsString::from(state.decoder.decode(&kept_back) + &state.decoder.finish());
            let raw_text = std::mem::take(&mut state.pending_ansi) + decoded;
            state.append_output(&raw_text)
        };
        match notification {
            Some((on_chunk, text)) => on_chunk(&text).map_err(|error| ToolError::new(error.message)),
            None => Ok(()),
        }
    }

    fn close(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .close_temp_file();
    }
}

impl CollectorState {
    fn append_output(&mut self, raw: &JsString) -> Option<(BashChunkCallback, JsString)> {
        let mut units = Vec::new();
        for_each_ansi_free_span(raw, |span| {
            units.extend(
                span.iter()
                    .copied()
                    .filter(|&unit| unit != 0x0d && is_shell_display_unit(unit)),
            );
        });
        if units.is_empty() {
            return None;
        }
        let text = JsString::from_utf16(units);
        if self.total_bytes > DEFAULT_MAX_BYTES {
            self.ensure_temp_file();
        }
        self.write_temp_file(&text);
        let notification = self.on_chunk.as_ref().map(|callback| (callback.clone(), text.clone()));
        self.retain_chunk(text);
        notification
    }

    fn retain_chunk(&mut self, text: JsString) {
        self.retained_units += text.len();
        self.output_chunks.push_back(text);
        while let Some(first) = self.output_chunks.front() {
            let remaining = self.retained_units - first.len();
            if remaining < DEFAULT_MAX_BYTES * 2 {
                break;
            }
            self.output_chunks.pop_front();
            self.retained_units = remaining;
        }
    }

    fn retained_output(&self) -> JsString {
        let mut units = Vec::with_capacity(self.retained_units);
        for chunk in &self.output_chunks {
            units.extend_from_slice(chunk.units());
        }
        JsString::from_utf16(units)
    }

    fn ensure_temp_file(&mut self) {
        if self.temp_file_path.is_some() {
            return;
        }
        let path = node_join(
            pi_js_compat::node_os::tmpdir(),
            format!("pi-bash-{}.log", random_hex_8()),
        );
        self.temp_file_path = Some(path.clone());
        if let Ok(file) = create_private_file(encode_node_utf8(&path)) {
            self.temp_file = SpillFile::Open(file)
        } else {
            self.temp_file = SpillFile::Failed;
            return;
        }
        let chunks = std::mem::take(&mut self.output_chunks);
        for chunk in &chunks {
            self.write_temp_file(chunk);
        }
        self.output_chunks = chunks;
    }

    fn write_temp_file(&mut self, text: &JsString) {
        let write_failed = match &mut self.temp_file {
            SpillFile::Open(file) => file.write_all(encode_node_utf8(text).as_bytes()).is_err(),
            SpillFile::Closed => {
                self.temp_file = SpillFile::Failed;
                return;
            }
            SpillFile::Absent | SpillFile::Failed => return,
        };
        if write_failed {
            self.close_temp_file();
            self.temp_file = SpillFile::Failed;
        }
    }

    fn close_temp_file(&mut self) {
        let state = std::mem::replace(&mut self.temp_file, SpillFile::Absent);
        let SpillFile::Open(file) = state else {
            self.temp_file = state;
            return;
        };
        match close_spill_file(file) {
            Ok(()) => self.temp_file = SpillFile::Closed,
            Err(_) => self.temp_file = SpillFile::Failed,
        }
    }
}

#[cfg(unix)]
fn close_spill_file(file: File) -> std::io::Result<()> {
    nix::unistd::close(file).map_err(std::io::Error::from)
}

/// Safe Rust cannot observe a Windows `CloseHandle` failure; dropping the file closes the handle.
#[cfg(windows)]
fn close_spill_file(file: File) -> std::io::Result<()> {
    drop(file);
    Ok(())
}

fn random_hex_8() -> String {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).expect("OS random source must be available");
    let mut hex = String::with_capacity(16);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}
