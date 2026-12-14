//! `pi debug` command (`cli/debug-command.ts`).
//!
//! `core/debug-repl.ts` is a documented gap (`node:vm`), so the socket path helper
//! is reproduced here: `join(agentDir, "debug", `${pid}.sock`)`.

use pi_ai::request::CallbackError;
#[cfg(unix)]
use std::io::Read;
use std::io::Write;

use pi_ai::request::BoxFuture;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
#[cfg(unix)]
use pi_js_compat::js_json::{JsValue, stringify_lossless};
#[cfg(unix)]
use pi_js_compat::node_fs::node_unix_connect_error;

use crate::config::get_user_state_root;
use crate::core::session_control_db::{get_control_db_path, read_local_running_pid};
use crate::utils::paths::node_join;

const USAGE: &str = "Usage: pi debug attach <session-id>\n";

/// Result of handling one CLI invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugCommandOutcome {
    pub handled: bool,
    pub exit_code: Option<i32>,
}

impl DebugCommandOutcome {
    const fn handled(exit_code: Option<i32>) -> Self {
        Self {
            handled: true,
            exit_code,
        }
    }
}

/// Injectable effects used by [`handle_debug_command`].
pub trait DebugCommandDependencies {
    fn agent_dir(&self) -> Result<JsString, CallbackError> {
        crate::config::get_agent_dir().map_err(CallbackError::from)
    }

    /// `getControlDbPath()`.
    fn control_db_path(&self) -> Result<JsString, CallbackError> {
        Ok(get_control_db_path(
            &get_user_state_root().map_err(CallbackError::from)?,
        ))
    }

    fn stdout(&self, text: &JsString) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(encode_node_utf8(text).as_bytes());
        let _ = stdout.flush();
    }

    fn stderr(&self, text: &JsString) {
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(encode_node_utf8(text).as_bytes());
        let _ = stderr.flush();
    }

    fn attach<'a>(
        &'a self,
        socket_path: &'a JsString,
        session_id: &'a JsString,
    ) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move { attach_debug_repl(socket_path, session_id) })
    }
}

/// `getDebugSocketPath`: `join(agentDir, "debug", `${pid}.sock`)`.
fn get_debug_socket_path(agent_dir: &JsString, pid: u32) -> JsString {
    node_join(node_join(agent_dir, "debug"), js_format!("{}.sock", pid))
}

/// Handle the debug command, propagating control-DB read failures.
pub async fn handle_debug_command(
    args: &[String],
    dependencies: &dyn DebugCommandDependencies,
) -> Result<DebugCommandOutcome, CallbackError> {
    if args.first().map(String::as_str) != Some("debug") {
        return Ok(DebugCommandOutcome {
            handled: false,
            exit_code: None,
        });
    }

    let attach_help = args.get(1).is_some_and(|sub| sub == "attach") && super::is_help_flag(args.get(2));
    if (args.len() == 2 && super::is_help_flag(args.get(1))) || attach_help {
        dependencies.stdout(&USAGE.into());
        return Ok(DebugCommandOutcome::handled(Some(0)));
    }
    if args.len() != 3 || args[1] != "attach" {
        dependencies.stderr(&USAGE.into());
        return Ok(DebugCommandOutcome::handled(Some(1)));
    }

    attach_to_local_session(JsString::from(args[2].as_str()), dependencies).await
}

async fn attach_to_local_session(
    session_id: JsString,
    dependencies: &dyn DebugCommandDependencies,
) -> Result<DebugCommandOutcome, CallbackError> {
    let pid = read_local_running_pid(&dependencies.control_db_path()?, &session_id).map_err(CallbackError::from)?;
    let Some(pid) = pid else {
        dependencies.stderr(&js_format!("Session {} is not running.\n", session_id));
        return Ok(DebugCommandOutcome::handled(Some(1)));
    };

    let socket_path = get_debug_socket_path(&dependencies.agent_dir()?, pid);
    if let Err(error) = dependencies.attach(&socket_path, &session_id).await {
        dependencies.stderr(&js_format!(
            "Could not attach to debug REPL for session {}: {}\n",
            session_id,
            error
        ));
        return Ok(DebugCommandOutcome::handled(Some(1)));
    }
    Ok(DebugCommandOutcome::handled(None))
}

