//! Per-session capability flag administration: `set_<flag>` and `list_<flag>` for every
//! [`SessionCapability`] (computer use, local network, browser use, WARP access).

use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::{js_format, js_json};

use crate::cli::server_command::CommandContext;
use crate::cli::server_session_admin::find_admin_session;
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{
    SessionCapability, list_session_capability, write_project_capability, write_session_capability,
};

enum FlagCommand {
    Set,
    List,
}

fn parse_command(command: &str) -> Option<(FlagCommand, SessionCapability)> {
    let (operation, name) = match command.split_once('_')? {
        ("set", name) => (FlagCommand::Set, name),
        ("list", name) => (FlagCommand::List, name),
        _ => return None,
    };
    Some((operation, SessionCapability::from_name(name)?))
}

/// Handles the flag commands, which only a local client may send.
pub(super) async fn dispatch_local_session_flag_admin(context: &CommandContext<'_>) -> bool {
    let Some(command) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let Some((operation, capability)) = parse_command(&command.to_utf8_lossy()) else {
        return false;
    };
    if context.client.lock().expect("client lock").via_hub_link {
        context.fail("not_allowed", js_format!("{} requires a local connection", command));
        return true;
    }
    let result = match operation {
        FlagCommand::Set => set_flag(context, capability).await,
        FlagCommand::List => list_flag(context, capability),
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

async fn set_flag(context: &CommandContext<'_>, capability: SessionCapability) -> Result<(), JsString> {
    let Some(enabled) = context.frame.get("enabled").and_then(JsValue::as_bool) else {
        let message = format!("set_{} needs a boolean enabled", capability.name());
        context.fail("invalid_request", message.as_str());
        return Ok(());
    };
    let Some(session) = find_admin_session(context)? else {
        return Ok(());
    };
    let session_id = session_string(&session, "sessionId")?;
    let session_path = session_string(&session, "sessionPath")?;
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let project = session.contains_key("projectId");
    if project {
        write_project_capability(&control_db, capability, &session_path, &session_id, enabled)
    } else {
        write_session_capability(control_db.clone(), capability, &session_path, &session_id, enabled)
    }
    .map_err(|error| error.message().clone())?;
    if capability == SessionCapability::LocalNetwork {
        if let Some(hub) = context.state.hub.lock().expect("server hub lock").as_ref() {
            hub.local_network_changed(None);
        } else if let Some(link) = context.state.spoke_link.lock().expect("spoke link lock").as_ref() {
            link.local_network_changed();
        }
    }
    #[cfg(target_os = "linux")]
    if capability == SessionCapability::LocalNetwork {
        use crate::cli::server_local_network::{apply_local_network, ordinary};
        // The row change stays even when the helper fails; the failure becomes server_error.
        let applied = if project {
            apply_local_network(context.state, &control_db, &session_path, enabled).await
        } else {
            ordinary::refresh(context.state).await
        };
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

fn list_flag(context: &CommandContext<'_>, capability: SessionCapability) -> Result<(), JsString> {
    let control_db = control_db_path().map_err(|error| error.message().clone())?;
    let sessions = list_session_capability(control_db, capability)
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
