//! Process-level uncaught errors.
//!
//! Uncaught errors print `<Error name>: <message>` and exit 1. The `pi` binary installs
//! [`install_uncaught_handler`] as the panic hook.
//!
//! While interactive mode owns the terminal it installs a
//! [`ProcessCrashHandler`] (`registerSignalHandlers`' `uncaughtException`
//! listener). Uncaught throws and panics on any thread run that handler,
//! using a Send-able terminal restore plan. Clearing it restores the default report.

use pi_js_compat::{
    js_format,
    js_json::{JsString, encode_node_utf8},
};
use std::any::Any;
use std::cell::Cell;
use std::io::Write as _;
use std::sync::{Arc, Mutex};

/// Node's default label for a plain `Error`.
pub const ERROR: &str = "Error";

/// A thrown value carrying the Node error name that prefixes the message.
#[derive(Debug)]
pub struct UncaughtError {
    pub label: &'static str,
    pub message: JsString,
}

/// Process-level handler installed while interactive mode owns the terminal.
pub type ProcessCrashHandler = Arc<dyn Fn(&(dyn Any + Send)) + Send + Sync>;

static PROCESS_CRASH_HANDLER: Mutex<Option<ProcessCrashHandler>> = Mutex::new(None);

thread_local! {
    /// Guards against a handler panic re-entering the hook forever. Rust has
    /// no analogue of a second uncaught exception inside `uncaughtCrash`.
    static HANDLING_CRASH: Cell<bool> = const { Cell::new(false) };
    /// Set while [`swallow_panics`] runs: the hook stays silent so the panic
    /// unwinds into `catch_unwind`.
    static SWALLOWING: Cell<bool> = const { Cell::new(false) };
}

/// Installs `handler` process-wide and returns the previous one.
pub fn set_process_crash_handler(handler: Option<ProcessCrashHandler>) -> Option<ProcessCrashHandler> {
    std::mem::replace(
        &mut *PROCESS_CRASH_HANDLER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        handler,
    )
}

/// Clone before dispatch so the handler can unregister itself without deadlock.
pub fn process_crash_handler() -> Option<ProcessCrashHandler> {
    PROCESS_CRASH_HANDLER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// `throw` an error that nothing catches.
pub fn throw_uncaught(label: &'static str, message: impl Into<JsString>) -> ! {
    std::panic::panic_any(UncaughtError {
        label,
        message: message.into(),
    })
}

/// Logs a failed step of a background task. A full disk or a busy database must cost this step,
/// not the process with its running calls.
pub fn log_background_error(step: &str, message: &JsString) {
    eprintln!("{step} failed: {}", encode_node_utf8(message));
}

/// Routes a native throw only after it reaches an uncaught process/callback boundary.
pub fn throw_native_uncaught(error: pi_js_compat::node_error::NativeNodeError) -> ! {
    std::panic::panic_any(error)
}

/// One stream error, claimable by a close listener before deferred delivery.
pub type PendingNativeError = Arc<Mutex<Option<Box<pi_js_compat::node_error::NativeNodeError>>>>;

/// Yield on the owning runtime before claiming an unhandled stream error.
pub fn defer_native_error(slot: PendingNativeError, runtime: &tokio::runtime::Handle) {
    runtime.spawn(async move {
        tokio::task::yield_now().await;
        let error = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(error) = error {
            throw_native_uncaught(*error);
        }
    });
}

pub use pi_js_compat::callback_error::throw_callback_uncaught;

/// `try { step } catch {}`: runs `step` and discards a panic from it. The
/// hook runs before unwinding, so it must know the panic is expected.
pub fn swallow_panics(step: impl FnOnce()) {
    let _ = catch_panics(step);
}

/// Catch a renderer throw without invoking the process-level uncaught handler.
pub fn catch_panics<T>(step: impl FnOnce() -> T) -> Result<T, Box<dyn Any + Send>> {
    let previous = SWALLOWING.replace(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(step));
    SWALLOWING.set(previous);
    result
}

/// Formats a panic payload the way Node's uncaught handler prints it.
pub fn format_uncaught(payload: &(dyn Any + Send)) -> JsString {
    if let Some(error) = payload.downcast_ref::<pi_ai::request::CallbackError>() {
        return match error.thrown_value() {
            pi_js_compat::abort::AbortReason::Error(native)
            | pi_js_compat::abort::AbortReason::DomException(native) => native.string_value(),
            pi_js_compat::abort::AbortReason::Value(value) => {
                pi_js_compat::js_json::to_js_string(&value).expect("uncaught callback value must be string-coercible")
            }
        };
    }
    if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        return error.string_value();
    }
    if let Some(error) = payload.downcast_ref::<UncaughtError>() {
        return js_format!("{}: {}", error.label, error.message);
    }
    if let Some(error) = payload.downcast_ref::<std::io::Error>() {
        return format!("{ERROR}: {error}").into();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return js_format!("{}: {}", ERROR, message);
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return js_format!("{}: {}", ERROR, message);
    }
    js_format!("{}: unknown panic payload", ERROR)
}

/// Formats an error passed as a separate Node console argument, retaining its properties.
pub fn format_console_error(error: &pi_ai::request::CallbackError) -> JsString {
    use pi_js_compat::abort::AbortReason;
    match error.thrown_value() {
        AbortReason::Error(native) | AbortReason::DomException(native) => native.console_message(),
        AbortReason::Value(value) => value
            .as_string()
            .cloned()
            .unwrap_or_else(|| pi_js_compat::node_fs::inspect_console_value(&value)),
    }
}

/// Installs the process-level handler: print the error, exit 1 (not 101).
pub fn install_uncaught_handler() {
    std::panic::set_hook(Box::new(|info| {
        if SWALLOWING.get() {
            return;
        }
        if !HANDLING_CRASH.replace(true)
            && let Some(handler) = process_crash_handler()
        {
            handler(info.payload());
        }
        // Node still exits1 when the fatal diagnostic sink itself is broken.
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            encode_node_utf8(&format_uncaught(info.payload()))
        );
        std::process::exit(1);
    }));
}
