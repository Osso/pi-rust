//! Stores one client file for a session, where the agent of that session can read it.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use pi_coding_agent_base::server_wire::frame_object;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use tokio::io::AsyncWriteExt as _;

use super::server_command::CommandContext;
use super::server_session_admin::{find_admin_session, project_helper_command};
use crate::cli::server_worker::project_location;
use crate::core::session_delete::attachment_directory;

pub(super) const COMMAND: &str = "write_session_file";
const PROJECT_FLAG: &str = "--project-write-file";
const PROJECT_USAGE: &str = "usage: pi --project-write-file <absolute-session-path> <name> (file bytes on stdin)";
/// In base64 this stays below the 64 MiB limit of a wire frame.
const MAX_FILE_BYTES: usize = 40 * 1024 * 1024;
/// Leaves space for the unique prefix in a 255-byte file name.
const MAX_NAME_BYTES: usize = 150;

/// Answers with the path of the stored file as the agent of the session sees it.
pub(super) async fn write_session_file(context: &CommandContext<'_>) -> Result<(), JsString> {
    let (name, bytes) = match requested_file(context) {
        Ok(file) => file,
        Err((code, message)) => {
            context.fail(code, message);
            return Ok(());
        }
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let text = |field: &str| session.get(field).and_then(JsValue::as_string).cloned();
    let transcript = text("sessionPath").unwrap_or_default();
    let stored = if session.contains_key("projectId") {
        write_in_project(&text("cwd").unwrap_or_default(), &transcript, &name, &bytes).await
    } else {
        tokio::task::spawn_blocking(move || store_file(&transcript, &name, &bytes))
            .await
            .map_err(|error| error.to_string())
            .and_then(std::convert::identity)
    };
    match stored {
        Ok(path) => context.respond(frame_object([("path", JsValue::String(path.as_str().into()))])),
        Err(message) => context.fail("write_failed", message),
    }
    Ok(())
}

fn requested_file(context: &CommandContext<'_>) -> Result<(String, Vec<u8>), (&'static str, String)> {
    let field = |name: &str| context.frame.get(name).and_then(JsValue::as_string);
    let invalid = |message: &str| ("invalid_request", message.to_owned());
    let name = field("name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| invalid("name must be a non-empty string"))?;
    let bytes = field("data")
        .and_then(|data| pi_js_compat::base64::atob(data).ok())
        .ok_or_else(|| invalid("data must be a base64 string"))?;
    if bytes.len() > MAX_FILE_BYTES {
        let message = format!(
            "The file has {} bytes; the limit is {MAX_FILE_BYTES} bytes",
            bytes.len()
        );
        return Err(("too_large", message));
    }
    Ok((encode_node_utf8(name), bytes))
}

/// The project's own user writes the file in the project's sandbox, so no other project sees it.
async fn write_in_project(cwd: &JsString, transcript: &JsString, name: &str, bytes: &[u8]) -> Result<String, String> {
    let (project, _) = project_location(cwd).ok_or("The session is not in a managed project")?;
    let failure = |error: std::io::Error| format!("Could not run the project file writer: {error}");
    let mut child = project_helper_command(&project)
        .arg(PROJECT_FLAG)
        .arg(encode_node_utf8(transcript))
        .arg(safe_name(name))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failure)?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let send = async move {
        // A writer that fails early closes its input; its exit status and stderr give the cause.
        let _ = stdin.write_all(bytes).await;
    };
    let ((), output) = tokio::join!(send, child.wait_with_output());
    let output = output.map_err(failure)?;
    if output.status.success() {
        return String::from_utf8(output.stdout).map_err(|error| error.to_string());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.is_empty() {
        return Err(format!("The project file writer failed with {}", output.status));
    }
    Err(detail)
}

/// Handles only the private flag, inside the project sandbox: file bytes on stdin, the stored path on
/// stdout, the cause of a failure on stderr.
pub fn run_project_write_file_command(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some(PROJECT_FLAG) {
        return None;
    }
    let stored = match args {
        [_, transcript, name] => read_stdin()
            .and_then(|bytes| store_file(&transcript.as_str().into(), name, &bytes))
            .and_then(|path| write_stdout(&path)),
        _ => Err(PROJECT_USAGE.to_owned()),
    };
    Some(match stored {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    })
}

fn read_stdin() -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

fn write_stdout(path: &str) -> Result<(), String> {
    std::io::stdout()
        .lock()
        .write_all(path.as_bytes())
        .map_err(|error| error.to_string())
}

/// Each call makes a new file, so an earlier message keeps the file that it names.
fn store_file(transcript: &JsString, name: &str, bytes: &[u8]) -> Result<String, String> {
    let directory = PathBuf::from(encode_node_utf8(&attachment_directory(transcript)));
    let id = pi_ai::utils::random_uuid::random_uuid().map_err(|error| error.message.to_utf8_lossy())?;
    let file = directory.join(format!("{}-{}", &id[..8], safe_name(name)));
    write_private_file(&directory, &file, bytes).map_err(|error| {
        // Only a part of the file can be there, for example on a full disk.
        let _ = std::fs::remove_file(&file);
        format!("Could not write {}: {error}", file.display())
    })?;
    Ok(file.to_string_lossy().into_owned())
}

fn write_private_file(directory: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    builder.recursive(true).create(directory)?;
    options.write(true).create_new(true).open(file)?.write_all(bytes)
}

/// The last path component without characters that a file system or a prompt cannot hold. A long
/// name keeps its end, which has the extension.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = base
        .chars()
        .map(|character| match character {
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect();
    let mut start = safe.len().saturating_sub(MAX_NAME_BYTES);
    while !safe.is_char_boundary(start) {
        start += 1;
    }
    match safe[start..].trim() {
        "" => "file".to_owned(),
        name => name.to_owned(),
    }
}
