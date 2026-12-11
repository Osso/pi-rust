//! Stops the running background jobs of sessions that are about to be deleted (QA r135 F8).
//! Live runners get the canonical detached cancellation command; a dead runner's payload is
//! stopped by dead-runtime recovery.
use std::sync::Arc;
use std::time::{Duration, Instant};

use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString};

use crate::core::lifecycle_coordinator::{
    DetachedCancellationCommandInput, LifecycleCoordinator, LifecycleCoordinatorOptions,
};
use crate::core::multi_agent_store::{
    AgentSnapshot, detached_runtime_output_label, is_active_lifecycle, is_detached_runtime_agent,
};
use crate::core::runtime_process::{ProcessIdentity, is_process_identity_alive, read_process_identity};
use crate::core::session_control_db::{read_multi_agent_runtime_ownership, read_multi_agent_state};
use crate::core::sqlite::ControlDbError;
use crate::utils::iso_time::now_iso_string;

/// Bash runners kill a cancelled payload after a 1 s grace; Pyrun runners poll commands each second.
const RUNNER_EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const RUNNER_EXIT_POLL: Duration = Duration::from_millis(25);

struct StoppingJob {
    id: JsString,
    runner: ProcessIdentity,
}

/// Cancels every running background job of `paths` and waits until each live runner exits,
/// so no runner writes output or control rows after the deletion.
pub(super) async fn stop_background_jobs(db: &JsString, paths: &[JsString]) -> Result<(), JsString> {
    let mut stopping = Vec::new();
    let mut dead_runner = false;
    for path in paths {
        for job in read_running_background_jobs(db, path)? {
            match request_job_cancellation(db, path, &job)? {
                Some(runner) => stopping.push(StoppingJob { id: job.id, runner }),
                None => dead_runner = true,
            }
        }
    }
    if dead_runner {
        LifecycleCoordinator::reconcile_dead_detached_runtimes(db, &now_iso_string(), None)
            .map_err(|error| js_format!("Cannot stop orphaned background jobs: {}", error.message()))?;
    }
    wait_for_runner_exits(&stopping).await
}

/// Active detached Bash/Pyrun jobs recorded for one session.
pub(super) fn read_running_background_jobs(db: &JsString, path: &JsString) -> Result<Vec<AgentSnapshot>, JsString> {
    let state = read_multi_agent_state(db, path)
        .map_err(|error| js_format!("Cannot read background jobs of {}: {}", path, error.message()))?;
    let mut jobs = Vec::new();
    // Only detached rows can be background jobs; other agent rows are not parsed here.
    let detached = state
        .map(|state| state.agents)
        .unwrap_or_default()
        .into_iter()
        .filter(|agent| agent.get("detached").and_then(|value| value.as_bool()) == Some(true));
    for agent in detached {
        let agent: AgentSnapshot = js_json::from_value(&agent)
            .map_err(|error| js_format!("Cannot read background jobs of {}: {}", path, error.to_string()))?;
        if is_active_lifecycle(agent.lifecycle) && is_detached_runtime_agent(&agent) {
            jobs.push(agent);
        }
    }
    Ok(jobs)
}

/// Sends the detached cancellation command and returns the live runner to wait for; `None`
/// when no live runner owns the job.
fn request_job_cancellation(
    db: &JsString,
    path: &JsString,
    job: &AgentSnapshot,
) -> Result<Option<ProcessIdentity>, JsString> {
    let ownership = read_multi_agent_runtime_ownership(db, path, &job.id)
        .map_err(|error| js_format!("Cannot stop background job {}: {}", job.id, error.message()))?;
    let Some(ownership) = ownership else {
        return Ok(None);
    };
    let Some(runner) = ownership.process_identity.clone().filter(is_process_identity_alive) else {
        return Ok(None);
    };
    let current_process = read_process_identity(std::process::id())
        .map_err(|error| js_format!("Cannot stop background job {}: {}", job.id, error.message))?;
    let coordinator = LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: db.clone(),
        create_agent_id: Arc::new(|| Err(ControlDbError::new("session deletion creates no agents"))),
        now: Arc::new(now_iso_string),
        process_identity: current_process,
        session_path: path.clone(),
    });
    // A rejected mutation means the runner is already finishing the job; its exit is awaited
    // either way, and a runner that keeps running fails the deletion.
    coordinator
        .request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: job.clone(),
            ownership,
            output_label: detached_runtime_output_label(job).unwrap_or_default(),
            reason: Some("session deleted".into()),
            suppress_terminal_notification: Some(true),
        })
        .map_err(|error| js_format!("Cannot stop background job {}: {}", job.id, error.message()))?;
    Ok(Some(runner))
}

async fn wait_for_runner_exits(jobs: &[StoppingJob]) -> Result<(), JsString> {
    let deadline = Instant::now() + RUNNER_EXIT_TIMEOUT;
    loop {
        let running: Vec<&JsString> = jobs
            .iter()
            .filter(|job| is_process_identity_alive(&job.runner))
            .map(|job| &job.id)
            .collect();
        if running.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(js_format!(
                "Cannot stop background job {}; the session was not deleted.",
                JsString::join(running.into_iter().cloned(), ", ")
            ));
        }
        tokio::time::sleep(RUNNER_EXIT_POLL).await;
    }
}
