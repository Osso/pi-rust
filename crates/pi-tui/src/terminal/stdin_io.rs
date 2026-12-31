//! Stdin reader thread, UTF-8 chunk decoding and raw-mode setup and restore.

use super::*;

/// Non-Unix targets never enter raw mode, so no saved terminal mode can exist.
#[cfg(not(unix))]
#[derive(Clone)]
pub(super) enum Termios {}

#[cfg(unix)]
enum StdinWait {
    Ready,
    Interrupted,
    Stopped,
}

/// Waits without a time limit. Closing the write end of `stop` ends the wait.
#[cfg(unix)]
fn wait_for_stdin(stdin: &std::io::Stdin, stop: &std::io::PipeReader) -> std::io::Result<StdinWait> {
    use rustix::event::{PollFd, PollFlags, poll};
    let mut descriptors = [PollFd::new(stdin, PollFlags::IN), PollFd::new(stop, PollFlags::IN)];
    match poll(&mut descriptors, None) {
        Ok(_) if !descriptors[1].revents().is_empty() => Ok(StdinWait::Stopped),
        Ok(_) => Ok(StdinWait::Ready),
        Err(rustix::io::Errno::INTR) => Ok(StdinWait::Interrupted),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn send_stdin_chunk(stdin: &std::io::Stdin, sender: &std::sync::mpsc::Sender<Vec<u8>>) -> std::io::Result<bool> {
    let mut buffer = [0_u8; 4096];
    match rustix::io::read(stdin, &mut buffer) {
        Ok(0) => Ok(false),
        Ok(count) => Ok(sender.send(buffer[..count].to_vec()).is_ok()),
        Err(rustix::io::Errno::INTR) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
pub(super) fn read_stdin_chunks(
    sender: std::sync::mpsc::Sender<Vec<u8>>,
    errors: std::sync::mpsc::Sender<std::io::Error>,
    stop: &std::io::PipeReader,
    input_signal: &tokio::sync::Notify,
) {
    let stdin = std::io::stdin();
    loop {
        let read = match wait_for_stdin(&stdin, stop) {
            Ok(StdinWait::Interrupted) => continue,
            Ok(StdinWait::Stopped) => break,
            Ok(StdinWait::Ready) => send_stdin_chunk(&stdin, &sender),
            Err(error) => Err(error),
        };
        let more = read.unwrap_or_else(|error| {
            let _ = errors.send(error);
            false
        });
        input_signal.notify_one();
        if !more {
            break;
        }
    }
}

pub(super) fn decode_stdin_chunk(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    let mut decoded = String::new();
    while !pending.is_empty() {
        match std::str::from_utf8(pending) {
            Ok(text) => {
                decoded.push_str(text);
                pending.clear();
            }
            Err(error) => {
                let valid = error.valid_up_to();
                decoded.push_str(std::str::from_utf8(&pending[..valid]).expect("validated UTF-8 prefix"));
                pending.drain(..valid);
                let Some(invalid) = error.error_len() else {
                    break;
                };
                decoded.push(char::REPLACEMENT_CHARACTER);
                pending.drain(..invalid);
            }
        }
    }
    decoded
}

#[cfg(unix)]
pub(super) fn open_stdin_raw() -> Result<Termios, TerminalRawModeError> {
    let stdin = std::io::stdin();
    let original = tcgetattr(&stdin).map_err(|error| TerminalRawModeError::new(true, error.to_string()))?;
    let mut raw = original.clone();
    raw.make_raw();
    tcsetattr(&stdin, OptionalActions::Now, &raw)
        .map_err(|error| TerminalRawModeError::new(true, error.to_string()))?;
    Ok(original)
}

#[cfg(unix)]
pub(super) fn restore_stdin_mode(termios: &Termios) -> Result<(), TerminalRawModeError> {
    let stdin = std::io::stdin();
    tcsetattr(&stdin, OptionalActions::Now, termios)
        .map_err(|error| TerminalRawModeError::new(false, error.to_string()))
}

#[cfg(not(unix))]
pub(super) fn restore_stdin_mode(termios: &Termios) -> Result<(), TerminalRawModeError> {
    match *termios {}
}
