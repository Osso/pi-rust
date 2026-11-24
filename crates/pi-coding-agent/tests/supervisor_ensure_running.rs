//! Port of `packages/coding-agent/test/supervisor-ensure-running.test.ts`.

use std::process::Command;

use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_coding_agent::core::session_control_db::write_session_health;
use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionHealthRecord};
use pi_coding_agent::supervisor::ensure_running::{EnsureSupervisorAvailabilityError, ensure_supervisor_available};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use tempfile::TempDir;

fn run_availability_child(
    settings: Option<&str>,
    project_settings: Option<&str>,
    health_session: Option<&str>,
    relay_present: bool,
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
        .env("SUPERVISOR_RELAY_PRESENT", if relay_present { "1" } else { "" })
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "availability child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::fs::read_to_string(output_path).unwrap();
    js_json::parse_lossless(output.into()).unwrap()
}

#[test]
#[ignore = "spawned by isolated settings/environment tests"]
fn availability_child() {
    let path: JsString = std::env::var("SUPERVISOR_CONTROL_DB_PATH").unwrap().into();
    if let Ok(session_id) = std::env::var("SUPERVISOR_HEALTH_SESSION_ID") {
        if !session_id.is_empty() {
            let now = "2099-01-01T00:00:00.000Z".to_owned();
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
    }
    if std::env::var("SUPERVISOR_RELAY_PRESENT").is_ok_and(|value| value == "1") {
        let identity = read_process_identity(std::process::id()).unwrap();
        let relay_identity = serde_json::json!({
            "pid": identity.pid,
            "startTimeTicks": identity.start_time_ticks,
            "version": pi_coding_agent::config::version()
        });
        let relay_path = format!("{}.relay.json", path.to_utf8().expect("test control path is UTF-8"));
        std::fs::write(relay_path, serde_json::to_vec(&relay_identity).unwrap()).unwrap();
    }
    let outcome = match ensure_supervisor_available(&path) {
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
    let outcome = js_json::stringify_lossless(&outcome)
        .to_utf8()
        .expect("test outcome is UTF-8");
    std::fs::write(path, outcome).unwrap();
}

#[test]
fn reads_global_session_and_ignores_untrusted_project_settings() {
    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"user-session"}}"#),
        Some(r#"{"supervisor":{"sessionId":"project-session"}}"#),
        None,
        false,
    );
    assert_eq!(outcome, json!({"notRunning":{"sessionId":"user-session"}}));
}

#[test]
fn missing_session_configuration_returns_an_error_without_starting_a_process() {
    let outcome = run_availability_child(
        Some("{}"),
        Some(r#"{"supervisor":{"sessionId":"project-session"}}"#),
        None,
        false,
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

#[test]
fn configured_local_session_requires_a_verified_live_process() {
    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"live-session"}}"#),
        None,
        Some("live-session"),
        false,
    );
    assert_eq!(outcome, json!({"available":{"sessionId":"live-session"}}));
}

#[test]
fn remote_session_requires_a_live_relay() {
    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"remote-session","host":"remote-supervisor.test"}}"#),
        None,
        None,
        false,
    );
    assert_eq!(
        outcome,
        json!({
            "error":{
                "name":"Error",
                "message":"the relay to the Supervisor on host remote-supervisor.test is not running"
            }
        })
    );

    let outcome = run_availability_child(
        Some(r#"{"supervisor":{"sessionId":"remote-session","host":"remote-supervisor.test"}}"#),
        None,
        None,
        true,
    );
    assert_eq!(
        outcome,
        json!({"available":{"sessionId":"remote-session","host":"remote-supervisor.test"}})
    );
}
