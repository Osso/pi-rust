//! Bash execution with streaming and truncation (`core/bash-executor.ts`).

use crate::utils::paths::node_join;
use std::fs::File;
use std::io::Write;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use pi_agent_core::agent::ToolError;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::text_decoder::Utf8StreamDecoder;

use crate::core::tools::bash::{BashExecOptions, BashOperationError, BashOperations};
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, truncate_tail};
use crate::utils::ansi::{split_incomplete_ansi_suffix, strip_ansi};
use crate::utils::shell::sanitize_binary_output;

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
                env: None,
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
    runtime: tokio::runtime::Handle,
}

struct CollectorState {
    on_chunk: Option<BashChunkCallback>,
    output_chunks: Vec<JsString>,
    output_bytes: usize,
    total_bytes: usize,
    temp_file_path: Option<JsString>,
    temp_file: SpillFile,
    pending_error: Option<Box<NativeNodeError>>,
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
            runtime: tokio::runtime::Handle::current(),
            state: Arc::new(std::sync::Mutex::new(CollectorState {
                on_chunk,
                output_chunks: Vec::new(),
                output_bytes: 0,
                total_bytes: 0,
                temp_file_path: None,
                temp_file: SpillFile::Absent,
                pending_error: None,
                decoder: Utf8StreamDecoder::new(),
                pending_ansi: JsString::default(),
            })),
        }
    }

    fn push(&self, data: &[u8]) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        let (text, on_chunk, error) = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.total_bytes += data.len();
            let decoded = JsString::from(state.decoder.decode(data));
            let raw_text = state.pending_ansi.clone() + decoded;
            let (complete, pending) = split_incomplete_ansi_suffix(&raw_text)
                .map_err(|error| pi_js_compat::callback_error::CallbackError::new(error.to_string()))?;
            state.pending_ansi = pending;
            let text = sanitize_binary_output(&strip_ansi(&complete)).replace("\r", "");
            state.append_text(&text);
            let on_chunk = if text.is_empty() { None } else { state.on_chunk.clone() };
            (text, on_chunk, state.pending_error.take())
        };
        let callback_result = match on_chunk {
            Some(on_chunk) => on_chunk(&text),
            None => Ok(()),
        };
        defer_spill_error(error, &self.runtime);
        callback_result
    }

    fn finish(&self, signal: Option<&AbortSignal>, exit_code: Option<f64>) -> Result<BashResult, ToolError> {
        self.flush_output()?;
        let (result, error) = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let full_output = JsString::join(&state.output_chunks, "");
            let truncation = truncate_tail(full_output.clone(), TruncationOptions::default());
            if truncation.truncated {
                state.ensure_temp_file();
            }
            state.close_temp_file();
            let cancelled = signal.is_some_and(AbortSignal::aborted);
            let result = BashResult {
                output: if truncation.truncated {
                    truncation.content
                } else {
                    full_output
                },
                exit_code: if cancelled { None } else { exit_code },
                cancelled,
                truncated: truncation.truncated,
                full_output_path: state.temp_file_path.clone(),
            };
            (result, state.pending_error.take())
        };
        defer_spill_error(error, &self.runtime);
        Ok(result)
    }

    fn flush_output(&self) -> Result<(), ToolError> {
        let (text, on_chunk, error) = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let decoded = JsString::from(state.decoder.finish());
            let raw_text = state.pending_ansi.clone() + decoded;
            state.pending_ansi = JsString::default();
            let text = sanitize_binary_output(&strip_ansi(&raw_text)).replace("\r", "");
            state.append_text(&text);
            let on_chunk = if text.is_empty() { None } else { state.on_chunk.clone() };
            (text, on_chunk, state.pending_error.take())
        };
        let callback_result = match on_chunk {
            Some(on_chunk) => on_chunk(&text),
            None => Ok(()),
        };
        defer_spill_error(error, &self.runtime);
        callback_result.map_err(|error| ToolError::new(error.message))
    }

    fn close(&self) {
        let error = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.close_temp_file();
            state.pending_error.take()
        };
        defer_spill_error(error, &self.runtime);
    }
}

impl CollectorState {
    fn append_text(&mut self, text: &JsString) {
        if text.is_empty() {
            return;
        }
        if self.total_bytes > DEFAULT_MAX_BYTES {
            self.ensure_temp_file();
        }
        self.write_temp_file(text);
        self.output_bytes += text.len();
        self.output_chunks.push(text.clone());
        while self.output_chunks.len() > 1 {
            let Some(first) = self.output_chunks.first() else {
                break;
            };
            if self.output_bytes - first.len() < DEFAULT_MAX_BYTES * 2 {
                break;
            }
            let removed = self.output_chunks.remove(0);
            self.output_bytes -= removed.len();
        }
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
        match File::create(encode_node_utf8(&path)) {
            Ok(file) => self.temp_file = SpillFile::Open(file),
            Err(error) => {
                self.temp_file = SpillFile::Failed;
                self.pending_error = Some(Box::new(NativeNodeError::from(
                    pi_js_compat::node_fs::node_fs_error_record(&error, "open", &path),
                )));
                return;
            }
        }
        let chunks = std::mem::take(&mut self.output_chunks);
        for chunk in &chunks {
            self.write_temp_file(chunk);
        }
        self.output_chunks = chunks;
    }

    fn write_temp_file(&mut self, text: &JsString) {
        let error = match &mut self.temp_file {
            SpillFile::Open(file) => file.write_all(encode_node_utf8(text).as_bytes()).err(),
            SpillFile::Closed => {
                self.temp_file = SpillFile::Failed;
                self.pending_error = Some(Box::new(NativeNodeError::from_node_constructor(
                    NativeErrorClass::Error,
                    "ERR_STREAM_WRITE_AFTER_END",
                    "write after end",
                )));
                return;
            }
            SpillFile::Absent | SpillFile::Failed => return,
        };
        if let Some(error) = error {
            self.pending_error = Some(Box::new(NativeNodeError::from(
                pi_js_compat::node_fs::node_file_write_error_record(&error),
            )));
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
        match nix::unistd::close(file).map_err(std::io::Error::from) {
            Ok(()) => self.temp_file = SpillFile::Closed,
            Err(error) => {
                self.temp_file = SpillFile::Failed;
                self.pending_error = Some(Box::new(NativeNodeError::from(
                    pi_js_compat::node_fs::node_fs_error_record(&error, "close", &JsString::default()),
                )));
            }
        }
    }
}

fn defer_spill_error(error: Option<Box<NativeNodeError>>, runtime: &tokio::runtime::Handle) {
    if let Some(error) = error {
        let slot = Arc::new(std::sync::Mutex::new(Some(error)));
        crate::utils::uncaught::defer_native_error(slot, runtime);
    }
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
