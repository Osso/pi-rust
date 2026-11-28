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
    // Source: /\/user@\d+\.service\/.+\.service$/ on the trimmed unified path.
    let path = path.trim();
    path.match_indices("/user@").any(|(start, marker)| {
        let Some((uid, nested)) = path[start + marker.len()..].split_once(".service/") else {
            return false;
        };
        !uid.is_empty()
            && uid.bytes().all(|byte| byte.is_ascii_digit())
            && nested.strip_suffix(".service").is_some_and(|prefix| !prefix.is_empty())
    })
}
