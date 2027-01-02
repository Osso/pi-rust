//! Detached runners owned by a systemd user service need a separate user scope.

use std::collections::BTreeMap;

use pi_js_compat::js_json::JsString;

use crate::utils::executable::find_executable;

const USER_BUS_ENV_KEYS: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// All jobs share the CPU share of this slice, which the host sets in its unit file. In the default
/// `app.slice` each job gets the same share as a whole desktop application, whatever its `nice`.
const JOBS_SLICE: &str = "pijobs.slice";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerInvocation {
    pub args: Vec<JsString>,
    pub executable: JsString,
}

pub fn read_own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default()
}

/// Starts this pi program in the internal runner `mode`.
pub fn internal_runner_invocation(mode: &str, manifest_path: &JsString) -> std::io::Result<RunnerInvocation> {
    let executable = crate::core::self_restart::startup_executable_path()?;
    Ok(RunnerInvocation {
        args: vec![mode.into(), manifest_path.clone()],
        executable: executable.to_string_lossy().into_owned().into(),
    })
}

pub fn runner_invocation_outside_service(invocation: RunnerInvocation, cgroup: &str) -> RunnerInvocation {
    if !is_user_service_cgroup(cgroup) {
        return invocation;
    }
    let mut args = ["--user", "--scope", "--quiet", "--collect"]
        .into_iter()
        .map(JsString::from)
        .collect::<Vec<_>>();
    match worker_network_slice(cgroup) {
        // The network grant needs the worker's slice. There the job yields only to its worker.
        Some(slice) => args.extend([format!("--slice={slice}").into(), "--property=CPUWeight=idle".into()]),
        None => args.push(format!("--slice={JOBS_SLICE}").into()),
    }
    args.push("--".into());
    args.push(invocation.executable);
    args.extend(invocation.args);
    RunnerInvocation {
        executable: find_executable(&"systemd-run".into()).unwrap_or_else(|| "systemd-run".into()),
        args,
    }
}

pub fn runner_env_outside_service(
    mut env: BTreeMap<String, String>,
    cgroup: &str,
    source: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    if is_user_service_cgroup(cgroup) {
        for key in USER_BUS_ENV_KEYS {
            if let Some(value) = source.get(key) {
                env.entry(key.to_owned()).or_insert_with(|| value.clone());
            }
        }
    }
    env
}

/// The worker and its independent runner scopes share this network grant.
pub fn worker_network_slice(cgroup: &str) -> Option<&str> {
    let (_, nested) = cgroup.split_once("/piworker.slice/")?;
    let slice = nested.split('/').next()?;
    let id = slice.strip_prefix("piworker-")?.strip_suffix(".slice")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(slice)
}

fn is_user_service_cgroup(cgroup: &str) -> bool {
    if worker_network_slice(cgroup).is_some() {
        return true;
    }
    let Some(path) = cgroup.split('\n').find_map(|line| line.strip_prefix("0::")) else {
        return false;
    };
    let path = path.trim();
    if let Some((_, unit)) = path.rsplit_once("/piworker.slice/")
        && unit.starts_with("pi-worker-")
        && unit.ends_with(".scope")
    {
        return true;
    }
    // A systemd user manager unit (service or transient scope) has its own cgroup.
    path.match_indices("/user@").any(|(start, marker)| {
        let Some((uid, nested)) = path[start + marker.len()..].split_once(".service/") else {
            return false;
        };
        !uid.is_empty()
            && uid.bytes().all(|byte| byte.is_ascii_digit())
            && [".service", ".scope"]
                .iter()
                .any(|suffix| nested.strip_suffix(suffix).is_some_and(|prefix| !prefix.is_empty()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner() -> RunnerInvocation {
        RunnerInvocation {
            executable: "pi".into(),
            args: vec!["--internal-detached-pyrun-runner".into(), "/tmp/launch.json".into()],
        }
    }

    #[test]
    fn ordinary_worker_scope_moves_detached_runner_to_a_separate_scope() {
        for cgroup in [
            "0::/user.slice/piworker.slice/pi-worker-123.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/piworker.slice/pi-worker-123.scope\n",
        ] {
            let invocation = runner_invocation_outside_service(runner(), cgroup);
            assert!(invocation.executable.ends_with("systemd-run"), "{cgroup}");
            assert!(invocation.args.contains(&"--scope".into()), "{cgroup}");
            assert!(invocation.args.contains(&"--slice=pijobs.slice".into()), "{cgroup}");
            assert_eq!(invocation.args.last().unwrap(), "/tmp/launch.json");
        }
    }

    #[test]
    fn detached_runner_keeps_the_worker_network_slice_in_a_separate_scope() {
        let slice = "piworker-0123456789abcdef0123456789abcdef.slice";
        let path = format!("0::/user.slice/user-1000.slice/user@1000.service/piworker.slice/{slice}");
        let invocation = runner_invocation_outside_service(runner(), &format!("{path}/pi-worker-123.scope\n"));
        assert!(invocation.executable.ends_with("systemd-run"));
        assert!(invocation.args.contains(&"--scope".into()));
        assert!(invocation.args.contains(&format!("--slice={slice}").into()));
        assert!(invocation.args.contains(&"--property=CPUWeight=idle".into()));
        assert!(!invocation.args.contains(&"--slice=pijobs.slice".into()));
        assert_eq!(worker_network_slice(&format!("{path}/run-p123.scope\n")), Some(slice));
    }

    #[test]
    fn user_service_still_moves_detached_runner_outside_it() {
        let invocation = runner_invocation_outside_service(
            runner(),
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/pi-server.service\n",
        );
        assert!(invocation.executable.ends_with("systemd-run"));
        assert!(invocation.args.contains(&"--slice=pijobs.slice".into()));
        // A job that a job starts stays in the slice.
        let nested = "0::/user.slice/user-1000.slice/user@1000.service/pijobs.slice/run-p123.scope\n";
        assert_eq!(runner_invocation_outside_service(runner(), nested), invocation);
    }

    #[test]
    fn project_scope_keeps_detached_runner_invocation_direct() {
        let invocation = runner_invocation_outside_service(
            runner(),
            "0::/pi.slice/pi-project.slice/pi-project-x.slice/pi-project-x-1.scope\n",
        );
        assert_eq!(invocation, runner());
    }
}
