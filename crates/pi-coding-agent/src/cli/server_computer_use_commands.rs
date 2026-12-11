//! Per-session computer use administration: `set_computer_use` and `list_computer_use`.

use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::{js_format, js_json};

use crate::cli::server_command::CommandContext;
use crate::cli::server_session_admin::find_admin_session;
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{list_session_computer_use, write_session_computer_use};

enum ComputerUseCommand {
    Set,
    List,
}

/// Handles the computer use commands, which only a local client may send.
pub(super) fn dispatch_local_computer_use_admin(context: &CommandContext<'_>) -> bool {
    let Some(command) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let operation = match command {
        command if command == "set_computer_use" => ComputerUseCommand::Set,
        command if command == "list_computer_use" => ComputerUseCommand::List,
        _ => return false,
    };
    if context.client.lock().expect("client lock").via_hub_link {
        context.fail("not_allowed", js_format!("{} requires a local connection", command));
        return true;
    }
    let result = match operation {
        ComputerUseCommand::Set => set_computer_use(context),
        ComputerUseCommand::List => list_computer_use(context),
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

fn set_computer_use(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(enabled) = context.frame.get("enabled").and_then(JsValue::as_bool) else {
        context.fail(
            "invalid_request",
            "set_computer_use needs sessionId and a boolean enabled",
        );
        return Ok(());
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session_string(&session, "sessionId")?;
    let session_path = session_string(&session, "sessionPath")?;
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    write_session_computer_use(control_db, session_path, session_id, enabled)
        .map_err(|error| error.message().clone())?;
    context.publish_updates();
    context.respond(js_json!({}));
    Ok(())
}

fn session_string(session: &pi_js_compat::js_json::JsObject, key: &str) -> Result<JsString, JsString> {
    session
        .get(key)
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| js_format!("Session summary has no {}", key))
}

fn list_computer_use(context: &CommandContext<'_>) -> Result<(), JsString> {
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let sessions = list_session_computer_use(control_db)
        .map_err(|error| error.message().clone())?
        .into_iter()
        .map(|session| {
            js_json!({
                "sessionId": session.session_id,
                "sessionPath": session.session_path,
                "updatedAt": session.updated_at,
            })
        })
        .collect();
    context.respond(js_json!({"sessions": JsValue::Array(sessions)}));
    Ok(())
}
