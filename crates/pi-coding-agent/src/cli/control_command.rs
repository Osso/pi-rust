//! `pi control` command (`cli/control-command.ts`).

use pi_ai::request::CallbackError;
use std::io::Write;

use pi_js_compat::js_format;
#[cfg(unix)]
use pi_js_compat::js_json::parse_lossless;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, stringify_lossless};
#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process};

use crate::config::get_user_state_root;
use crate::core::runtime_process::is_verified_pi_runtime_process;
use crate::core::session_control_db::{
    enqueue_incoming_message, get_control_db_path, read_last_message, read_running_session_id_by_pid,
    read_session_health,
};
use crate::core::session_health::SessionCheckStatus;

/// Result of handling one CLI invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlCommandOutcome {
    pub handled: bool,
    pub exit_code: Option<i32>,
}

impl ControlCommandOutcome {
    const fn handled() -> Self {
        Self {
            handled: true,
            exit_code: None,
        }
    }

    const fn failed() -> Self {
        Self {
            handled: true,
            exit_code: Some(1),
        }
    }
}

/// Injectable effects used by [`handle_control_command`].
pub trait ControlCommandDependencies {
    fn stdout(&self, text: &str) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    }

    fn stderr(&self, text: &str) {
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(text.as_bytes());
        let _ = stderr.flush();
    }

    /// `getControlDbPath()`.
    fn control_db_path(&self) -> Result<JsString, CallbackError> {
        Ok(get_control_db_path(
            &get_user_state_root().map_err(CallbackError::from)?,
        ))
    }

    /// `isVerifiedPiRuntimeProcess(pid)`.
    fn is_pi_process(&self, pid: u32) -> bool {
        is_verified_pi_runtime_process(pid)
    }

    /// Sends one request to this host's `pi server` and returns its response frame, or `None`
    /// when no server listens on the socket.
    fn server_request(&self, request: &JsValue) -> Result<Option<JsValue>, String> {
        request_local_server(request)
    }

    #[cfg(windows)]
    fn signal_process(&self, _pid: u32) -> Result<(), String> {
        Err("Standalone process signalling requires Unix".to_owned())
    }

    #[cfg(unix)]
    /// `process.kill(pid, "SIGHUP")`.
    fn signal_process(&self, pid: u32) -> Result<(), String> {
        let pid = i32::try_from(pid).map_err(|error| error.to_string())?;
        let pid = Pid::from_raw(pid).ok_or_else(|| "invalid pid".to_owned())?;
        kill_process(pid, Signal::HUP).map_err(|error| {
            let code = pi_js_compat::node_fs::node_error_code(&std::io::Error::from(error));
            format!("kill {code}")
        })
    }
}

