use super::*;

pub(super) async fn spawn_external_editor(command: &JsString, path: &JsString) -> Result<bool, CallbackError> {
    let mut parts = command.split(' ');
    let executable = parts.next().unwrap_or_default();
    let mut arguments = parts.collect::<Vec<_>>();
    arguments.push(path.clone());
    pi_js_compat::node_child_process::validate_spawn_arguments(&executable, &arguments)
        .map_err(|error| CallbackError::from(*error))?;
    let child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        &executable,
    )))
    .args(arguments.iter().map(encode_node_utf8))
    .stdin(std::process::Stdio::inherit())
    .stdout(std::process::Stdio::inherit())
    .stderr(std::process::Stdio::inherit())
    .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if pi_js_compat::node_child_process::spawn_error_is_async(&error) => {
            let message = pi_js_compat::node_fs::node_spawn_error_record(&error, &executable).message;
            return Err(CallbackError::new(js_format!(
                "External editor failed: could not start {}: {}",
                executable,
                message
            )));
        }
        Err(error) => {
            return Err(CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
                pi_js_compat::node_fs::node_spawn_error_record(&error, &executable),
            )));
        }
    };
    Ok(child.wait().await?.success())
}
#[cfg(unix)]
pub(super) fn spawn_signal_handlers(mode: &Rc<InteractiveMode>) -> Vec<tokio::task::JoinHandle<()>> {
    vec![spawn_termination_handler(mode), spawn_hangup_handler(mode)]
}

#[cfg(unix)]
fn spawn_termination_handler(mode: &Rc<InteractiveMode>) -> tokio::task::JoinHandle<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mode = Rc::clone(mode);
    tokio::task::spawn_local(async move {
        // An external SIGINT (`kill -INT`) shuts down like SIGTERM; Ctrl+C in raw mode is a key.
        let (Ok(mut terminate), Ok(mut interrupt)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
        else {
            return;
        };
        let received = tokio::select! {
            received = terminate.recv() => received,
            received = interrupt.recv() => received,
        };
        if received.is_some() {
            kill_tracked_detached_children();
            tokio::task::spawn_local(async move {
                mode.shutdown_from_signal().await;
            });
        }
    })
}

#[cfg(unix)]
fn spawn_hangup_handler(mode: &Rc<InteractiveMode>) -> tokio::task::JoinHandle<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mode = Rc::clone(mode);
    tokio::task::spawn_local(async move {
        let Ok(mut signals) = signal(SignalKind::hangup()) else {
            return;
        };
        while signals.recv().await.is_some() {
            // A closed terminal also sends SIGHUP; restarting would only fail on the dead terminal.
            if pi_tui::is_stdin_terminal_hung_up() {
                mode.emergency_terminal_exit();
            }
            kill_tracked_detached_children();
            let mode = Rc::clone(&mode);
            tokio::task::spawn_local(async move {
                mode.restart_from_signal().await;
            });
        }
    })
}

#[cfg(not(unix))]
pub(super) fn spawn_signal_handlers(_mode: &Rc<InteractiveMode>) -> Vec<tokio::task::JoinHandle<()>> {
    Vec::new()
}
/// `checkTmuxKeyboardSetup`; returns the warning to show, if any.
pub async fn check_tmux_keyboard_setup() -> Option<JsString> {
    let tmux_env = std::env::var_os("TMUX");
    check_tmux_keyboard_setup_with(tmux_env.as_deref(), &"tmux".into()).await
}

/// Runs the tmux keyboard check against an explicit environment and program.
pub async fn check_tmux_keyboard_setup_with(
    tmux_env: Option<&std::ffi::OsStr>,
    program: &JsString,
) -> Option<JsString> {
    // An empty TMUX value also means the session is outside tmux.
    if tmux_env.is_none_or(std::ffi::OsStr::is_empty) {
        return None;
    }
    let keys_option = JsString::from("extended-keys");
    let format_option = JsString::from("extended-keys-format");
    let (extended_keys, extended_keys_format) = tokio::join!(
        run_tmux_show(program, &keys_option),
        run_tmux_show(program, &format_option),
    );
    tmux_keyboard_warning(extended_keys.as_ref(), extended_keys_format.as_ref())
}

fn tmux_keyboard_warning(
    extended_keys: Option<&JsString>,
    extended_keys_format: Option<&JsString>,
) -> Option<JsString> {
    let extended_keys = extended_keys?;
    if extended_keys != "on" && extended_keys != "always" {
        return Some(
            ("tmux extended-keys is off. Modified Enter keys may not work. Add `set -g extended-keys on` to ~/.tmux.conf and restart tmux."
                .to_owned()).into(),
        );
    }
    if extended_keys_format == Some(&JsString::from("xterm")) {
        return Some(
            ("tmux extended-keys-format is xterm. Pi works best with csi-u. Add `set -g extended-keys-format csi-u` to ~/.tmux.conf and restart tmux."
                .to_owned()).into(),
        );
    }
    None
}

async fn run_tmux_show(program: &JsString, option: &JsString) -> Option<JsString> {
    let child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(encode_node_utf8(
        program,
    )))
    .args(["show", "-gv"])
    .arg(encode_node_utf8(option))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .ok()?;
    let output = tokio::time::timeout(Duration::from_millis(2_000), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some((pi_js_compat::string::js_trim(&String::from_utf8_lossy(&output.stdout)).to_owned()).into())
}
