//! A project worker reads its own runner records; the daemon translates only the reported identities.

use pi_js_compat::js_json::{self, JsString, JsValue};
use serde::{Deserialize, Serialize};

use crate::core::runtime_process::is_process_identity_alive;
use crate::core::session_control_db::{ControlDbError, read_server_runner_identities};

const FIELD: &str = "projectRunners";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReportedRunner {
    pid: u32,
    start_time_ticks: u64,
}

pub(crate) fn read_local_report(db: &JsString, session_id: &JsString) -> Result<Option<JsValue>, ControlDbError> {
    let runners = read_server_runner_identities(db)?;
    let report: Vec<_> = runners
        .into_iter()
        .filter(|(identity, owner)| owner == session_id && is_process_identity_alive(identity))
        .map(|(identity, _)| ReportedRunner {
            pid: identity.pid,
            start_time_ticks: identity.start_time_ticks,
        })
        .collect();
    if report.is_empty() {
        return Ok(None);
    }
    let report = js_json::to_value(&report).map_err(|error| ControlDbError::new(error.to_string()))?;
    Ok(Some(JsValue::Object([(FIELD.into(), report)].into())))
}

#[cfg(target_os = "linux")]
mod host {
    use std::collections::HashMap;
    use std::io;

    use super::*;
    use crate::cli::server_command::SharedWorker;
    use crate::cli::server_worker::{project_location, project_owner_uid, read_projects_mapping};
    use crate::core::runtime_process::{ProcessIdentity, read_live_process_parent};

    pub(in crate::cli) async fn record_host_report(worker: &SharedWorker, data: &JsValue) {
        let Some(report) = data.get(FIELD).cloned() else {
            return;
        };
        let cwd = {
            let worker = worker.lock().expect("worker lock");
            if !worker.project_worker || worker.tool_session {
                return;
            }
            worker.cwd.clone()
        };
        let context = cwd.to_utf8_lossy();
        let result = tokio::task::spawn_blocking(move || read_host_report(&cwd, &report))
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)));
        match result {
            Ok(runners) => worker.lock().expect("worker lock").project_runners = runners,
            Err(error) => eprintln!("pi server: detached runner report for {context}: {error}"),
        }
    }

    fn read_host_report(cwd: &JsString, report: &JsValue) -> io::Result<Vec<ProcessIdentity>> {
        let report: Vec<ReportedRunner> = js_json::from_value(report).map_err(io::Error::other)?;
        if report.is_empty() {
            return Ok(Vec::new());
        }
        let (project, _) = project_location(cwd).ok_or_else(|| io::Error::other("Missing worker project"))?;
        let mapping = read_projects_mapping()?;
        let uid = project_owner_uid(&mapping, &project).ok_or_else(|| io::Error::other("Missing project UID"))?;
        let mut matches: HashMap<_, Vec<_>> = report.into_iter().map(|runner| (runner, Vec::new())).collect();
        let pids = std::fs::read_dir("/proc")?;
        for pid in pids.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok()) {
            let Some((runner, identity)) = read_host_candidate(pid, uid) else {
                continue;
            };
            if let Some(candidates) = matches.get_mut(&runner) {
                candidates.push(identity);
            }
        }
        Ok(matches
            .into_iter()
            .filter_map(|(runner, candidates)| unique_host_match(&project, runner, candidates))
            .collect())
    }

    fn read_host_candidate(pid: u32, uid: u32) -> Option<(ReportedRunner, ProcessIdentity)> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let fields = |name| status.lines().find_map(|line| line.strip_prefix(name));
        let real_uid: u32 = fields("Uid:")?.split_whitespace().next()?.parse().ok()?;
        if real_uid != uid {
            return None;
        }
        let pid_in_namespace = fields("NSpid:")?.split_whitespace().last()?.parse().ok()?;
        let (identity, _) = read_live_process_parent(pid)?;
        let runner = ReportedRunner {
            pid: pid_in_namespace,
            start_time_ticks: identity.start_time_ticks,
        };
        Some((runner, identity))
    }

    fn unique_host_match(
        project: &str,
        runner: ReportedRunner,
        mut candidates: Vec<ProcessIdentity>,
    ) -> Option<ProcessIdentity> {
        if candidates.len() == 1 {
            return candidates.pop();
        }
        eprintln!(
            "pi server: project {project} detached runner {}:{} has {} host matches",
            runner.pid,
            runner.start_time_ticks,
            candidates.len()
        );
        None
    }
}

#[cfg(target_os = "linux")]
pub(in crate::cli) use host::record_host_report;
