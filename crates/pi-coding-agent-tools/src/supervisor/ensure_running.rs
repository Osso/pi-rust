//! Supervisor session availability (`supervisor/ensure-running.ts`).

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;

use crate::core::runtime_process::is_verified_pi_runtime_process;
use crate::core::session_control_db::read_session_health;
use crate::supervisor::mail::{SupervisorAddress, is_remote_host};
use crate::utils::paths::process_cwd;

pub struct EnsureSupervisorAvailableInput {
    pub control_db_path: JsString,
}

#[derive(Debug)]
pub enum EnsureSupervisorAvailabilityError {
    NotRunning(SupervisorAddress),
    Error(NativeNodeError),
}

fn availability_error(message: impl Into<JsString>) -> EnsureSupervisorAvailabilityError {
    EnsureSupervisorAvailabilityError::Error(NativeNodeError::new("Error", message))
}

fn database_error(error: crate::core::session_control_db::ControlDbError) -> EnsureSupervisorAvailabilityError {
    availability_error(error.message().clone())
}

fn read_configured_supervisor() -> Result<(SupervisorAddress, JsObject), EnsureSupervisorAvailabilityError> {
    let cwd = process_cwd().map_err(|error| availability_error(error.message().clone()))?;
    let manager = pi_coding_agent_settings::core::settings_manager::SettingsManager::create(
        &cwd,
        None,
        pi_coding_agent_settings::core::settings_manager::SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(|error| availability_error(error.message().clone()))?;
    let settings = manager.get_merged_settings();
    let supervisor = settings.get("supervisor").and_then(JsValue::as_object);
    let session_id = supervisor
        .and_then(|settings| settings.get("sessionId"))
        .and_then(JsValue::as_string)
        .filter(|session_id| !session_id.is_empty())
        .cloned()
        .ok_or_else(|| availability_error("no Supervisor session is configured; set supervisor.sessionId"))?;
    let host = supervisor
        .and_then(|settings| settings.get("host"))
        .and_then(JsValue::as_string)
        .cloned();
    Ok((SupervisorAddress { session_id, host }, settings))
}

fn ensure_hub_configured(settings: &JsObject, remote_host: &JsString) -> Result<(), EnsureSupervisorAvailabilityError> {
    let hub = settings
        .get("server")
        .and_then(JsValue::as_object)
        .and_then(|server| server.get("hub"))
        .and_then(JsValue::as_string);
    if hub.is_none_or(JsString::is_empty) {
        return Err(availability_error(js_format!(
            "the Supervisor is on host {}, but this host has no pi server hub; set server.hub",
            remote_host
        )));
    }
    Ok(())
}

fn ensure_local_process(
    control_db_path: &JsString,
    address: &SupervisorAddress,
) -> Result<(), EnsureSupervisorAvailabilityError> {
    let pid = read_session_health(control_db_path.clone(), &address.session_id)
        .map_err(database_error)?
        .and_then(|health| health.pid);
    if pid.is_some_and(is_verified_pi_runtime_process) {
        return Ok(());
    }
    Err(EnsureSupervisorAvailabilityError::NotRunning(address.clone()))
}

/// Resolve the configured Supervisor and verify its local process or remote hub configuration.
pub async fn ensure_supervisor_available(
    input: EnsureSupervisorAvailableInput,
) -> Result<SupervisorAddress, EnsureSupervisorAvailabilityError> {
    let (configured, settings) = read_configured_supervisor()?;
    if let Some(host) = configured.host.as_ref().filter(|host| is_remote_host(Some(host))) {
        ensure_hub_configured(&settings, host)?;
        return Ok(configured);
    }
    let local = SupervisorAddress {
        session_id: configured.session_id,
        host: None,
    };
    ensure_local_process(&input.control_db_path, &local)?;
    Ok(local)
}
