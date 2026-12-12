use super::*;

/// `DEAD_TERMINAL_ERROR_CODES`: `EIO`, `EPIPE`, `ENOTCONN`.
#[cfg(unix)]
const DEAD_TERMINAL_ERROR_CODES: [i32; 3] = [
    rustix::io::Errno::IO.raw_os_error(),
    rustix::io::Errno::PIPE.raw_os_error(),
    rustix::io::Errno::NOTCONN.raw_os_error(),
];

/// Node's stream error message: `<syscall> <CODE>` (`write EPIPE`).
pub fn terminal_error_message(failure: &pi_tui::terminal::TerminalIoError) -> JsString {
    js_format!(
        "{} {}",
        failure.syscall,
        crate::utils::child_process::node_error_code(&failure.error)
    )
}

/// `isDeadTerminalError`: the terminal is gone (closed pty, dead SSH pipe).
pub fn is_dead_terminal_error(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    return matches!(
        error.kind(),
        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::NotConnected
    );
    #[cfg(unix)]
    error
        .raw_os_error()
        .is_some_and(|code| DEAD_TERMINAL_ERROR_CODES.contains(&code))
}

/// Decision made by `uncaughtCrash` before it touches the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrashAction {
    /// The terminal is gone: exit 129 without running restore writes.
    EmergencyExit,
    /// A crash is already being handled: exit 1 immediately.
    ExitOne,
    /// Restore the terminal, report the error, exit 1.
    RestoreAndReport,
}

pub(super) fn crash_action(dead_terminal: bool, is_shutting_down: bool) -> CrashAction {
    if dead_terminal {
        return CrashAction::EmergencyExit;
    }
    if is_shutting_down {
        return CrashAction::ExitOne;
    }
    CrashAction::RestoreAndReport
}

/// What `terminalErrorHandler` does with a stdin/stdout/stderr error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TerminalErrorAction {
    /// `emergencyTerminalExit()`.
    EmergencyExit,
    /// `return`: a raw-mode failure is reported elsewhere.
    Ignore,
    /// `throw error`: it becomes an uncaught exception.
    Rethrow,
}

pub(super) fn terminal_error_action(error: &std::io::Error) -> TerminalErrorAction {
    if is_dead_terminal_error(error) {
        return TerminalErrorAction::EmergencyExit;
    }
    if pi_tui::is_terminal_raw_mode_failure(error) {
        return TerminalErrorAction::Ignore;
    }
    TerminalErrorAction::Rethrow
}

/// Checks the error code, not the error class.
pub(super) fn payload_is_dead_terminal_error(payload: &(dyn Any + Send)) -> bool {
    use pi_js_compat::abort::AbortReason;
    if let Some(error) = payload.downcast_ref::<std::io::Error>() {
        return is_dead_terminal_error(error);
    }
    let value = if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        error.value()
    } else if let Some(error) = payload.downcast_ref::<CallbackError>() {
        match error.thrown_value() {
            AbortReason::Error(error) | AbortReason::DomException(error) => error.value(),
            AbortReason::Value(value) => value,
        }
    } else {
        return false;
    };
    value
        .get("code")
        .and_then(JsValue::as_string)
        .is_some_and(|code| code == "EIO" || code == "EPIPE" || code == "ENOTCONN")
}

pub(super) fn extension_terminal_input_error_message(payload: &(dyn Any + Send)) -> JsString {
    if let Some(error) = payload.downcast_ref::<CallbackError>() {
        return error
            .error_or_string_message()
            .unwrap_or_else(|_| JsString::from("Unknown error occurred"));
    }
    if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        return error.message.clone();
    }
    if let Some(error) = payload.downcast_ref::<crate::utils::uncaught::UncaughtError>() {
        return error.message.clone();
    }
    if let Some(error) = payload.downcast_ref::<std::io::Error>() {
        return error.to_string().into();
    }
    if let Some(message) = payload.downcast_ref::<JsString>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.as_str().into();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).into();
    }
    "Unknown error occurred".into()
}