#[cfg(unix)]
const SOCKET_READ_BUFFER_SIZE: usize = 8192;

/// `attachDebugRepl`: handshake with the owning process, then pipe stdio.
#[cfg(unix)]
pub fn attach_debug_repl(socket_path: &JsString, session_id: &JsString) -> Result<(), JsString> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    attach_debug_repl_with_io(socket_path, session_id, stdin, &mut stdout)
}

#[cfg(unix)]
fn attach_debug_repl_with_io<R, W>(
    socket_path: &JsString,
    session_id: &JsString,
    input: R,
    output: &mut W,
) -> Result<(), JsString>
where
    R: Read + Send + 'static,
    W: Write,
{
    let mut socket = connect_debug_socket(socket_path)?;
    write_debug_handshake(&mut socket, session_id)?;
    let input_socket = socket.try_clone().map_err(|error| JsString::from(error.to_string()))?;
    spawn_input_forwarder(input, input_socket)?;
    copy_socket_output(&mut socket, output)
}

#[cfg(unix)]
fn connect_debug_socket(socket_path: &JsString) -> Result<std::os::unix::net::UnixStream, JsString> {
    std::os::unix::net::UnixStream::connect(encode_node_utf8(socket_path))
        .map_err(|error| node_unix_connect_error(&error, socket_path))
}

#[cfg(unix)]
fn write_debug_handshake(socket: &mut std::os::unix::net::UnixStream, session_id: &JsString) -> Result<(), JsString> {
    // Lossless JSON escapes unpaired units, so the handshake text is well-formed.
    let handshake = stringify_lossless(&JsValue::Object(
        [
            ("pid".into(), JsValue::Number(f64::from(std::process::id()))),
            ("sessionId".into(), JsValue::String(session_id.clone())),
        ]
        .into_iter()
        .collect(),
    ));
    socket
        .write_all(format!("{handshake}\n").as_bytes())
        .map_err(|error| JsString::from(error.to_string()))
}

#[cfg(unix)]
fn spawn_input_forwarder<R>(input: R, mut socket: std::os::unix::net::UnixStream) -> Result<(), JsString>
where
    R: Read + Send + 'static,
{
    // The source resolves on socket close without waiting for stdin EOF.
    std::thread::Builder::new()
        .spawn(move || {
            let mut input = input;
            let _ = std::io::copy(&mut input, &mut socket);
            let _ = socket.shutdown(std::net::Shutdown::Write);
        })
        .map(|_| ())
        .map_err(|error| JsString::from(error.to_string()))
}

