//! Shell discovery (configured path, bash on PATH) and process-tree termination.

use super::*;

pub(super) struct ShellConfig {
    pub(super) shell: JsString,
    pub(super) args: Vec<String>,
    pub(super) command_from_stdin: bool,
}

fn get_bash_shell_config(shell: JsString) -> ShellConfig {
    let normalized = shell.replace("/", "\\").to_lowercase();
    let drive = normalized
        .units()
        .first()
        .is_some_and(|unit| (u16::from(b'a')..=u16::from(b'z')).contains(unit));
    let suffix = normalized.slice(1, normalized.len());
    let command_from_stdin =
        drive && (suffix == ":\\windows\\system32\\bash.exe" || suffix == ":\\windows\\sysnative\\bash.exe");
    ShellConfig {
        shell,
        args: vec![if command_from_stdin { "-s" } else { "-c" }.to_owned()],
        command_from_stdin,
    }
}

pub(super) async fn get_shell_config(custom_shell_path: Option<&JsString>) -> Result<ShellConfig, ExecutionError> {
    if let Some(custom_shell_path) = custom_shell_path.filter(|path| !path.is_empty()) {
        if path_exists(custom_shell_path).await {
            return Ok(get_bash_shell_config(custom_shell_path.to_owned()));
        }
        return Err(ExecutionError::new(
            ExecutionErrorCode::ShellUnavailable,
            js_format!("Custom shell path not found: {}", custom_shell_path),
            None,
        ));
    }
    if path_exists(&"/bin/bash".into()).await {
        return Ok(get_bash_shell_config("/bin/bash".into()));
    }
    if let Some(bash) = find_bash_on_path().await {
        return Ok(get_bash_shell_config(bash));
    }
    Ok(get_bash_shell_config("sh".into()))
}

async fn find_bash_on_path() -> Option<JsString> {
    let (stdout, status) = run_command("which", &["bash"], 5000).await?;
    if status != 0 || stdout.is_empty() {
        return None;
    }
    let trimmed = JsString::from(stdout).trim();
    let first_match = trimmed.split('\n').next()?;
    let first_match = first_match.strip_suffix("\r").unwrap_or(first_match);
    if first_match.is_empty() || !path_exists(&first_match).await {
        return None;
    }
    Some(first_match)
}

async fn run_command(command: &str, args: &[&str], timeout_ms: u64) -> Option<(String, i32)> {
    let child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(command))
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let pid = child.id();
    let wait = child.wait_with_output();
    tokio::pin!(wait);
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(deadline);
    let output = tokio::select! {
        output = &mut wait => output.ok()?,
        _ = &mut deadline => {
            if let Some(pid) = pid {
                kill_process_tree(pid);
            }
            wait.await.ok()?
        }
    };
    Some((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.code().unwrap_or(-1),
    ))
}

async fn path_exists(path: &JsString) -> bool {
    tokio::fs::metadata(encode_node_utf8(path)).await.is_ok()
}

#[cfg(windows)]
pub(super) use pi_js_compat::node_child_process::kill_process_tree;

#[cfg(unix)]
pub(super) fn kill_process_tree(pid: u32) {
    let Some(pid) = rustix::process::Pid::from_raw(pid as i32) else {
        return;
    };
    if rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).is_err() {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}
