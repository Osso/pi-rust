//! Detached runners owned by a systemd user service need a separate user scope.

use std::collections::BTreeMap;

use pi_js_compat::js_json::JsString;

const USER_BUS_ENV_KEYS: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerInvocation {
    pub args: Vec<JsString>,
    pub executable: JsString,
}

pub fn read_own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default()
}

pub fn runner_invocation_outside_service(invocation: RunnerInvocation, cgroup: &str) -> RunnerInvocation {
    if !is_user_service_cgroup(cgroup) {
        return invocation;
    }
    let mut args = ["--user", "--scope", "--quiet", "--collect", "--"]
        .into_iter()
        .map(JsString::from)
        .collect::<Vec<_>>();
    args.push(invocation.executable);
    args.extend(invocation.args);
    RunnerInvocation {
        executable: "systemd-run".into(),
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

fn is_user_service_cgroup(cgroup: &str) -> bool {
    let Some(path) = cgroup.split('\n').find_map(|line| line.strip_prefix("0::")) else {
        return false;
    };
    let path = path.trim();
    if let Some((_, unit)) = path.rsplit_once("/piworker.slice/") {
        if unit.starts_with("pi-worker-") && unit.ends_with(".scope") {
            return true;
        }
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
            assert_eq!(invocation.executable, "systemd-run", "{cgroup}");
            assert!(invocation.args.contains(&"--scope".into()), "{cgroup}");
            assert_eq!(invocation.args.last().unwrap(), "/tmp/launch.json");
        }
    }

    #[test]
    fn user_service_still_moves_detached_runner_outside_it() {
        let invocation = runner_invocation_outside_service(
            runner(),
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/pi-server.service\n",
        );
        assert_eq!(invocation.executable, "systemd-run");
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