/// `handleControlCommand`.
pub fn handle_control_command(
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<ControlCommandOutcome, CallbackError> {
    if args.first().map(String::as_str) != Some("control") {
        return Ok(ControlCommandOutcome {
            handled: false,
            exit_code: None,
        });
    }

    match args.get(1).map(String::as_str) {
        Some("send" | "restart" | "last" | "path") if super::is_help_flag(args.get(2)) => {
            print_control_help(dependencies, true);
            Ok(ControlCommandOutcome {
                handled: true,
                exit_code: Some(0),
            })
        }
        Some("last" | "path") if args.len() > 2 => {
            print_control_help(dependencies, false);
            Ok(ControlCommandOutcome::failed())
        }
        Some("send") => send(args, dependencies),
        Some("restart") => restart(args, dependencies),
        Some("last") => last(dependencies),
        Some("path") => {
            dependencies.stdout(&encode_node_utf8(&js_format!("{}\n", dependencies.control_db_path()?)));
            Ok(ControlCommandOutcome::handled())
        }
        other => {
            let help = matches!(other, Some("--help" | "-h"));
            print_control_help(dependencies, help);
            Ok(ControlCommandOutcome {
                handled: true,
                exit_code: Some(if help { 0 } else { 1 }),
            })
        }
    }
}

fn send(
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<ControlCommandOutcome, CallbackError> {
    let send_args = &args[2..];
    if send_args.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) {
        print_control_help(dependencies, true);
        return Ok(ControlCommandOutcome {
            handled: true,
            exit_code: Some(0),
        });
    }
    let Some(parsed) = parse_send_command(send_args) else {
        print_control_help(dependencies, false);
        return Ok(ControlCommandOutcome::failed());
    };

    let control_db_path = dependencies.control_db_path()?;
    let target_session_id = find_target_session_id(&parsed, &control_db_path, dependencies)?;
    if let Some(pid) = parsed.pid
        && target_session_id.is_none()
    {
        dependencies.stderr(&format!("No running Pi session has pid {pid}.\n"));
        return Ok(ControlCommandOutcome::failed());
    }

    if let Some(session_id) = target_session_id.as_ref() {
        let request =
            pi_js_compat::js_json!({"type":"send_session_message","sessionId":session_id,"message":parsed.message});
        let sent = format!("sent to session {} through pi server\n", encode_node_utf8(session_id));
        if let Some(outcome) = request_through_server(&request, session_id, &sent, dependencies)? {
            return Ok(outcome);
        }
    }
    let id = enqueue_incoming_message(&control_db_path, &parsed.message, target_session_id.as_ref())
        .map_err(CallbackError::from)?;
    let queued = queued_message_line(id, target_session_id.as_ref());
    dependencies.stdout(&encode_node_utf8(&queued));
    if let Some(pid) = parsed.pid {
        dependencies.signal_process(pid).map_err(JsString::from)?;
        dependencies.stdout(&format!("signaled {pid}\n"));
    }
    Ok(ControlCommandOutcome::handled())
}

fn find_target_session_id(
    parsed: &ParsedSendCommand,
    control_db_path: &JsString,
    dependencies: &dyn ControlCommandDependencies,
) -> Result<Option<JsString>, CallbackError> {
    let Some(pid) = parsed.pid else {
        return Ok(None);
    };
    if !dependencies.is_pi_process(pid) {
        return Ok(None);
    }
    read_running_session_id_by_pid(control_db_path, pid).map_err(CallbackError::from)
}

fn queued_message_line(id: i64, target_session_id: Option<&JsString>) -> JsString {
    if let Some(session_id) = target_session_id {
        js_format!("queued {} for session {}\n", id, session_id)
    } else {
        js_format!("queued {}\n", id)
    }
}

fn restart(
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<ControlCommandOutcome, CallbackError> {
    let Some(session_id) = parse_restart_command(&args[2..]) else {
        print_control_help(dependencies, false);
        return Ok(ControlCommandOutcome::failed());
    };

    let session = JsString::from(session_id.as_str());
    let request = pi_js_compat::js_json!({"type":"restart_session","sessionId":session});
    let restarted = format!("restarted session {session_id} through pi server\n");
    if let Some(outcome) = request_through_server(&request, &session, &restarted, dependencies)? {
        return Ok(outcome);
    }
    let health = read_session_health(dependencies.control_db_path()?, &session).map_err(CallbackError::from)?;
    let pid = health
        .filter(|health| health.check_status == SessionCheckStatus::Ok)
        .and_then(|health| health.pid);
    let Some(pid) = pid else {
        dependencies.stderr(&format!("Session {session_id} is not running.\n"));
        return Ok(ControlCommandOutcome::failed());
    };
    if !dependencies.is_pi_process(pid) {
        dependencies.stderr(&format!("Session {session_id} is not running.\n"));
        return Ok(ControlCommandOutcome::failed());
    }

    if let Err(error) = dependencies.signal_process(pid) {
        dependencies.stderr(&format!("Could not restart session {session_id}: {error}\n"));
        return Ok(ControlCommandOutcome::failed());
    }
    dependencies.stdout(&format!("signaled session {session_id} (pid {pid})\n"));
    Ok(ControlCommandOutcome::handled())
}

/// A session that `pi server` runs is reached through it: its worker treats SIGHUP as shutdown.
/// `None` when no server runs here or it does not own the session.
fn request_through_server(
    request: &JsValue,
    session_id: &JsString,
    success_text: &str,
    dependencies: &dyn ControlCommandDependencies,
) -> Result<Option<ControlCommandOutcome>, CallbackError> {
    let Some(response) = dependencies.server_request(request).map_err(JsString::from)? else {
        return Ok(None);
    };
    if response.get("success").and_then(JsValue::as_bool) == Some(true) {
        dependencies.stdout(success_text);
        return Ok(Some(ControlCommandOutcome::handled()));
    }
    let error = response.get("error");
    let field = |key: &str| {
        error
            .and_then(|error| error.get(key))
            .and_then(JsValue::as_string)
            .cloned()
    };
    if field("code").is_some_and(|code| code == "not_managed") {
        return Ok(None);
    }
    let message = field("message").unwrap_or_else(|| stringify_lossless(&response).into());
    dependencies.stderr(&encode_node_utf8(&js_format!(
        "pi server refused session {}: {}\n",
        session_id,
        message
    )));
    Ok(Some(ControlCommandOutcome::failed()))
}

/// Restart waits for the worker to reopen its session, which can take a while on a loaded host.
#[cfg(unix)]
const SERVER_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
#[cfg(unix)]
const SERVER_REQUEST_ID: &str = "control-request";

#[cfg(unix)]
fn request_local_server(request: &JsValue) -> Result<Option<JsValue>, String> {
    use std::io::{BufRead, BufReader, ErrorKind};
    let path = pi_coding_agent_base::server_wire::socket_path().map_err(|error| error.to_string())?;
    let mut socket = match std::os::unix::net::UnixStream::connect(&path) {
        Ok(socket) => socket,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => return Ok(None),
        Err(error) => return Err(format!("connect {}: {error}", path.display())),
    };
    socket
        .set_read_timeout(Some(SERVER_REQUEST_TIMEOUT))
        .map_err(|error| error.to_string())?;
    let mut request = request.clone();
    pi_coding_agent_base::server_wire::set_frame_field(&mut request, "id", JsValue::String(SERVER_REQUEST_ID.into()));
    let hello = pi_js_compat::js_json!({"type":"hello","id":"control-hello","version":1});
    let lines = format!("{}\n{}\n", stringify_lossless(&hello), stringify_lossless(&request));
    socket.write_all(lines.as_bytes()).map_err(|error| error.to_string())?;
    for line in BufReader::new(socket).lines() {
        let line = line.map_err(|error| format!("pi server did not answer: {error}"))?;
        let Ok(frame) = parse_lossless(&line) else {
            continue;
        };
        if frame
            .get("id")
            .and_then(JsValue::as_string)
            .is_some_and(|id| id == SERVER_REQUEST_ID)
        {
            return Ok(Some(frame));
        }
    }
    Err("pi server closed the connection before answering".to_owned())
}

#[cfg(not(unix))]
fn request_local_server(_request: &JsValue) -> Result<Option<JsValue>, String> {
    Ok(None)
}

fn last(dependencies: &dyn ControlCommandDependencies) -> Result<ControlCommandOutcome, CallbackError> {
    let last_message = read_last_message(dependencies.control_db_path()?).map_err(CallbackError::from)?;
    if let Some(last_message) = last_message {
        dependencies.stdout(&format!("{}\n", last_message.content));
    }
    Ok(ControlCommandOutcome::handled())
}

struct ParsedSendCommand {
    message: String,
    pid: Option<u32>,
}

fn parse_send_command(args: &[String]) -> Option<ParsedSendCommand> {
    let mut pid = None;
    let mut message_parts: Vec<&str> = Vec::new();
    let mut index = 0;

    while let Some(arg) = args.get(index) {
        if arg == "--pid" {
            index += 1;
            let parsed_pid = args
                .get(index)
                .map_or(f64::NAN, |raw| pi_js_compat::number::parse_number(raw));
            if parsed_pid <= 0.0 || parsed_pid.fract() != 0.0 {
                return None;
            }
            pid = Some(parsed_pid as u32);
            index += 1;
            continue;
        }
        message_parts.push(arg);
        index += 1;
    }

    let message = pi_js_compat::string::js_trim(&message_parts.join(" ")).to_owned();
    if message.is_empty() {
        return None;
    }
    Some(ParsedSendCommand { message, pid })
}

fn parse_restart_command(args: &[String]) -> Option<String> {
    if args.len() != 2 || args[0] != "--session-id" {
        return None;
    }
    let session_id = pi_js_compat::string::js_trim(&args[1]);
    (!session_id.is_empty()).then(|| session_id.to_owned())
}

fn print_control_help(dependencies: &dyn ControlCommandDependencies, to_stdout: bool) {
    let help = "Usage:\n  pi control send [--pid <pid>] <message>\n  pi control restart --session-id <session-id>\n  pi control last\n  pi control path\n  pi control questions <list|answer|ask|follow-up> ...\n";
    if to_stdout {
        dependencies.stdout(help);
    } else {
        dependencies.stderr(help);
    }
}
