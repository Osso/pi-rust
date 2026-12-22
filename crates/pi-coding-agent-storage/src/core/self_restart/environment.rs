use super::*;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
const SYSTEMD_USER_ENVIRONMENT_TIMEOUT_MS: u64 = 5_000;
const LAUNCH_OWNED_ENVIRONMENT_VARIABLES: [&str; 5] = ["PATH", "HOME", "USER", "LOGNAME", "SHELL"];
/// Parses `systemctl --user show-environment` output, including systemd C-escaped values.
pub fn parse_systemd_environment(output: &str) -> RestartEnvironment {
    let mut environment = RestartEnvironment::new();
    for line in output.split('\n') {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        environment.insert(name.into(), decode_systemd_value(value).into());
    }
    environment
}

fn decode_systemd_value(value: &str) -> String {
    let Some(escaped) = value.strip_prefix("$'").and_then(|value| value.strip_suffix('\'')) else {
        return value.to_owned();
    };
    unescape_c_string(escaped)
}

fn unescape_c_string(value: &str) -> String {
    let mut characters = value.chars().peekable();
    let mut decoded = String::with_capacity(value.len());
    while let Some(character) = characters.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        let Some(escaped) = characters.next() else {
            decoded.push('\\');
            break;
        };
        if escaped == 'x' {
            let mut lookahead = characters.clone();
            let first = lookahead.next().and_then(hexadecimal_digit);
            let second = lookahead.next().and_then(hexadecimal_digit);
            if let (Some(first), Some(second)) = (first, second) {
                characters = lookahead;
                decoded.push(char::from(first * 16 + second));
                continue;
            }
        }
        decoded.push(match escaped {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            other => other,
        });
    }
    decoded
}

fn hexadecimal_digit(character: char) -> Option<u8> {
    match character {
        '0'..='9' => Some(character as u8 - b'0'),
        'a'..='f' => Some(character as u8 - b'a' + 10),
        'A'..='F' => Some(character as u8 - b'A' + 10),
        _ => None,
    }
}

pub(super) async fn read_manager_environment(dependencies: &SelfRestartDependencies) -> RestartEnvironment {
    if let Some(read_environment) = &dependencies.manager_environment {
        return read_environment();
    }
    #[cfg(target_os = "linux")]
    {
        read_systemd_user_environment().await.unwrap_or_else(|error| {
            report_systemd_environment_error("Pi restart", &error);
            RestartEnvironment::new()
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        RestartEnvironment::new()
    }
}

#[cfg(target_os = "linux")]
async fn read_systemd_user_environment() -> Result<RestartEnvironment, String> {
    let mut command = tokio::process::Command::from(pi_js_compat::node_child_process::node_command("systemctl"));
    command
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(
        Duration::from_millis(SYSTEMD_USER_ENVIRONMENT_TIMEOUT_MS),
        command.output(),
    )
    .await;
    // Node `execFileSync` error messages: spawn failures and the timeout are `spawnSync <file> <code>`,
    // a failing status is `Command failed: <file> <args>` plus `\n<stderr>` when stderr is not empty.
    let output = match output {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            let code = pi_js_compat::node_fs::node_error_code(&error);
            return Err(format!("spawnSync systemctl {code}"));
        }
        Err(_) => return Err("spawnSync systemctl ETIMEDOUT".to_owned()),
    };
    if !output.status.success() {
        let mut message = String::from("Command failed: systemctl --user show-environment");
        if !output.stderr.is_empty() {
            message.push('\n');
            message.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        return Err(message);
    }
    // Node's `encoding: "utf8"` decoding also replaces invalid output bytes.
    Ok(parse_systemd_environment(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(target_os = "linux")]
fn report_systemd_environment_error(source: &str, error: &str) {
    pi_coding_agent_base::console::console_error(format!(
        "{source}: could not read the systemd user environment: {error}"
    ));
}

/// The environment of an ordinary pi server worker: the server's own, with the user manager's current
/// values over it. The server can be older than the graphical login that set them.
#[cfg(target_os = "linux")]
pub async fn read_worker_environment() -> RestartEnvironment {
    let own = read_current_environment();
    match read_systemd_user_environment().await {
        Ok(manager) => merge_manager_environment_overrides(own, &manager),
        Err(error) => {
            report_systemd_environment_error("pi server: worker start", &error);
            own
        }
    }
}

/// `buildSelfRestartEnv` with manager overrides applied before handoff values.
pub fn build_self_restart_env(
    request: &SelfRestartRequest,
    base: &RestartEnvironment,
    manager_environment: &RestartEnvironment,
    current_pid: u32,
) -> RestartEnvironment {
    let environment = merge_manager_environment_overrides(base.clone(), manager_environment);
    let environment = insert_self_restart_request_environment(environment, request, current_pid);
    order_environment_like_javascript(&environment)
}

fn insert_self_restart_request_environment(
    mut environment: RestartEnvironment,
    request: &SelfRestartRequest,
    current_pid: u32,
) -> RestartEnvironment {
    environment.insert(ENV_SELF_RESTART_REQUEST.into(), "1".into());
    environment.insert(ENV_SELF_RESTART_SESSION.into(), request.session_file.clone());
    environment.insert(
        ENV_SELF_RESTART_PROMPT.into(),
        request.prompt.clone().unwrap_or_default(),
    );
    environment.insert(
        ENV_SELF_RESTART_OLD_PID.into(),
        request.old_pid.unwrap_or(current_pid).to_string().into(),
    );
    environment.insert(
        ENV_SELF_RESTART_INTERRUPTED_RUN.into(),
        if request.interrupted_run == Some(true) {
            "1".into()
        } else {
            "".into()
        },
    );
    environment
}

fn order_environment_like_javascript(environment: &RestartEnvironment) -> RestartEnvironment {
    // Object spread/entries puts array-index keys first and retains all other
    // insertion positions, including overwritten restart variables.
    let keys: JsObject = environment.keys().map(|key| (key.clone(), JsValue::Null)).collect();
    pi_js_compat::js_json::object_entries_lossless(&keys)
        .into_iter()
        .map(|(key, _)| (key.clone(), environment[key].clone()))
        .collect()
}

fn merge_manager_environment_overrides(
    mut environment: RestartEnvironment,
    manager_environment: &RestartEnvironment,
) -> RestartEnvironment {
    for (name, value) in manager_environment {
        let launch_owns_name = LAUNCH_OWNED_ENVIRONMENT_VARIABLES
            .iter()
            .any(|launch_owned| name == *launch_owned);
        if !launch_owns_name {
            environment.insert(name.clone(), value.clone());
        }
    }
    environment
}

pub(super) fn read_current_environment() -> RestartEnvironment {
    pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}
