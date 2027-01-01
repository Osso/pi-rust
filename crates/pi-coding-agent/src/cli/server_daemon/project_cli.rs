//! Project worker maintenance commands sent to the local daemon.

use std::io::{self, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_coding_agent_base::local_ipc::LocalStream;
use pi_coding_agent_base::server_wire::{DecodedFrame, FrameDecoder, ServerWireError, encode_frame, socket_path};
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsValue, encode_node_utf8, stringify_lossless};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USAGE: &str = "Usage:
  pi server project stop-workers PROJECT
  pi server project resume-workers PROJECT

Send a request to the local daemon. Exit 0 on success, 1 on error or after
30 seconds without a reply, and 2 if the daemon is missing or disconnects.";
const REQUEST_ID: &str = "project-workers";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct CommandError {
    code: i32,
    message: String,
}

impl CommandError {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }

    fn socket(path: &Path, error: io::Error) -> Self {
        use io::ErrorKind::*;
        let code = match error.kind() {
            NotFound | ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected | BrokenPipe
            | UnexpectedEof => 2,
            _ => 1,
        };
        Self {
            code,
            message: format!("daemon socket {}: {error}", path.display()),
        }
    }
}

pub(super) async fn run(args: &[String]) -> i32 {
    let result = command_output(args, socket_path).await.and_then(|output| {
        writeln!(io::stdout().lock(), "{output}")
            .map_err(|error| CommandError::failed(format!("write stdout: {error}")))
    });
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("pi server project: {}", error.message);
            error.code
        }
    }
}

async fn command_output(
    args: &[String],
    find_socket: impl FnOnce() -> Result<PathBuf, ServerWireError>,
) -> Result<String, CommandError> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let (request_type, project) = match args.as_slice() {
        ["-h" | "--help"] | ["stop-workers" | "resume-workers", "-h" | "--help"] => return Ok(USAGE.to_owned()),
        ["stop-workers", project] => ("stop_project_workers", *project),
        ["resume-workers", project] => ("resume_project_workers", *project),
        _ => return Err(CommandError::failed(USAGE)),
    };
    if project.is_empty() || project.starts_with('-') {
        return Err(CommandError::failed(USAGE));
    }
    let path = find_socket().map_err(|error| CommandError::failed(error.to_string()))?;
    let request = js_json!({"type": request_type, "id": REQUEST_ID, "projectId": project});
    tokio::time::timeout(REQUEST_TIMEOUT, request_workers(&path, &request))
        .await
        .map_err(|_| CommandError::failed(format!("no daemon reply within {} s", REQUEST_TIMEOUT.as_secs())))?
}

async fn request_workers(path: &Path, request: &JsValue) -> Result<String, CommandError> {
    let line = encode_frame(request).map_err(|error| CommandError::failed(error.to_string()))?;
    let mut socket = LocalStream::connect(path)
        .await
        .map_err(|error| CommandError::socket(path, error))?;
    socket
        .write_all(line.as_bytes())
        .await
        .map_err(|error| CommandError::socket(path, error))?;
    let reply = read_reply(&mut socket, path).await?;
    response_data(&reply)
}

async fn read_reply(socket: &mut LocalStream, path: &Path) -> Result<JsValue, CommandError> {
    let mut decoder = FrameDecoder::default();
    let mut buffer = [0; 8192];
    loop {
        let count = socket
            .read(&mut buffer)
            .await
            .map_err(|error| CommandError::socket(path, error))?;
        if count == 0 {
            let error = io::Error::new(io::ErrorKind::UnexpectedEof, "daemon disconnected before replying");
            return Err(CommandError::socket(path, error));
        }
        let mut reply = None;
        let _ = decoder
            .push(&buffer[..count], |frame| {
                if let DecodedFrame::Object(value) = &frame
                    && !is_reply(value)
                {
                    return ControlFlow::Continue(());
                }
                reply = Some(frame);
                ControlFlow::Break(())
            })
            .map_err(|error| CommandError::failed(format!("invalid daemon reply: {error}")))?;
        match reply {
            Some(DecodedFrame::Object(value)) => return Ok(value),
            Some(DecodedFrame::Invalid(_)) => return Err(CommandError::failed("invalid JSON from daemon")),
            None => {}
        }
    }
}

fn is_reply(frame: &JsValue) -> bool {
    frame["type"].as_string().is_some_and(|kind| kind == "response")
        && frame["id"].as_string().is_some_and(|id| id == REQUEST_ID)
}

