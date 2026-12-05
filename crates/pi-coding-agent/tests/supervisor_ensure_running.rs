//! Port of `packages/coding-agent/test/supervisor-ensure-running.test.ts`.

use std::process::Command;

use pi_coding_agent::core::session_control_db::write_session_health;
use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionHealthRecord};
use pi_coding_agent::supervisor::ensure_running::{
    EnsureSupervisorAvailabilityError, EnsureSupervisorAvailableInput, ensure_supervisor_available,
};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use tempfile::TempDir;

fn run_availability_child(
    settings: Option<&str>,
    project_settings: Option<&str>,
    health_session: Option<&str>,
) -> JsValue {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    if let Some(settings) = settings {
        std::fs::write(agent_dir.join("settings.json"), settings).unwrap();
    }
    if let Some(settings) = project_settings {
        let project_settings_path = cwd.join(".pi");
        std::fs::create_dir_all(&project_settings_path).unwrap();
        std::fs::write(project_settings_path.join("settings.json"), settings).unwrap();
    }

    let control_db_path = temp.path().join("control.sqlite");
    let output_path = temp.path().join("availability.json");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "availability_child", "--ignored"])
        .current_dir(&cwd)
        .env("PI_CODING_AGENT_DIR", &agent_dir)
        .env("SUPERVISOR_CONTROL_DB_PATH", &control_db_path)
        .env("SUPERVISOR_AVAILABILITY_OUTPUT", &output_path)
        .env("SUPERVISOR_HEALTH_SESSION_ID", health_session.unwrap_or(""))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "availability child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::fs::read_to_string(output_path).unwrap();
    js_json::parse_lossless(output).unwrap()
}

#[tokio::test]
#[ignore = "spawned by isolated settings/environment tests"]
async fn availability_child() {
    let path: JsString = std::env::var("SUPERVISOR_CONTROL_DB_PATH").unwrap().into();
    if let Ok(session_id) = std::env::var("SUPERVISOR_HEALTH_SESSION_ID")
        && !session_id.is_empty()
    {
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        write_session_health(
            path.clone(),
            &SessionHealthRecord {
                session_id: session_id.into(),
                agent_generation: 1,
                pid: Some(std::process::id()),
                last_active_at: Some(now.clone()),
                last_checked_at: Some(now.clone()),
                check_status: SessionCheckStatus::Ok,
                checked_generation: Some(1),
                check_latency_ms: Some(1),
                updated_at: now,
            },
        )
        .unwrap();
    }
    let outcome = match ensure_supervisor_available(EnsureSupervisorAvailableInput { control_db_path: path }).await {
        Ok(address) => json!({"available":js_json::to_value(&address).unwrap()}),
        Err(EnsureSupervisorAvailabilityError::NotRunning(address)) => {
            json!({"notRunning":js_json::to_value(&address).unwrap()})
        }
        Err(EnsureSupervisorAvailabilityError::Error(error)) => json!({
            "error":{
                "name":error.name,
                "message":js_json::to_value(&error.message).unwrap()
            }
        }),
    };
    let path = std::env::var("SUPERVISOR_AVAILABILITY_OUTPUT").unwrap();
    let outcome = js_json::stringify_lossless(&outcome);
    std::fs::write(path, outcome).unwrap();
}

#[test]
fn reads_global_session_and_ignores_untrusted_project_settings() {
    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"user-session"}}"#),
        Some(r#"{"supervisor":{"sessionId":"project-session"}}"#),
        None,
    );
    assert_eq!(outcome, json!({"notRunning":{"sessionId":"user-session"}}));
}

#[test]
fn missing_session_configuration_returns_an_error_without_starting_a_process() {
    let outcome = run_availability_child(
        Some("{}"),
        Some(r#"{"supervisor":{"sessionId":"project-session"}}"#),
        None,
    );
    assert_eq!(
        outcome,
        json!({
            "error":{
                "name":"Error",
                "message":"no Supervisor session is configured; set supervisor.sessionId"
            }
        })
    );
}

/// Frozen `SettingsManager.create` records a malformed settings file as a load error
/// and continues with empty settings, so the missing-session error follows.
#[test]
fn malformed_settings_fall_back_to_the_missing_session_error() {
    let outcome = run_availability_child(Some("{\"supervisor\":"), None, None);
    assert_eq!(
        outcome,
        json!({
            "error":{
                "name":"Error",
                "message":"no Supervisor session is configured; set supervisor.sessionId"
            }
        })
    );
}

#[test]
fn configured_local_session_requires_a_verified_live_process() {
    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"live-session"}}"#),
        None,
        Some("live-session"),
    );
    assert_eq!(outcome, json!({"available":{"sessionId":"live-session"}}));
}

#[test]
fn remote_supervisor_waits_for_the_configured_hub_without_starting_a_process() {
    let outcome = run_availability_child(
        Some(
            r#"{"server":{"hub":"hub.example"},"supervisor":{"sessionId":"remote-session","host":"remote-supervisor.test"}}"#,
        ),
        None,
        None,
    );
    assert_eq!(
        outcome,
        json!({"available":{"sessionId":"remote-session","host":"remote-supervisor.test"}})
    );
}

#[test]
fn remote_supervisor_requires_a_configured_hub() {
    for settings in [
        r#"{"supervisor":{"sessionId":"remote-session","host":"remote-supervisor.test"}}"#,
        r#"{"server":{"hub":""},"relay":{"peer":"old.example"},"supervisor":{"sessionId":"remote-session","host":"remote-supervisor.test"}}"#,
    ] {
        let outcome = run_availability_child(Some(settings), None, None);
        assert_eq!(
            outcome,
            json!({"error":{"name":"Error","message":"the Supervisor is on host remote-supervisor.test, but this host has no pi server hub; set server.hub"}})
        );
    }
}
