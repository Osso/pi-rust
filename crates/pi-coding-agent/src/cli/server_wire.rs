//! JSONL framing for `coding-agent/src/cli/server-wire.ts`.

use std::fmt;
use std::path::PathBuf;

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};

/// Maximum encoded server frame size, matching the frozen 64 MiB boundary.
pub const MAX_FRAME_BYTES: usize = 64 * 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerWireError {
    RuntimeDirectoryRequired,
    OutputBufferTooLarge,
    FrameTooLarge,
}

impl fmt::Display for ServerWireError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::RuntimeDirectoryRequired => "XDG_RUNTIME_DIR is required for pi server",
            Self::OutputBufferTooLarge => "Output buffer exceeds 64 MiB",
            Self::FrameTooLarge => "Frame exceeds 64 MiB",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ServerWireError {}

/// Resolves the server host ID from the override or the local hostname.
pub fn server_host_id() -> JsString {
    pi_js_compat::process_env::get_native("PI_SERVER_HOST_ID")
        .filter(|host_id| !host_id.is_empty())
        .unwrap_or_else(|| pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str()))
}

/// Resolves `$XDG_RUNTIME_DIR/pi/server.sock`.
pub fn socket_path() -> Result<PathBuf, ServerWireError> {
    let runtime_directory = pi_js_compat::process_env::get_native("XDG_RUNTIME_DIR")
        .filter(|directory| !directory.is_empty())
        .ok_or(ServerWireError::RuntimeDirectoryRequired)?;
    Ok(PathBuf::from(encode_node_utf8(&runtime_directory))
        .join("pi")
        .join("server.sock"))
}

/// Returns the message carried by a native error.
pub fn error_message(error: &dyn std::error::Error) -> String {
    error.to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub enum DecodedFrame {
    Object(JsValue),
    Invalid(JsString),
}

#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffered: Vec<u8>,
}

impl FrameDecoder {
    /// Decodes every complete JSONL record in this byte chunk and retains an incomplete tail.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<DecodedFrame>, ServerWireError> {
        let mut decoded = Vec::new();
        let mut remaining = chunk;

        while let Some(newline) = remaining.iter().position(|byte| *byte == b'\n') {
            self.buffered.extend_from_slice(&remaining[..newline]);
            self.check_frame_size()?;
            decoded.extend(self.decode_buffered_line());
            remaining = &remaining[newline + 1..];
        }

        self.buffered.extend_from_slice(remaining);
        self.check_frame_size()?;
        Ok(decoded)
    }

    fn check_frame_size(&self) -> Result<(), ServerWireError> {
        if self.buffered.len() > MAX_FRAME_BYTES {
            return Err(ServerWireError::FrameTooLarge);
        }
        Ok(())
    }

    fn decode_buffered_line(&mut self) -> Option<DecodedFrame> {
        if self.buffered.last() == Some(&b'\r') {
            self.buffered.pop();
        }
        let line = String::from_utf8_lossy(&self.buffered);
        if JsString::from(line.as_ref()).trim().is_empty() {
            self.buffered.clear();
            return None;
        }
        let decoded = match parse_lossless(line.as_ref()) {
            Ok(value @ JsValue::Object(_)) => DecodedFrame::Object(value),
            _ => DecodedFrame::Invalid(JsString::from(line.as_ref())),
        };
        self.buffered.clear();
        Some(decoded)
    }
}

/// Encodes one JSON object and its newline, retaining JSON string contents as UTF-16 escapes.
pub fn encode_frame(frame: &JsValue) -> Result<String, ServerWireError> {
    let line = stringify_lossless(frame);
    if line.len() + 1 > MAX_FRAME_BYTES {
        return Err(ServerWireError::OutputBufferTooLarge);
    }
    Ok(format!("{line}\n"))
}
