//! Subscription quotas. The hub's host reads them with the `cliproxy` CLI, which holds the
//! management key; every other pi server asks the hub.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless};

use crate::cli::server_command::{CommandContext, ServerState};

pub(super) const COMMAND: &str = "list_subscription_quotas";
/// The CLI reads one login after the other and retries, so a slow provider can take minutes.
const TIMEOUT: Duration = Duration::from_secs(60);
const LOGIN_FIELDS: [&str; 8] = [
    "provider",
    "name",
    "priority",
    "success",
    "failed",
    "state",
    "plan",
    "quota_error",
];
const WINDOWS: [&str; 2] = ["weekly", "five_hour"];
const WINDOW_FIELDS: [&str; 2] = ["used_percent", "resets_at"];

/// Asks the hub for a session of this server.
pub(super) async fn request(state: &ServerState, payload: &JsValue) -> Result<JsValue, JsString> {
    let hub = state.hub_request.lock().expect("hub request lock").clone();
    let hub = hub.ok_or_else(|| JsString::from("This pi server has no hub that can read the quotas"))?;
    let mut frame = JsObject::new();
    frame.insert("type".into(), JsValue::String(COMMAND.into()));
    if let Some(provider) = payload.get("provider") {
        frame.insert("provider".into(), provider.clone());
    }
    let reply = hub.request(frame).await;
    match reply.get("data") {
        Some(quotas) if reply.get("success") == Some(&JsValue::Bool(true)) => Ok(quotas.clone()),
        _ => Err(reply["error"]["message"]
            .as_string()
            .cloned()
            .unwrap_or_else(|| "The hub did not return the quotas".into())),
    }
}

/// The hub side of [`request`].
pub(super) async fn list(context: &CommandContext<'_>) -> Result<(), JsString> {
    let provider = match requested_provider(context.frame) {
        Ok(provider) => provider,
        Err(message) => {
            context.fail("invalid_request", message);
            return Ok(());
        }
    };
    let home = pi_js_compat::node_os::homedir().map_err(|error| error.message)?;
    match read_quotas(&PathBuf::from(encode_node_utf8(&home)), provider, TIMEOUT).await {
        Ok(quotas) => context.respond(quotas),
        Err(message) => context.fail("quota_unavailable", message),
    }
    Ok(())
}

fn requested_provider(frame: &JsObject) -> Result<Option<&'static str>, &'static str> {
    let Some(provider) = frame.get("provider") else {
        return Ok(None);
    };
    ["claude", "codex"]
        .into_iter()
        .find(|name| provider.as_string() == Some(&JsString::from(*name)))
        .map(Some)
        .ok_or("provider must be claude or codex")
}

/// Exit code 1 with a list means that some logins could not be read; the list says which.
async fn read_quotas(home: &Path, provider: Option<&str>, timeout: Duration) -> Result<JsValue, String> {
    let mut command = tokio::process::Command::new(home.join(".cargo/bin/cliproxy"));
    command
        .args(["--json", "quota"])
        .env_clear()
        .env("HOME", home)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(provider) = provider {
        command.args(["--provider", provider]);
    }
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("Reading the quotas took longer than {} s", timeout.as_secs()))?
        .map_err(|error| format!("Cannot start the quota command: {error}"))?;
    if let Ok(JsValue::Array(ref logins)) = parse_lossless(String::from_utf8_lossy(&output.stdout).as_ref()) {
        return Ok(JsValue::Array(logins.iter().map(contract_login).collect()));
    }
    // The text stays in the server log: it comes from a program that holds a key.
    eprintln!(
        "pi server: quota command failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Err(format!(
        "The quota command failed ({}); the pi server log on the hub has the reason",
        output.status
    ))
}

/// Copies only the known fields, so that no other field of the CLI can reach a session.
fn contract_login(login: &JsValue) -> JsValue {
    let mut row = copy_plain_fields(login, &LOGIN_FIELDS);
    if let Some(quota) = login.get("quota") {
        let windows = WINDOWS.map(|name| {
            let window = quota.get(name).filter(|window| window.as_object().is_some());
            let fields = window.map_or(JsValue::Null, |window| {
                JsValue::Object(copy_plain_fields(window, &WINDOW_FIELDS))
            });
            (name, fields)
        });
        row.insert("quota".into(), JsValue::object(windows));
    }
    JsValue::Object(row)
}

fn copy_plain_fields(source: &JsValue, names: &[&str]) -> JsObject {
    let is_plain = |value: &&JsValue| !matches!(value, JsValue::Object(_) | JsValue::Array(_));
    names
        .iter()
        .filter_map(|name| Some(((*name).into(), source.get(name).filter(is_plain)?.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;

    fn home_with_cli(script: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let program = home.path().join(".cargo/bin/cliproxy");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        let source = home.path().join("script");
        std::fs::write(&source, format!("#!/bin/sh\n{script}\n")).unwrap();
        // A child of a parallel test can inherit a file open for writing here; starting it then fails with ETXTBSY.
        let copied = std::process::Command::new("cp").arg(&source).arg(&program).status();
        assert!(copied.unwrap().success());
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        home
    }

    #[tokio::test]
    async fn a_partial_result_keeps_every_login_and_drops_unknown_fields() {
        let home = home_with_cli(
            r#"cat <<'END'
[{"failed":32,"name":"a.json","priority":100,"provider":"claude","plan":"claude_team","token":"sk-hidden","quota":{"five_hour":null,"key":"sk-hidden","weekly":{"resets_at":"2026-12-24T00:00:00+00:00","used_percent":44.5,"raw":{"token":"sk-hidden"}}},"state":"ready","success":6132},
 {"failed":1,"name":"b.json","priority":2,"provider":"codex","quota_error":"provider HTTP 401","state":"quota blocked","success":0}]
END
exit 1"#,
        );
        let quotas = read_quotas(home.path(), None, TIMEOUT).await.unwrap();
        assert_eq!(
            quotas,
            js_json!([
                {"provider":"claude","name":"a.json","priority":100,"success":6132,"failed":32,"state":"ready","plan":"claude_team",
                 "quota":{"weekly":{"used_percent":44.5,"resets_at":"2026-12-24T00:00:00+00:00"},"five_hour":null}},
                {"provider":"codex","name":"b.json","priority":2,"success":0,"failed":1,"state":"quota blocked",
                 "quota_error":"provider HTTP 401"}
            ])
        );
    }

    #[tokio::test]
    async fn a_failed_command_and_a_timeout_are_errors_without_the_program_text() {
        let home = home_with_cli("echo 'cliproxy: refused sk-hidden' >&2; exit 1");
        let error = read_quotas(home.path(), None, TIMEOUT).await.unwrap_err();
        assert!(
            error.contains("exit status: 1") && !error.contains("sk-hidden"),
            "{error}"
        );

        let home = home_with_cli("exec sleep 30");
        let error = read_quotas(home.path(), None, Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(error.contains("took longer"), "{error}");
    }

    #[tokio::test]
    async fn the_command_gets_only_the_provider_and_home() {
        let home = home_with_cli(r#"printf '[{"name":"%s %s","state":"%s"}]' "$*" "$HOME" "$PATH_FROM_PI""#);
        let quotas = read_quotas(home.path(), Some("codex"), TIMEOUT).await.unwrap();
        let expected = format!("--json quota --provider codex {}", home.path().display());
        assert_eq!(quotas, js_json!([{"name": expected, "state": ""}]));
    }
}
