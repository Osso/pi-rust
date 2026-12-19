//! Live computer use and browser use permission of a running session, for its own tool processes
//! and for a target host that asks on behalf of a granted remote tool session or child. A target
//! host also asks for the local network flag, which needs no grant (user decision 2026-12-15).

use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue};

use crate::cli::server_command::CommandContext;
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{SessionCapability, list_session_capability, read_session_capability};

/// For computer use and browser use the grantee must still own both the running session and the
/// matching grant; local network needs only the running session. The frame names the capability
/// (`computer_use`, `browser_use` or `local_network`); a frame without one asks for computer use.
pub(super) fn check_remote(context: &CommandContext<'_>) -> Result<(), JsString> {
    let field = |key: &str| {
        context
            .frame
            .get(key)
            .and_then(JsValue::as_string)
            .ok_or_else(|| JsString::from("Missing grant identity"))
    };
    let capability = match context.frame.get("capability").and_then(JsValue::as_string) {
        None => SessionCapability::ComputerUse,
        Some(name) => match SessionCapability::from_name(&name.to_utf8_lossy()) {
            Some(
                capability @ (SessionCapability::ComputerUse
                | SessionCapability::BrowserUse
                | SessionCapability::LocalNetwork
                | SessionCapability::ServerControl),
            ) => capability,
            _ => {
                context.fail(
                    "invalid_request",
                    "capability must be computer_use, browser_use, local_network or server_control",
                );
                return Ok(());
            }
        },
    };
    let id = field("sessionId")?;
    let host = field("grantorHostId")?;
    if capability == SessionCapability::LocalNetwork {
        let enabled = running_permission(context.state, id, capability)?;
        context.respond(js_json!({"enabled":enabled}));
        return Ok(());
    }
    if capability == SessionCapability::ServerControl {
        let db = control_db_path().map_err(|error| error.message().clone())?;
        let enabled = crate::cli::server_access::local_root_has_server_control(&db, &id.to_utf8_lossy());
        context.respond(js_json!({"enabled":enabled}));
        return Ok(());
    }
    let hash = field("grantHash")?;
    let store = crate::cli::server_remote_grants::RemoteGrantStore::new(
        crate::config::get_agent_dir()
            .map_err(|e| e.message().clone())?
            .to_utf8_lossy(),
    );
    let held = store
        .holds_grant(&id.to_utf8_lossy(), host, &hash.to_utf8_lossy())
        .map_err(|e| e.to_string())?;
    let enabled = held && running_permission(context.state, id, capability)?;
    context.respond(js_json!({"enabled":enabled}));
    Ok(())
}

/// Whether `capability` is on for the running, non-tool session `id`: its own flag or an
/// ancestor's; a managed project session counts only its own validated row.
pub(super) fn running_permission(
    state: &crate::cli::server_command::ServerState,
    id: &JsString,
    capability: SessionCapability,
) -> Result<bool, JsString> {
    let Some(worker) = crate::cli::server_command_handlers::find_worker(state, id) else {
        return Ok(false);
    };
    let (path, project) = {
        let worker = worker.lock().expect("worker state lock");
        if worker.tool_session || worker.session_id != *id {
            return Ok(false);
        }
        (worker.session_path.clone(), worker.project_worker)
    };
    let Some(path) = path else { return Ok(false) };
    let db = control_db_path().map_err(|e| e.message().clone())?;
    let allowed = if project {
        list_session_capability(db, capability)
            .map(|rows| rows.iter().any(|row| &row.session_id == id && row.session_path == path))
    } else {
        read_session_capability(db, capability, path)
    };
    allowed.map_err(|e| e.message().clone())
}