#[cfg(unix)]
fn copy_socket_output<W>(socket: &mut std::os::unix::net::UnixStream, output: &mut W) -> Result<(), JsString>
where
    W: Write,
{
    let mut buffer = [0_u8; SOCKET_READ_BUFFER_SIZE];
    let mut rejection = None;
    // Only the first chunk can carry the handshake rejection.
    let mut first_chunk = true;
    loop {
        let read = socket
            .read(&mut buffer)
            .map_err(|error| JsString::from(error.to_string()))?;
        if read == 0 {
            break;
        }
        if std::mem::take(&mut first_chunk) {
            let text = String::from_utf8_lossy(&buffer[..read]);
            if text.starts_with("Debug attachment rejected: ") {
                rejection = Some(JsString::from(text.trim()));
            }
        }
        let _ = output.write_all(&buffer[..read]);
        let _ = output.flush();
    }
    let _ = output.flush();
    match rejection {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
pub fn attach_debug_repl(_socket_path: &JsString, _session_id: &JsString) -> Result<(), JsString> {
    Err(JsString::from("Debug REPL attach requires a Unix socket"))
}

#[cfg(all(unix, test))]
mod tests {
    use super::attach_debug_repl_with_io;
    use pi_js_compat::js_json::JsString;
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::mpsc::channel;
    use std::time::{Duration, SystemTime};

    const ATTACH_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn attach_returns_when_socket_closes_while_input_remains_open() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("pi-debug-attach-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let socket_path = directory.join("debug.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let (input_reader, mut input_writer) = UnixStream::pair().unwrap();
        let (server_sender, server_receiver) = channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let handshake = read_line(&mut socket);
            let payload = read_line(&mut socket);
            socket.write_all(b"reply\n").unwrap();
            server_sender.send((handshake, payload)).unwrap();
        });

        let session_id = JsString::from("session-1");
        let attach_path = JsString::from(socket_path.display().to_string());
        let (attach_sender, attach_receiver) = channel();
        let attach = std::thread::spawn(move || {
            let mut output = Vec::new();
            let result = attach_debug_repl_with_io(&attach_path, &session_id, input_reader, &mut output);
            attach_sender.send((result, output)).unwrap();
        });
        input_writer.write_all(b"payload\n").unwrap();

        let early_result = attach_receiver.recv_timeout(ATTACH_CLOSE_TIMEOUT);
        let returned_early = early_result.is_ok();
        drop(input_writer);
        let (result, output) = match early_result {
            Ok(value) => value,
            Err(_) => attach_receiver.recv_timeout(ATTACH_CLOSE_TIMEOUT).unwrap(),
        };
        attach.join().unwrap();
        let (handshake, payload) = server_receiver.recv_timeout(ATTACH_CLOSE_TIMEOUT).unwrap();
        server.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();

        assert!(returned_early, "attach waited for open stdin after socket close");
        assert_eq!(result, Ok(()));
        assert_eq!(output, b"reply\n");
        assert_eq!(
            handshake,
            format!("{{\"pid\":{},\"sessionId\":\"session-1\"}}\n", std::process::id()).into_bytes()
        );
        assert_eq!(payload, b"payload\n");
    }

    #[test]
    fn attach_returns_the_server_rejection_after_forwarding_its_output() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("pi-debug-reject-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let socket_path = directory.join("debug.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _handshake = read_line(&mut socket);
            socket
                .write_all(b"Debug attachment rejected: session mismatch\n")
                .unwrap();
        });
        let (input_reader, input_writer) = UnixStream::pair().unwrap();
        let mut output = Vec::new();
        let result = attach_debug_repl_with_io(
            &JsString::from(socket_path.display().to_string()),
            &JsString::from("old-session"),
            input_reader,
            &mut output,
        );
        drop(input_writer);
        server.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();

        assert_eq!(result, Err("Debug attachment rejected: session mismatch".into()));
        assert_eq!(output, b"Debug attachment rejected: session mismatch\n");
    }

    #[test]
    fn a_later_evaluation_error_is_repl_output_not_a_rejection() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("pi-debug-later-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let socket_path = directory.join("debug.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _handshake = read_line(&mut socket);
            socket.write_all(b"pi> ").unwrap();
            let _command = read_line(&mut socket);
            socket
                .write_all(b"Debug attachment rejected: test error\npi> ")
                .unwrap();
        });
        let (input_reader, mut input_writer) = UnixStream::pair().unwrap();
        input_writer
            .write_all(b"throw \"Debug attachment rejected: test error\"\n")
            .unwrap();
        let mut output = Vec::new();
        let result = attach_debug_repl_with_io(
            &JsString::from(socket_path.display().to_string()),
            &JsString::from("session-1"),
            input_reader,
            &mut output,
        );
        drop(input_writer);
        server.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();

        assert_eq!(result, Ok(()));
        assert_eq!(output, b"pi> Debug attachment rejected: test error\npi> ");
    }

    fn read_line(socket: &mut UnixStream) -> Vec<u8> {
        let mut line = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            socket.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
            if byte[0] == b'\n' {
                return line;
            }
        }
    }
}
