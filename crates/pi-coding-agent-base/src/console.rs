//! Shared process console writes, re-exported by the CLI entry module.
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

static STDOUT_TAKEN_OVER: AtomicBool = AtomicBool::new(false);

/// Output-guard takeover flag: while set, `process.stdout.write` is redirected to stderr.
pub fn set_stdout_taken_over(taken_over: bool) {
    STDOUT_TAKEN_OVER.store(taken_over, Ordering::SeqCst);
}

pub fn is_stdout_taken_over() -> bool {
    STDOUT_TAKEN_OVER.load(Ordering::SeqCst)
}

/// Writes text to stdout and flushes, like `process.stdout.write`; stderr while taken over.
pub fn write_stdout(text: impl Into<JsString>) {
    if is_stdout_taken_over() {
        write_stderr(text);
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(encode_node_utf8(&text.into()).as_bytes());
    let _ = stdout.flush();
}

/// Writes text to stderr and flushes, like `process.stderr.write`.
pub fn write_stderr(text: impl Into<JsString>) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(encode_node_utf8(&text.into()).as_bytes());
    let _ = stderr.flush();
}

/// `console.log`.
pub fn console_log(text: impl Into<JsString>) {
    write_stdout(js_format!("{}\n", text.into()));
}

/// `console.error`.
pub fn console_error(text: impl Into<JsString>) {
    write_stderr(js_format!("{}\n", text.into()));
}
