//! Supervisor session availability (`supervisor/ensure-running.ts`).

use pi_js_compat::js_format;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;

use crate::core::host_relay_client::RelaySettings;
use crate::core::host_relay_resident::{ensure_relay_running, is_relay_running, relay_settings_from_global};
use crate::core::runtime_process::is_verified_pi_runtime_process;
use crate::core::session_control_db::read_session_health;
use crate::supervisor::mail::{SupervisorAddress, is_remote_host};
use crate::utils::paths::process_cwd;

pub type StartRelay = Arc<
    dyn Fn(JsString, Option<RelaySettings>) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync,
>;

pub struct EnsureSupervisorAvailableInput {
    pub control_db_path: JsString,
    pub start_relay: Option<StartRelay>,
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
    let global_settings = manager.get_global_settings();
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
    Ok((SupervisorAddress { session_id, host }, global_settings))
}

async fn ensure_remote_relay(
    input: &EnsureSupervisorAvailableInput,
    global_settings: &JsObject,
    address: &SupervisorAddress,
) -> Result<(), EnsureSupervisorAvailabilityError> {
    let Some(remote_host) = address.host.as_ref() else {
        return Err(availability_error("remote Supervisor host is missing"));
    };
    let path = input
        .control_db_path
        .to_utf8()
        .map_err(|error| availability_error(error.to_string()))?;
    if !is_relay_running(&path).map_err(availability_error)? {
        let settings = relay_settings_from_global(global_settings).map_err(availability_error)?;
        if let Some(start_relay) = &input.start_relay {
            start_relay(input.control_db_path.clone(), settings)
                .await
                .map_err(availability_error)?;
        } else {
            ensure_relay_running(&input.control_db_path, settings.as_ref())
                .await
                .map_err(availability_error)?;
        }
    }
    if !is_relay_running(&path).map_err(availability_error)? {
        return Err(availability_error(js_format!(
            "the relay to the Supervisor on host {} is not running",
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

/// Resolve the configured Supervisor and verify its local process or remote relay is available.
pub async fn ensure_supervisor_available(
    input: EnsureSupervisorAvailableInput,
) -> Result<SupervisorAddress, EnsureSupervisorAvailabilityError> {
    let (configured, global_settings) = read_configured_supervisor()?;
    if is_remote_host(configured.host.as_ref()) {
        ensure_remote_relay(&input, &global_settings, &configured).await?;
        return Ok(configured);
    }
    let local = SupervisorAddress {
        session_id: configured.session_id,
        host: None,
    };
    ensure_local_process(&input.control_db_path, &local)?;
    Ok(local)
}
