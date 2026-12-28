//! Reads one file for a session without attaching, waking or changing the session.

use std::io::Write as _;

use pi_coding_agent_base::server_wire::frame_object;
use pi_coding_agent_base::utils::mime::detect_supported_image_mime_type;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};

use super::server_command::CommandContext;
use super::server_session_admin::{find_admin_session, project_helper_command};
use crate::cli::server_worker::project_location;
use crate::core::tools::ask_questions::MAX_SESSION_FILE_BYTES;
use crate::core::tools::path_utils::resolve_read_path;

pub(super) const COMMAND: &str = "read_session_file";
const PROJECT_FLAG: &str = "--project-read-file";
const PROJECT_USAGE: &str = "usage: pi --project-read-file <absolute-session-cwd> <path>";

/// Answers with the bytes of `path`, resolved like the `read` tool of the session resolves it.
pub(super) async fn read_session_file(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(path) = context
        .frame
        .get("path")
        .and_then(JsValue::as_string)
        .filter(|path| !path.is_empty())
    else {
        context.fail("invalid_request", "path must be a non-empty string");
        return Ok(());
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    match read_as_session(&session, path).await {
        Ok(bytes) => context.respond(file_response(&bytes)),
        Err(message) => context.fail("read_failed", message),
    }
    Ok(())
}

async fn read_as_session(session: &JsObject, path: &JsString) -> Result<Vec<u8>, String> {
    let cwd = session
        .get("cwd")
        .and_then(JsValue::as_string)
        .ok_or("The session has no working directory")?
        .clone();
    if session.contains_key("projectId") {
        return read_in_project(&cwd, path).await;
    }
    let path = path.clone();
    tokio::task::spawn_blocking(move || read_file(&cwd, &path))
        .await
        .map_err(|error| error.to_string())?
}

/// Only the project's own sandbox and user see its files.
async fn read_in_project(cwd: &JsString, path: &JsString) -> Result<Vec<u8>, String> {
    let (project, _) = project_location(cwd).ok_or("The session is not in a managed project")?;
    let output = project_helper_command(&project)
        .arg(PROJECT_FLAG)
        .arg(encode_node_utf8(cwd))
        .arg(encode_node_utf8(path))
        .output()
        .await
        .map_err(|error| format!("Could not start the project file reader: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.is_empty() {
        return Err(format!("The project file reader failed with {}", output.status));
    }
    Err(detail)
}

/// Handles only the private flag, inside the project sandbox: file bytes on stdout, the cause of a failure on stderr.
pub fn run_project_read_file_command(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some(PROJECT_FLAG) {
        return None;
    }
    let result = match args {
        [_, cwd, path] => read_file(&cwd.as_str().into(), &path.as_str().into()),
        _ => Err(PROJECT_USAGE.to_owned()),
    };
    let written = result.and_then(|bytes| {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(&bytes)
            .and_then(|()| stdout.flush())
            .map_err(|error| error.to_string())
    });
    Some(match written {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    })
}

fn read_file(cwd: &JsString, path: &JsString) -> Result<Vec<u8>, String> {
    let resolved = resolve_read_path(path.clone(), cwd.clone()).map_err(|error| error.to_string())?;
    let file = encode_node_utf8(&resolved);
    let failure = |cause: String| format!("Could not read {file}: {cause}");
    let metadata = std::fs::metadata(&file).map_err(|error| failure(error.to_string()))?;
    // Opening a pipe would wait for a writer.
    if !metadata.is_file() {
        return Err(failure("Not a regular file".to_owned()));
    }
    if metadata.len() > MAX_SESSION_FILE_BYTES {
        return Err(failure(format!(
            "The file has {} bytes; the limit is {MAX_SESSION_FILE_BYTES} bytes",
            metadata.len()
        )));
    }
    std::fs::read(&file).map_err(|error| failure(error.to_string()))
}

fn file_response(bytes: &[u8]) -> JsValue {
    frame_object([
        ("mimeType", JsValue::String(mime_type(bytes).as_str().into())),
        (
            "data",
            JsValue::String(pi_js_compat::base64::buffer_to_base64(bytes).as_str().into()),
        ),
    ])
}

fn mime_type(bytes: &[u8]) -> String {
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf".to_owned();
    }
    // The image detector skips animated PNG files, which models do not accept.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".to_owned();
    }
    detect_supported_image_mime_type(bytes).unwrap_or_else(|| "application/octet-stream".to_owned())
}