fn response_data(reply: &JsValue) -> Result<String, CommandError> {
    match reply["success"].as_bool() {
        Some(true) => reply
            .get("data")
            .map(stringify_lossless)
            .ok_or_else(|| CommandError::failed("daemon reply has no data")),
        Some(false) => {
            let message = reply["error"]["message"]
                .as_string()
                .map_or_else(|| "daemon refused the request".to_owned(), encode_node_utf8);
            Err(CommandError::failed(message))
        }
        None => Err(CommandError::failed("daemon reply has no success status")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;

    async fn invoke(args: &[&str], path: &Path) -> Result<String, CommandError> {
        let args: Vec<_> = args.iter().map(|&arg| arg.to_owned()).collect();
        command_output(&args, || Ok(path.to_owned())).await
    }

    async fn invoke_without_socket(args: &[&str]) -> Result<String, CommandError> {
        let args: Vec<_> = args.iter().map(|&arg| arg.to_owned()).collect();
        command_output(&args, || panic!("must not look up a socket")).await
    }

    async fn read_request(listener: &UnixListener) -> (LocalStream, Value) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut request = String::new();
        socket.read_line(&mut request).await.unwrap();
        (socket.into_inner(), serde_json::from_str(&request).unwrap())
    }

    #[tokio::test]
    async fn project_cli_help_needs_no_daemon() {
        for args in [&["--help"][..], &["stop-workers", "-h"], &["resume-workers", "--help"]] {
            let output = invoke_without_socket(args).await.unwrap();
            assert!(output.contains("pi server project stop-workers PROJECT"));
            assert!(output.contains("pi server project resume-workers PROJECT"));
        }
    }

    #[tokio::test]
    async fn project_cli_rejects_invalid_arguments_before_connecting() {
        for args in [
            &[][..],
            &["stop-workers"],
            &["resume-workers", ""],
            &["stop-workers", "--unknown"],
            &["resume-workers", "example", "extra"],
            &["--help", "extra"],
            &["unknown", "example"],
        ] {
            let error = invoke_without_socket(args).await.unwrap_err();
            assert_eq!(error.code, 1, "{args:?}");
            assert!(error.message.contains("Usage:"));
        }
    }

    #[tokio::test]
    async fn project_cli_reports_missing_refused_and_disconnected_daemon() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server.sock");
        let args = ["stop-workers", "example"];
        assert_eq!(invoke(&args, &path).await.unwrap_err().code, 2);

        drop(UnixListener::bind(&path).unwrap());
        assert_eq!(invoke(&args, &path).await.unwrap_err().code, 2);
        std::fs::remove_file(&path).unwrap();

        let listener = UnixListener::bind(&path).unwrap();
        let disconnect = async { drop(read_request(&listener).await) };
        let (result, ()) = tokio::join!(invoke(&args, &path), disconnect);
        let error = result.unwrap_err();
        assert_eq!(error.code, 2);
        assert!(error.message.contains("disconnected before replying"));
    }

    #[tokio::test]
    async fn project_cli_sends_each_request_and_prints_only_matching_data() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server.sock");
        let listener = UnixListener::bind(&path).unwrap();
        for (command, kind) in [
            ("stop-workers", "stop_project_workers"),
            ("resume-workers", "resume_project_workers"),
        ] {
            let data = json!({"projectId": "example", "workers": 3});
            let reply = async {
                let (mut socket, request) = read_request(&listener).await;
                assert_eq!(request, json!({"type": kind, "id": REQUEST_ID, "projectId": "example"}));
                let unrelated = json!({"type": "response", "id": "other", "success": false});
                let response = json!({"type": "response", "id": request["id"], "success": true, "data": data});
                socket
                    .write_all(format!("{unrelated}\n{response}\n").as_bytes())
                    .await
                    .unwrap();
            };
            let args = [command, "example"];
            let (result, ()) = tokio::join!(invoke(&args, &path), reply);
            assert_eq!(result.unwrap(), data.to_string());
        }
    }

    #[tokio::test]
    async fn project_cli_reports_daemon_refusal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let reply = async {
            let (mut socket, request) = read_request(&listener).await;
            let response = json!({"type": "response", "id": request["id"], "success": false,
                "error": {"code": "unknown_project", "message": "No such project"}});
            socket.write_all(format!("{response}\n").as_bytes()).await.unwrap();
        };
        let (result, ()) = tokio::join!(invoke(&["resume-workers", "absent"], &path), reply);
        let error = result.unwrap_err();
        assert_eq!(error.code, 1);
        assert_eq!(error.message, "No such project");
    }

    #[tokio::test(start_paused = true)]
    async fn project_cli_times_out_even_when_other_frames_arrive() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let no_reply = tokio::spawn(async move {
            let (mut socket, _) = read_request(&listener).await;
            tokio::time::sleep(Duration::from_secs(20)).await;
            socket.write_all(b"{\"type\":\"update\"}\n").await.unwrap();
            assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        });
        let start = tokio::time::Instant::now();
        let error = invoke(&["stop-workers", "example"], &path).await.unwrap_err();
        assert_eq!(error.code, 1);
        assert!(error.message.contains("30 s"));
        assert!((Duration::from_secs(30)..Duration::from_secs(31)).contains(&start.elapsed()));
        no_reply.await.unwrap();
    }
}
