//! Host administration for managed project users, never a worker RPC.
use super::{CommandContext, JsObject, JsValue, targets_spoke};
use pi_js_compat::js_json::parse_lossless;
use tokio::process::Command;

const HELPER: &str = "/usr/local/libexec/pi-project-quota";

pub(super) async fn dispatch(context: &CommandContext<'_>) -> bool {
    let Some(kind) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let action = match kind.to_utf8().as_deref() {
        Ok("list_project_quotas") => "list",
        Ok("set_project_quota") => "set",
        Ok("set_account_quota") => "set-account",
        Ok("create_project") => "create",
        _ => return false,
    };
    if targets_spoke(context) || context.client.lock().expect("client lock").via_hub_link {
        context.fail("not_allowed", "Project quotas require a local connection");
    } else if !cfg!(target_os = "linux") || !context.state.file_manager_pilot {
        context.fail("unavailable", "Project quotas are not enabled on this server");
    } else {
        let args = if action == "list" {
            Ok(vec!["list".to_owned()])
        } else if action == "set-account" {
            account_write_arguments(context.frame)
        } else {
            write_arguments(context.frame, action)
        };
        match args {
            Ok(args) => match run_helper(args).await {
                Ok(data) => context.respond(data),
                Err((code, message)) => context.fail(code, message),
            },
            Err(message) => context.fail("invalid_request", message),
        }
    }
    true
}

pub(super) fn account_write_arguments(frame: &JsObject) -> Result<Vec<String>, &'static str> {
    let user = frame
        .get("user")
        .and_then(JsValue::as_string)
        .and_then(|id| id.to_utf8().ok())
        .ok_or("Missing user")?;
    if user != "allison" {
        return Err("Invalid user");
    }
    let bytes = frame
        .get("diskMaxBytes")
        .ok_or("diskMaxBytes")?
        .as_u64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
        .ok_or("Expected a positive integer byte count")?;
    Ok(vec!["set-account".to_owned(), user, bytes.to_string()])
}

pub(super) fn write_arguments(frame: &JsObject, action: &str) -> Result<Vec<String>, &'static str> {
    let project = frame
        .get("projectId")
        .and_then(JsValue::as_string)
        .and_then(|id| id.to_utf8().ok())
        .ok_or("Missing projectId")?;
    if !crate::cli::server_worker::valid_project_id(&project) {
        return Err("Invalid projectId");
    }
    let mut args = vec![action.to_owned(), project];
    for field in ["diskMaxBytes", "memoryHighBytes", "memoryMaxBytes"] {
        let value = frame.get(field).ok_or(field)?;
        if field != "diskMaxBytes" && matches!(value, JsValue::Null) {
            args.push("max".to_owned());
        } else {
            let bytes = value
                .as_u64()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                .ok_or("Expected a positive integer byte count")?;
            args.push(bytes.to_string());
        }
    }
    Ok(args)
}

pub(super) async fn run_helper(args: Vec<String>) -> Result<JsValue, (&'static str, String)> {
    let output = Command::new("sudo").args(["-n", HELPER]).args(args).output().await;
    let output = match output {
        Ok(output) => output,
        Err(error) => return Err(("server_error", format!("Cannot run project quota helper: {error}"))),
    };
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let code = if output.status.code() == Some(65) {
            "invalid_request"
        } else {
            "server_error"
        };
        return Err((code, reason.trim().to_owned()));
    }
    let data = std::str::from_utf8(&output.stdout)
        .ok()
        .and_then(|text| parse_lossless(text).ok());
    match data {
        Some(data) if data.get("projects").and_then(JsValue::as_array).is_some() => Ok(data),
        _ => Err((
            "server_error",
            "Invalid project quota read-back; refresh before retrying".to_owned(),
        )),
    }
}
