//! Local operator commands for the grantor's issued store.

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::{js_format, js_json};

use crate::cli::server_command::CommandContext;
use crate::cli::server_remote_grants::{Grantee, RemoteGrantStore};

/// In these commands, `hostId` names the grantee, not a forwarding destination.
pub(super) fn dispatch_local_grant_admin(context: &CommandContext<'_>) -> bool {
    let Some(command) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let run: fn(&CommandContext<'_>) -> Result<(), JsString> = match command {
        command if command == "list_remote_grants" => list_remote_grants,
        command if command == "revoke_remote_execution" => revoke_remote_execution,
        _ => return false,
    };
    let via_hub_link = context.client.lock().expect("client lock").via_hub_link;
    if via_hub_link {
        context.fail(
            "not_allowed",
            js_format!("{} requires a local connection to the grantor", command),
        );
    } else if let Err(error) = run(context) {
        context.fail("server_error", error);
    }
    true
}

fn list_remote_grants(context: &CommandContext<'_>) -> Result<(), JsString> {
    let records = configured_grant_store()?
        .list_issued_remote_grants()
        .map_err(|error| error.to_string())?;
    let grants = records
        .into_iter()
        .map(|record| {
            js_json!({
                "hostId": record.host_id,
                "sessionId": record.session_id,
                "createdAt": record.created_at,
            })
        })
        .collect();
    context.respond(js_json!({"grants": JsValue::Array(grants)}));
    Ok(())
}

fn revoke_remote_execution(context: &CommandContext<'_>) -> Result<(), JsString> {
    let host_id = nonempty_string(context.frame, "hostId");
    let session_id = nonempty_string(context.frame, "sessionId");
    let (Some(host_id), Some(session_id)) = (host_id, session_id) else {
        context.fail("invalid_request", "revoke_remote_execution needs hostId and sessionId");
        return Ok(());
    };
    configured_grant_store()?
        .revoke_remote_grants(&Grantee { host_id, session_id })
        .map_err(|error| error.to_string())?;
    context.respond(js_json!({}));
    Ok(())
}

fn nonempty_string(frame: &JsObject, key: &str) -> Option<JsString> {
    frame
        .get(key)
        .and_then(JsValue::as_string)
        .filter(|text| !text.is_empty())
        .cloned()
}

fn configured_grant_store() -> Result<RemoteGrantStore, JsString> {
    let agent_dir = crate::config::get_agent_dir().map_err(|error| error.message().clone())?;
    Ok(RemoteGrantStore::new(encode_node_utf8(&agent_dir)))
}
