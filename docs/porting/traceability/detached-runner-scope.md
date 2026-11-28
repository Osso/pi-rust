# Detached runner service scope

Source: `packages/coding-agent/src/core/detached-runner-scope.ts` (45e70ef48), common pin 293fea626.

| Source | Rust | Behavioral proof |
| --- | --- | --- |
| readOwnCgroup; missing proc -> empty | `read_own_cgroup` | Linux service/direct classification fixture; ordinary non-Linux path returns empty |
| isUserServiceCgroup; runnerInvocationOutsideService | shared RunnerInvocation, service detection and wrapper argv | `repin5_scope_invocation_and_bus_environment_match_frozen` service, terminal, non-service and absent cgroup vectors |
| runnerEnvOutsideService | add XDG_RUNTIME_DIR and DBUS_SESSION_BUS_ADDRESS only when scoped; explicit env wins | same differential; `repin5_scoped_launches_keep_returned_pid_and_private_environment` actual processes with fake systemd-run |

Bash still uses the existing setsid detached spawn; Pyrun retains its existing process-group convention. Real systemd-manager stop test is conditional upstream and cannot run in the private test guard; no real service start or stop is claimed.
