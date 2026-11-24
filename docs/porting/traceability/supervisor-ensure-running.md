# `supervisor/ensure-running.ts`

Pin: [source lock](../source-lock.json), `258073c32`. Contract: [availability spec](../../specs/supervisor-ensure-running.md).

| Source branch | Rust mapping | Proof |
|---|---|---|
| `SettingsManager.create(process.cwd(), undefined, { projectTrusted: false })` and merged `supervisor` settings | `ensure_supervisor_available`; direct internal `pi-coding-agent-settings` dependency | Isolated child-process test proves global settings are read and untrusted project settings are ignored |
| Missing/empty `sessionId` | `EnsureSupervisorAvailabilityError::Error` | Missing-session test asserts the exact error and that no process is started |
| Local session health and verified PID | `read_session_health` plus `is_verified_pi_runtime_process` | Tests cover absent/stopped session and the current process recorded as live |
| Remote host and relay availability | `is_remote_host` plus `is_relay_running` | Tests cover missing relay and a live relay identity using current PID/start-time ticks |
| Settings, process, relay, and control-DB failures | `EnsureSupervisorAvailabilityError::Error(NativeNodeError)` | Error branches preserve messages; no detached-launch conversion remains |
| No startup side effects | Availability function only reads settings, health, and relay identity | `supervisor_ensure_running` passes 4/4, including global/untrusted settings, local PID, and both relay states |

This is an availability check, not a startup coordinator. The older detached launch/lock/readiness implementation and its tests were removed because the pinned source no longer starts a Supervisor process here.

## Dependency

The user approved a direct exact internal dependency from `pi-coding-agent-tools` to `pi-coding-agent-settings`. Settings does not depend on tools, so this does not create a cycle. The purpose is to read merged settings with project settings disabled.

## Gap

Exact errors for unreadable settings, corrupt relay identity, and control-database I/O faults are not asserted. These are OS/file-state failure shapes; errors remain explicit without a fallback.
