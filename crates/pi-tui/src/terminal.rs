//! The terminal uses a typed event queue ([`TerminalEvent`]) so it never calls
//! back into the TUI while it is borrowed. `ProcessTerminal` reads stdin on a
//! worker thread that forwards bytes over a channel. Callers drive the queue
//! with [`Terminal::poll_events`].

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
#[cfg(unix)]
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

use crate::native_modifiers::{ModifierKey, is_native_modifier_pressed};
use crate::stdin_buffer::{StdinBuffer, StdinBufferEvent, StdinBufferOptions};

mod process_terminal;
#[cfg(unix)]
mod resize_signal;
mod restore;
mod stdin_io;
#[cfg(unix)]
use resize_signal::ResizeSignalListener;
#[cfg(not(unix))]
use stdin_io::Termios;
use stdin_io::{decode_stdin_chunk, restore_stdin_mode};
#[cfg(unix)]
use stdin_io::{open_stdin_raw, read_stdin_chunks};

pub use process_terminal::ProcessTerminal;
pub use restore::TerminalRestore;

const TERMINAL_PROGRESS_KEEPALIVE: Duration = Duration::from_millis(1000);
const TERMINAL_PROGRESS_ACTIVE_SEQUENCE: &str = "\x1b]9;4;3\x07";
const TERMINAL_PROGRESS_CLEAR_SEQUENCE: &str = "\x1b]9;4;0\x07";
const APPLE_TERMINAL_SHIFT_ENTER_SEQUENCE: &str = "\x1b[13;2u";
const DESIRED_KITTY_KEYBOARD_PROTOCOL_FLAGS: u32 = 7;
const KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT: Duration = Duration::from_millis(150);
#[cfg(unix)]
const BRACKETED_PASTE_ENABLE: &str = "\x1b[?2004h";
const BRACKETED_PASTE_DISABLE: &str = "\x1b[?2004l";

fn kitty_keyboard_protocol_query() -> String {
    format!("\x1b[>{DESIRED_KITTY_KEYBOARD_PROTOCOL_FLAGS}u\x1b[?u\x1b[c")
}

/// A terminal input or resize event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Input(JsString),
    Resize,
}

/// Minimal terminal interface for the TUI.
pub trait Terminal {
    fn start(&mut self) -> Result<(), CallbackError>;
    fn stop(&mut self) -> Result<(), CallbackError>;
    /// Process-terminal cleanup usable from a panic hook on any thread.
    fn crash_restore(&self) -> Option<TerminalRestore> {
        None
    }
    fn drain_input(&mut self, max_ms: u64, idle_ms: u64);
    fn write(&mut self, data: &JsString);
    fn columns(&self) -> usize;
    fn rows(&self) -> usize;
    fn kitty_protocol_active(&self) -> bool;
    fn move_by(&mut self, lines: isize);
    fn hide_cursor(&mut self);
    fn show_cursor(&mut self);
    fn clear_line(&mut self);
    fn clear_from_cursor(&mut self);
    fn clear_screen(&mut self);
    fn set_title(&mut self, title: &JsString);
    fn set_progress(&mut self, active: bool);
    /// Drain queued input/resize events. The default has no event source.
    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        Vec::new()
    }
    /// Notified when [`Terminal::poll_events`] has something new. `None`: the caller must poll.
    fn input_signal(&self) -> Option<Arc<tokio::sync::Notify>> {
        None
    }
    /// Drain terminal I/O failures observed since the last call.
    ///
    /// Node emits these as stream `error` events; the interactive mode routes
    /// them through `terminalErrorHandler`.
    fn take_errors(&mut self) -> Vec<TerminalIoError> {
        Vec::new()
    }
}

/// A failed terminal stream operation: the syscall Node names in the error
/// message (`read` for stdin, `write` for stdout) and the OS error.
#[derive(Debug)]
pub struct TerminalIoError {
    pub syscall: &'static str,
    pub error: std::io::Error,
}

/// A parsed Kitty keyboard protocol negotiation response.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyboardProtocolNegotiationSequence {
    KittyFlags { flags: f64 },
    DeviceAttributes,
}

/// Parse `CSI ? <flags> u` or `CSI ? <params> c`.
pub fn parse_keyboard_protocol_negotiation_sequence(
    sequence: impl Into<JsString>,
) -> Option<KeyboardProtocolNegotiationSequence> {
    let sequence = sequence.into();
    if let Some(body) = sequence.strip_prefix("\x1b[?").and_then(|rest| rest.strip_suffix('u')) {
        if !body.is_empty() && body.units().iter().all(|unit| (48..=57).contains(unit)) {
            let flags = pi_js_compat::number::parse_number(
                &body
                    .units()
                    .iter()
                    .map(|unit| char::from_u32(u32::from(*unit)).expect("ASCII flags"))
                    .collect::<String>(),
            );
            return flags
                .is_finite()
                .then_some(KeyboardProtocolNegotiationSequence::KittyFlags { flags });
        }
        return None;
    }
    if let Some(body) = sequence.strip_prefix("\x1b[?").and_then(|rest| rest.strip_suffix('c'))
        && body.units().iter().all(|unit| (48..=57).contains(unit) || *unit == 59)
    {
        return Some(KeyboardProtocolNegotiationSequence::DeviceAttributes);
    }
    None
}

