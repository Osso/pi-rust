//! `TerminalRestore`: a Send-able terminal cleanup that crash handlers can run outside the UI thread.

use super::*;

/// Send-able copy of terminal cleanup, independent of the UI's `Rc` graph.
#[derive(Clone, Default)]
pub struct TerminalRestore {
    pub(super) state: Arc<Mutex<TerminalRestoreState>>,
}

#[derive(Default)]
pub(super) struct TerminalRestoreState {
    pub(super) termios: Option<Termios>,
    pub(super) terminal_bytes: JsString,
    before: JsString,
    after: JsString,
}

impl TerminalRestore {
    /// Publish the renderer's exact stop output on the owning UI thread.
    pub fn publish_tui(&self, before: impl Into<JsString>, after: impl Into<JsString>) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.before = before.into();
        state.after = after.into();
    }

    /// Keep terminal writes excluded through the caller's final report/exit.
    pub fn restore_then(&self, report: impl FnOnce(std::io::Result<()>)) {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = restore_process_terminal(&state);
        report(result);
    }
}

fn restore_process_terminal(state: &TerminalRestoreState) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(encode_node_utf8(&state.before).as_bytes())?;
    stdout.write_all(encode_node_utf8(&state.terminal_bytes).as_bytes())?;
    stdout.flush()?;
    if let Some(termios) = &state.termios {
        restore_stdin_termios(termios)?;
    }
    stdout.write_all(encode_node_utf8(&state.after).as_bytes())?;
    stdout.flush()
}

#[cfg(unix)]
fn restore_stdin_termios(termios: &Termios) -> std::io::Result<()> {
    tcsetattr(std::io::stdin(), OptionalActions::Now, termios)?;
    Ok(())
}

#[cfg(not(unix))]
fn restore_stdin_termios(termios: &Termios) -> std::io::Result<()> {
    match *termios {}
}
