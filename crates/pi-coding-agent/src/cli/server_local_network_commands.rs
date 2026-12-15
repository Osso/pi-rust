//! Per-session local network administration: `set_local_network` and `list_local_network`.

use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::{js_format, js_json};

use crate::cli::server_command::CommandContext;
use crate::cli::server_session_admin::find_admin_session;
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{
    SessionCapability, list_session_capability, write_project_capability, write_session_capability,
};

enum LocalNetworkCommand {
    Set,
    List,
}

/// Handles the local network commands, which only a local client may send.
pub(super) async fn dispatch_local_local_network_admin(context: &CommandContext<'_>) -> bool {
    let Some(command) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let operation = match command {
        command if command == "set_local_network" => LocalNetworkCommand::Set,
        command if command == "list_local_network" => LocalNetworkCommand::List,
        _ => return false,
    };
    if context.client.lock().expect("client lock").via_hub_link {
        context.fail("not_allowed", js_format!("{} requires a local connection", command));
        return true;
    }
    let result = match operation {
        LocalNetworkCommand::Set => set_local_network(context).await,
        LocalNetworkCommand::List => list_local_network(context),
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

async fn set_local_network(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(enabled) = context.frame.get("enabled").and_then(JsValue::as_bool) else {
        context.fail("invalid_request", "set_local_network needs a boolean enabled");
        return Ok(());
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session_string(&session, "sessionId")?;
    let session_path = session_string(&session, "sessionPath")?;
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    if session.contains_key("projectId") {
        write_project_capability(
            &control_db,
            SessionCapability::LocalNetwork,
            &session_path,
            &session_id,
            enabled,
        )
    } else {
        write_session_capability(
            control_db,
            SessionCapability::LocalNetwork,
            &session_path,
            &session_id,
            enabled,
        )
    }
    .map_err(|error| error.message().clone())?;
    #[cfg(target_os = "linux")]
    if session.contains_key("projectId") {
        // The row change stays even when the helper fails; the failure becomes server_error.
        let applied = crate::cli::server_local_network::apply_local_network(
            context.state,
            &control_db_path().map_err(|error| error.message().clone())?,
            &session_path,
            enabled,
        )
        .await;
        if let Err(error) = applied {
            context.publish_updates();
            context.fail("server_error", error);
            return Ok(());
        }
    }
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

fn list_local_network(context: &CommandContext<'_>) -> Result<(), JsString> {
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let sessions = list_session_capability(control_db, SessionCapability::LocalNetwork)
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