fn is_keyboard_protocol_negotiation_sequence_prefix(sequence: &JsString) -> bool {
    if sequence == "\x1b[" {
        return true;
    }
    sequence
        .strip_prefix("\x1b[?")
        .is_some_and(|body| body.units().iter().all(|unit| (48..=57).contains(unit) || *unit == 59))
}

/// Whether the process is Apple Terminal (`platform` is a Rust `consts::OS` value).
pub fn is_apple_terminal_session(platform: &str, term_program: Option<&str>) -> bool {
    platform == "macos" && term_program == Some("Apple_Terminal")
}

/// Rewrite bare Return only for Apple Terminal with native Shift pressed.
pub fn normalize_apple_terminal_input(
    data: impl Into<JsString>,
    is_apple_terminal: bool,
    is_shift_pressed: bool,
) -> JsString {
    let data = data.into();
    if is_apple_terminal && data == "\r" && is_shift_pressed {
        return APPLE_TERMINAL_SHIFT_ENTER_SEQUENCE.into();
    }
    data
}

/// Raw-mode switch failure with the source message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRawModeError {
    pub flag: bool,
    pub cause: String,
}

impl TerminalRawModeError {
    pub fn new(flag: bool, cause: impl Into<String>) -> Self {
        Self {
            flag,
            cause: cause.into(),
        }
    }
}

impl std::fmt::Display for TerminalRawModeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let action = if self.flag { "enable" } else { "restore" };
        write!(formatter, "Failed to {action} terminal raw mode: {}", self.cause)
    }
}

impl std::error::Error for TerminalRawModeError {}

impl From<TerminalRawModeError> for CallbackError {
    fn from(error: TerminalRawModeError) -> Self {
        let native = pi_js_compat::node_error::NativeNodeError::new("TerminalRawModeError", error.to_string())
            .with_property(
                "cause",
                pi_js_compat::js_json::JsValue::String(error.cause.clone().into()),
            );
        Self::from(native).with_original(Arc::new(error))
    }
}

/// Whether stdin is a terminal that has hung up: the kernel fails terminal ioctls with `EIO`
/// after the terminal closes, while a live terminal or a non-terminal stdin does not.
#[cfg(unix)]
pub fn is_stdin_terminal_hung_up() -> bool {
    matches!(tcgetattr(std::io::stdin()), Err(rustix::io::Errno::IO))
}

/// Non-Unix targets have no termios hang-up signal, so stdin never reports a hung-up terminal.
#[cfg(not(unix))]
pub fn is_stdin_terminal_hung_up() -> bool {
    false
}

/// Detect raw-mode failures by type or by the Bun-style message prefix.
pub fn is_terminal_raw_mode_failure(error: &(dyn std::error::Error + 'static)) -> bool {
    if error.downcast_ref::<TerminalRawModeError>().is_some() {
        return true;
    }
    let message = error.to_string();
    let lower = message.to_ascii_lowercase();
    lower.starts_with("setrawmode failed with errno:")
}

fn parse_positive_dimension(value: Option<String>) -> Option<usize> {
    let parsed = pi_js_compat::number::parse_number(&value?);
    if parsed.is_finite() && parsed > 0.0 {
        Some(parsed as usize)
    } else {
        None
    }
}

/// Resolve columns: terminal size, then `COLUMNS`, then 80.
pub fn resolve_columns(winsize: Option<u16>, env_columns: Option<String>) -> usize {
    winsize
        .map(usize::from)
        .filter(|columns| *columns > 0)
        .or_else(|| parse_positive_dimension(env_columns))
        .unwrap_or(80)
}

/// Resolve rows: terminal size, then `LINES`, then 24.
pub fn resolve_rows(winsize: Option<u16>, env_lines: Option<String>) -> usize {
    winsize
        .map(usize::from)
        .filter(|rows| *rows > 0)
        .or_else(|| parse_positive_dimension(env_lines))
        .unwrap_or(24)
}

/// The live stdout terminal width, absent for redirected output.
pub fn stdout_columns() -> Option<usize> {
    let (columns, _) = terminal_winsize(std::io::stdout())?;
    Some(usize::from(columns))
}

fn terminal_size() -> Option<(u16, u16)> {
    terminal_winsize(std::io::stdin())
}

#[cfg(unix)]
fn terminal_winsize(stream: impl std::os::fd::AsFd) -> Option<(u16, u16)> {
    let size = tcgetwinsize(stream).ok()?;
    Some((size.ws_col, size.ws_row))
}

/// Non-Unix targets report no window size, so callers use `COLUMNS`/`LINES` or the defaults.
#[cfg(not(unix))]
fn terminal_winsize<T>(_stream: T) -> Option<(u16, u16)> {
    None
}

fn environment(name: &str) -> Option<String> {
    pi_js_compat::process_env::get(name)
}

fn write_log_path() -> Option<PathBuf> {
    let configured = environment("PI_TUI_WRITE_LOG")?;
    if configured.is_empty() {
        return None;
    }
    let path = PathBuf::from(&configured);
    if path.is_dir() {
        let millis = pi_js_compat::date::js_now_millis() as i64;
        let date = pi_js_compat::date::local_date_fields(millis).expect("resolve local write-log date");
        let seconds = millis.div_euclid(1000).rem_euclid(60);
        let stamp = format!(
            "{}-{:02}-{:02}_{:02}-{:02}-{seconds:02}",
            date.year,
            date.month + 1,
            date.day,
            date.hours,
            date.minutes
        );
        return Some(path.join(format!("tui-{stamp}-{}.log", std::process::id())));
    }
    Some(path)
}
