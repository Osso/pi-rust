//! `RpcClientError` and child-process exit details.

use super::*;

/// Lossless RPC error message/value; `Display` encodes only at the OS UTF-8 boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcClientError {
    Native(Box<pi_js_compat::node_error::NativeNodeError>),
    AlreadyStartedOrStopping,
    StoppedDuringStartup {
        stderr: String,
    },
    ProcessExited {
        code: Option<i32>,
        signal: Option<i32>,
        stderr: String,
    },
    ProcessError {
        message: JsString,
        stderr: String,
    },
    StdinError {
        message: String,
        stderr: String,
    },
    StdinNotWritable {
        stderr: String,
    },
    NotStarted,
    Stopping {
        stderr: String,
    },
    PreviousStopFailed {
        message: JsString,
    },
    Stopped {
        stderr: String,
    },
    RequestTimeout {
        command: String,
        stderr: String,
    },
    StopFailed {
        stderr: String,
    },
    IdleTimeout {
        stderr: String,
    },
    CollectTimeout {
        stderr: String,
    },
    CommandFailed {
        message: JsString,
    },
    MissingData {
        command: String,
    },
    InvalidData {
        command: String,
        message: String,
    },
    TypeError {
        message: JsString,
    },
    Serialize {
        message: String,
    },
}

impl RpcClientError {
    pub fn name(&self) -> JsString {
        match self {
            Self::Native(error) => error.name.clone(),
            Self::TypeError { .. } => "TypeError".into(),
            _ => "Error".into(),
        }
    }

    pub fn message(&self) -> JsString {
        match self {
            Self::Native(error) => error.message.clone(),
            Self::CommandFailed { message } | Self::TypeError { message } => message.clone(),
            Self::AlreadyStartedOrStopping => "Client already started or stopping".into(),
            Self::NotStarted => "Client not started".into(),
            Self::StoppedDuringStartup { stderr } => {
                format!("RPC client stopped during startup. Stderr: {stderr}").into()
            }
            Self::ProcessExited { code, signal, stderr } => format!(
                "Agent process exited (code={} signal={}). Stderr: {stderr}",
                optional_code(*code),
                optional_signal(*signal)
            )
            .into(),
            Self::ProcessError { message, stderr } => {
                pi_js_compat::js_format!("Agent process error: {}. Stderr: {}", message, stderr)
            }
            Self::StdinError { message, stderr } => {
                format!("Agent process stdin error: {message}. Stderr: {stderr}").into()
            }
            Self::StdinNotWritable { stderr } => {
                format!("Agent process stdin is not writable. Stderr: {stderr}").into()
            }
            Self::Stopping { stderr } => format!("RPC client is stopping. Stderr: {stderr}").into(),
            Self::PreviousStopFailed { message } => pi_js_compat::js_format!("Previous RPC stop failed: {}", message),
            Self::Stopped { stderr } => format!("RPC client stopped. Stderr: {stderr}").into(),
            Self::RequestTimeout { command, stderr } => {
                format!("Timeout waiting for response to {command}. Stderr: {stderr}").into()
            }
            Self::StopFailed { stderr } => format!("RPC child did not exit after SIGKILL. Stderr: {stderr}").into(),
            Self::IdleTimeout { stderr } => {
                format!("Timeout waiting for agent to become idle. Stderr: {stderr}").into()
            }
            Self::CollectTimeout { stderr } => format!("Timeout collecting events. Stderr: {stderr}").into(),
            Self::MissingData { command } => format!("Missing response data for {command}").into(),
            Self::InvalidData { command, message } => format!("Invalid response data for {command}: {message}").into(),
            Self::Serialize { message } => format!("Failed to serialize command: {message}").into(),
        }
    }

    pub fn value(&self) -> JsValue {
        match self {
            Self::Native(error) => error.value(),
            _ => pi_js_compat::js_json!({"name":self.name(),"message":self.message()}),
        }
    }
}

impl fmt::Display for RpcClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message()))
    }
}

impl std::error::Error for RpcClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Native(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

fn optional_code(code: Option<i32>) -> String {
    code.map_or_else(|| "null".to_owned(), |code| code.to_string())
}

#[cfg(windows)]
fn optional_signal(_signal: Option<i32>) -> String {
    "null".to_owned()
}

#[cfg(unix)]
fn optional_signal(signal: Option<i32>) -> String {
    signal.map_or_else(|| "null".to_owned(), crate::utils::child_process::signal_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExitInfo {
    pub(super) code: Option<i32>,
    pub(super) signal: Option<i32>,
}

pub(super) fn exit_info(status: &std::process::ExitStatus) -> ExitInfo {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;

    ExitInfo {
        code: status.code(),
        signal,
    }
}
