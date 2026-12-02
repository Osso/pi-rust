//! Local grant administration and delivery to a managed session.

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::{js_format, js_json};

use crate::cli::server_command::CommandContext;
use crate::cli::server_hub_requests::HubRequest;
use crate::cli::server_remote_grants::{Grantee, RemoteGrantStore};
use pi_coding_agent_base::server_wire::server_host_id;

const INVALID_DELIVERY_REPLY: &str = "Invalid remote grant delivery response";

enum LocalGrantCommand {
    Issue,
    List,
    Revoke,
}

/// In these commands, `hostId` names the grantee, not a forwarding destination.
pub(super) async fn dispatch_local_grant_admin(context: &CommandContext<'_>) -> bool {
    let Some(command) = context.frame.get("type").and_then(JsValue::as_string) else {
        return false;
    };
    let operation = match command {
        command if command == "grant_remote_execution" => LocalGrantCommand::Issue,
        command if command == "list_remote_grants" => LocalGrantCommand::List,
        command if command == "revoke_remote_execution" => LocalGrantCommand::Revoke,
        _ => return false,
    };
    if context.client.lock().expect("client lock").via_hub_link {
        context.fail(
            "not_allowed",
            js_format!("{} requires a local connection to the grantor", command),
        );
        return true;
    }
    let result = match operation {
        LocalGrantCommand::Issue => grant_remote_execution(context).await,
        LocalGrantCommand::List => list_remote_grants(context),
        LocalGrantCommand::Revoke => revoke_remote_execution(context),
    };
    if let Err(error) = result {
        context.fail("server_error", error);
    }
    true
}

async fn grant_remote_execution(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(grantee) = read_grantee(context.frame) else {
        context.fail("invalid_request", "grant_remote_execution needs hostId and sessionId");
        return Ok(());
    };
    let grantor_host_id = server_host_id();
    if grantee.host_id == grantor_host_id {
        context.fail("invalid_request", "The grantee must be on another machine");
        return Ok(());
    }
    let request = context.state.hub_request.lock().expect("hub request lock").clone();
    let Some(request) = request else {
        context.fail("not_hub", "Remote grants require server.hub to be configured");
        return Ok(());
    };
    issue_and_deliver_remote_grant(context, &request, &grantee, grantor_host_id).await
}

async fn issue_and_deliver_remote_grant(
    context: &CommandContext<'_>,
    request: &HubRequest,
    grantee: &Grantee,
    grantor_host_id: JsString,
) -> Result<(), JsString> {
    let store = configured_grant_store()?;
    let token = store.issue_remote_grant(grantee).map_err(|error| error.to_string())?;
    let frame = JsObject::from([
        ("type".into(), JsValue::String("store_remote_grant".into())),
        ("hostId".into(), JsValue::String(grantee.host_id.clone())),
        ("sessionId".into(), JsValue::String(grantee.session_id.clone())),
        ("grantorHostId".into(), JsValue::String(grantor_host_id)),
        ("token".into(), JsValue::String(token.clone())),
    ]);
    let reply = request.request(frame).await;
    if reply.get("success").and_then(JsValue::as_bool) == Some(true) {
        context.respond(js_json!({}));
        return Ok(());
    }
    store
        .revoke_remote_grant_token(&token)
        .map_err(|error| error.to_string())?;
    fail_delivery(context, grantee, &reply)
}

fn fail_delivery(context: &CommandContext<'_>, grantee: &Grantee, reply: &JsValue) -> Result<(), JsString> {
    let error = reply.get("error").ok_or(INVALID_DELIVERY_REPLY)?;
    let code = frame_string(error, "code").ok_or(INVALID_DELIVERY_REPLY)?;
    let message = if code == "not_managed" {
        js_format!(
            "Session {} on {} is not a running server worker. Start it first.",
            grantee.session_id,
            grantee.host_id,
        )
    } else {
        frame_string(error, "message").ok_or(INVALID_DELIVERY_REPLY)?.clone()
    };
    context.fail(code.clone(), message);
    Ok(())
}

/// Accept a delivery only if this server owns the target worker.
pub(super) fn store_remote_grant(context: &CommandContext<'_>) -> Result<(), JsString> {
    let frame = context.frame;
    let session_id = frame.get("sessionId").and_then(JsValue::as_string);
    let grantor_host_id = frame.get("grantorHostId").and_then(JsValue::as_string);
    let token = frame
        .get("token")
        .and_then(JsValue::as_string)
        .filter(|token| !token.is_empty());
    let (Some(session_id), Some(grantor_host_id), Some(token)) = (session_id, grantor_host_id, token) else {
        context.fail(
            "invalid_request",
            "store_remote_grant needs sessionId, grantorHostId and token",
        );
        return Ok(());
    };
    let workers = context.state.workers.lock().expect("server worker map lock");
    if !workers.contains_key(session_id) {
        drop(workers);
        context.fail("not_managed", "Session is not owned by this server");
        return Ok(());
    }
    let session_id = session_id
        .to_utf8()
        .map_err(|_| js_format!("Invalid session ID for a remote grant: {}", session_id))?;
    // Serialize held-map writes with each other and the worker ownership check.
    configured_grant_store()?
        .store_held_remote_grant(&session_id, grantor_host_id, token)
        .map_err(|error| error.to_string())?;
    drop(workers);
    context.respond(js_json!({}));
    Ok(())
}

fn frame_string<'a>(value: &'a JsValue, key: &str) -> Option<&'a JsString> {
    value.get(key).and_then(JsValue::as_string)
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
    let Some(grantee) = read_grantee(context.frame) else {
        context.fail("invalid_request", "revoke_remote_execution needs hostId and sessionId");
        return Ok(());
    };
    configured_grant_store()?
        .revoke_remote_grants(&grantee)
        .map_err(|error| error.to_string())?;
    context.respond(js_json!({}));
    Ok(())
}

fn read_grantee(frame: &JsObject) -> Option<Grantee> {
    Some(Grantee {
        host_id: nonempty_string(frame, "hostId")?,
        session_id: nonempty_string(frame, "sessionId")?,
    })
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
