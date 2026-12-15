//! `pi server --windows-service <user> <log-file>`: a LocalSystem Windows service that keeps
//! `pi server` running as `<user>`.
//!
//! While `<user>` owns the active console session, the server runs in that session so GUI
//! programs started by tools appear on the user's desktop. Otherwise it runs as `<user>` in
//! session 0 through an S4U logon. Contract: `docs/specs/windows-service.md`.
//!
//! This module holds the platform-independent policy; `system` holds the Win32 calls.

use std::time::{Duration, Instant};

// Win32 FFI boundary: WTS user tokens, S4U `LsaLogonUser`, job objects and the service
// dispatcher have no safe wrapper in the pinned dependencies. Each block states its SAFETY.
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod system;

/// The argument that selects service mode after `server`.
pub const SERVICE_FLAG: &str = "--windows-service";

const FIRST_RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);
/// A server that ran this long counts as healthy: its next crash restarts after the first delay.
const HEALTHY_RUN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceArgs {
    /// Local account the server runs as.
    pub user: String,
    /// File that receives the supervisor's lines and the server's stdout and stderr.
    pub log_file: String,
}

/// Parses `server --windows-service <user> <log-file>`. `None` when `args` select another mode.
pub fn parse_service_args(args: &[String]) -> Option<Result<ServiceArgs, String>> {
    if args.first().map(String::as_str) != Some("server") || args.get(1).map(String::as_str) != Some(SERVICE_FLAG) {
        return None;
    }
    Some(match &args[2..] {
        [user, log_file] if !user.is_empty() && !log_file.is_empty() => Ok(ServiceArgs {
            user: user.clone(),
            log_file: log_file.clone(),
        }),
        _ => Err(format!("Usage: pi server {SERVICE_FLAG} <user> <log-file>")),
    })
}

/// Where the server process runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// In this interactive session, with the session user's token and desktop.
    Session(u32),
    /// In session 0 with an S4U token: no visible desktop.
    Background,
}

/// The session the server belongs in: the active console session when `user` owns it.
///
/// `console` is the active console session id and its user name (empty at the logon screen).
pub fn desired_target(user: &str, console: Option<(u32, &str)>) -> Target {
    match console {
        Some((session, owner)) if owner.eq_ignore_ascii_case(user) => Target::Session(session),
        _ => Target::Background,
    }
}

/// What the supervisor sees on one poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildState {
    None,
    Running(Target),
    /// The server exited (or failed to start) after running for this long.
    Exited {
        ran_for: Duration,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Wait,
    Launch(Target),
    /// Stop the running server because the desired target changed.
    Switch {
        from: Target,
        to: Target,
    },
    /// Clean up an exited server; the next launch waits `delay`.
    Reap {
        delay: Duration,
    },
}

/// Restart policy: launches the server where it belongs, moves it when the console owner
/// changes, and restarts it after exits with a doubling delay.
#[derive(Debug)]
pub struct Supervisor {
    delay: Duration,
    retry_at: Option<Instant>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    pub fn new() -> Self {
        Self {
            delay: Duration::ZERO,
            retry_at: None,
        }
    }

    pub fn next_action(&mut self, now: Instant, desired: Target, child: ChildState) -> Action {
        match child {
            ChildState::Running(current) if current != desired => {
                // A move is not a failure: the next launch is immediate.
                self.retry_at = None;
                Action::Switch {
                    from: current,
                    to: desired,
                }
            }
            ChildState::Running(_) => Action::Wait,
            ChildState::Exited { ran_for } => {
                self.delay = next_restart_delay(self.delay, ran_for);
                self.retry_at = Some(now + self.delay);
                Action::Reap { delay: self.delay }
            }
            ChildState::None if self.retry_at.is_some_and(|retry_at| now < retry_at) => Action::Wait,
            ChildState::None => {
                self.retry_at = None;
                Action::Launch(desired)
            }
        }
    }
}

fn next_restart_delay(previous: Duration, ran_for: Duration) -> Duration {
    if ran_for >= HEALTHY_RUN || previous.is_zero() {
        FIRST_RESTART_DELAY
    } else {
        (previous * 2).min(MAX_RESTART_DELAY)
    }
}

/// The server's environment: the user's environment plus every `PI_*` variable of the service.
///
/// Windows variable names are case-insensitive, so a service variable replaces a user variable
/// whose name differs only in case.
pub fn server_environment(user: Vec<(String, String)>, service: &[(String, String)]) -> Vec<(String, String)> {
    let overrides: Vec<&(String, String)> = service
        .iter()
        .filter(|(name, _)| name.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("PI_")))
        .collect();
    let mut environment: Vec<(String, String)> = user
        .into_iter()
        .filter(|(name, _)| {
            !overrides
                .iter()
                .any(|(service_name, _)| service_name.eq_ignore_ascii_case(name))
        })
        .collect();
    environment.extend(overrides.into_iter().cloned());
    environment
}

/// A `CreateProcess` Unicode environment block: `NAME=value\0` entries and a final `\0`.
pub fn encode_environment_block(environment: &[(String, String)]) -> Vec<u16> {
    let mut block: Vec<u16> = environment
        .iter()
        .flat_map(|(name, value)| format!("{name}={value}\0").encode_utf16().collect::<Vec<_>>())
        .collect();
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// Splits a Unicode environment block (as `CreateEnvironmentBlock` returns) into variables.
///
/// Entries without a name before `=` (the per-drive `=C:=C:\` entries) are kept whole as names.
pub fn decode_environment_block(block: &[u16]) -> Result<Vec<(String, String)>, String> {
    block
        .split(|unit| *unit == 0)
        .take_while(|entry| !entry.is_empty())
        .map(|entry| {
            let text = String::from_utf16(entry).map_err(|error| format!("environment block: {error}"))?;
            let split = text.char_indices().skip(1).find(|(_, character)| *character == '=');
            Ok(match split.map(|(index, _)| index) {
                Some(index) => (text[..index].to_owned(), text[index + 1..].to_owned()),
                None => (text, String::new()),
            })
        })
        .collect()
}
