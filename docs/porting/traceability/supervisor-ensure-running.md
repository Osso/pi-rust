# `supervisor/ensure-running.ts`

Pin: [source lock](../source-lock.json), `4d836f6c5`. Contract: [availability spec](../../specs/supervisor-ensure-running.md).

| Source branch | Rust mapping | Proof |
|---|---|---|
| `SettingsManager.create(process.cwd(), undefined, { projectTrusted: false })` and merged `supervisor` settings | `ensure_supervisor_available`; direct internal `pi-coding-agent-settings` dependency | Isolated child-process test proves global settings are read and untrusted project settings are ignored |
| Missing/empty `sessionId` | `EnsureSupervisorAvailabilityError::Error` | Missing-session test asserts the exact error and that no process is started |
| Local session health and verified PID | `read_session_health` plus `is_verified_pi_runtime_process` | Tests cover absent/stopped session and the current process recorded as live |
| Remote host and relay availability | `is_remote_host`; start a stopped local relay with global relay settings, then recheck `is_relay_running` | `remote_session_starts_a_stopped_relay_before_checking_availability` checks the start request and recheck; `remote_session_requires_a_live_relay` checks the live relay identity using current PID/start-time ticks |
| Settings, process, relay, and control-DB failures | `EnsureSupervisorAvailabilityError::Error(NativeNodeError)` | Error branches preserve messages; no detached-launch conversion remains |
| Do not start a Supervisor process; start only the local relay needed to reach a remote Supervisor | `ensure_supervisor_available` starts the configured relay only when a remote Supervisor is configured and the relay is stopped | `supervisor_ensure_running` tests the stopped-relay startup, post-start liveness check, and existing local-session cases |

This is an availability check with one bounded side effect: it starts this host's relay when needed for a remote Supervisor. It never starts a Supervisor process. The older detached launch/lock/readiness implementation and its tests were removed.

## Dependency

The user approved a direct exact internal dependency from `pi-coding-agent-tools` to `pi-coding-agent-settings`. Settings does not depend on tools, so this does not create a cycle. The purpose is to read merged settings with project settings disabled.

## Gap

Exact errors for unreadable settings, corrupt relay identity, and control-database I/O faults are not asserted. These are OS/file-state failure shapes; errors remain explicit without a fallback.
