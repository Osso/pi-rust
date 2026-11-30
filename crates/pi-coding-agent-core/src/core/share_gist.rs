//! Headless session export and gist upload from `modes/interactive/share-gist.ts`.

use std::process::{ExitStatus, Stdio};

use pi_ai::request::CallbackError;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::{mkdtemp, node_rm_recursive_error_record};
use tokio::process::Child;

use crate::core::agent_session::AgentSession;
use crate::utils::child_process::{node_spawn_error_message, read_utf8_chunks, send_child_sigterm};
use crate::utils::paths::node_join;

#[derive(Debug)]
pub struct SessionGist {
    pub url: JsString,
    pub gist_url: JsString,
}

/// Check gh availability before the caller starts the export or shows a loader.
pub fn check_gh_status(program: &JsString) -> Result<(), &'static str> {
    match pi_js_compat::node_child_process::node_command(encode_node_utf8(program))
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Err(_) => Err("GitHub CLI (gh) is not installed. Install it from https://cli.github.com/"),
        Ok(status) if !status.success() => Err("GitHub CLI is not logged in. Run 'gh auth login' first."),
        Ok(_) => Ok(()),
    }
}

/// Export a session and create the secret gist used by RPC clients.
pub async fn create_session_gist(
    session: &AgentSession,
    signal: Option<&AbortSignal>,
) -> Result<SessionGist, CallbackError> {
    let program = JsString::from("gh");
    check_gh_status(&program)?;
    upload_session_gist(session, &program, signal).await
}

/// Export and upload once gh is known to work. Always clean up the private export.
pub async fn upload_session_gist(
    session: &AgentSession,
    program: &JsString,
    signal: Option<&AbortSignal>,
) -> Result<SessionGist, CallbackError> {
    check_share_cancelled(signal)?;
    let temp_prefix = node_join(pi_js_compat::node_os::tmpdir(), "pi-share-");
    let directory = mkdtemp(&temp_prefix).map_err(|error| *error)?;
    let path = node_join(&directory, "session.html");
    let result = export_and_upload(session, program, &path, signal).await;
    remove_share_directory(&directory)?;
    result
}

async fn export_and_upload(
    session: &AgentSession,
    program: &JsString,
    path: &JsString,
    signal: Option<&AbortSignal>,
) -> Result<SessionGist, CallbackError> {
    session.export_to_html(Some(path)).await?;
    check_share_cancelled(signal)?;
    run_gh_gist(program, path, signal).await
}

fn check_share_cancelled(signal: Option<&AbortSignal>) -> Result<(), CallbackError> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err("Share cancelled".into());
    }
    Ok(())
}

fn remove_share_directory(path: &JsString) -> Result<(), NativeNodeError> {
    match std::fs::remove_dir_all(encode_node_utf8(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(node_rm_recursive_error_record(&error, path).into()),
    }
}

async fn run_gh_gist(
    program: &JsString,
    path: &JsString,
    signal: Option<&AbortSignal>,
) -> Result<SessionGist, CallbackError> {
    let mut child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        program,
    )))
    .args(["gist", "create", "--public=false"])
    .arg(encode_node_utf8(path))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(gh_spawn_error)?;
    let stdout = child.stdout.take().expect("piped gh stdout");
    let stderr = child.stderr.take().expect("piped gh stderr");
    let (status, stdout, stderr) = tokio::join!(
        wait_for_gh(&mut child, signal),
        read_utf8_chunks(stdout),
        read_utf8_chunks(stderr)
    );
    let status = status.map_err(gh_spawn_error)?;
    let stdout = stdout.map_err(gh_spawn_error)?;
    let stderr = stderr.map_err(gh_spawn_error)?;
    check_share_cancelled(signal)?;
    parse_gist_output(status, &stdout, &stderr)
}

async fn wait_for_gh(child: &mut Child, signal: Option<&AbortSignal>) -> std::io::Result<ExitStatus> {
    if let Some(signal) = signal {
        tokio::select! {
            status = child.wait() => return status,
            _ = signal.wait() => send_child_sigterm(child)?,
        }
    }
    child.wait().await
}

fn gh_spawn_error(error: std::io::Error) -> CallbackError {
    node_spawn_error_message("spawn", &"gh".into(), &error).into()
}

fn parse_gist_output(status: ExitStatus, stdout: &str, stderr: &str) -> Result<SessionGist, CallbackError> {
    if !status.success() {
        let message = pi_js_compat::string::js_trim(stderr);
        return Err(if message.is_empty() {
            "Unknown error".into()
        } else {
            message.into()
        });
    }
    let gist_url = JsString::from(pi_js_compat::string::js_trim(stdout));
    let gist_id = gist_url
        .split('/')
        .last()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| CallbackError::from("Failed to parse gist ID from gh output"))?;
    let url = crate::config::get_share_viewer_url(gist_id);
    Ok(SessionGist { url, gist_url })
}
