# Supervisor availability

Frozen: `packages/coding-agent/src/supervisor/ensure-running.ts` at `293fea626` (20f811c34); native `crates/pi-coding-agent-tools/src/supervisor/ensure_running.rs`. [Contract](../../specs/supervisor-ensure-running.md).

| Branch | Native mapping and proof |
|---|---|
| Missing configuration, untrusted project | `read_configured_supervisor`; isolated process tests use global settings, ignore project overrides, and compare missing-session error. |
| Local Supervisor | `ensure_local_process` verifies the health record's PID; otherwise returns typed `NotRunning`. Existing local live and absent fixtures. |
| Remote Supervisor | `ensure_hub_configured` requires merged `server.hub`; configured remote succeeds without starting or checking a process, missing/empty hub rejects with exact diagnostic. `remote_supervisor_waits_for_the_configured_hub_without_starting_a_process`, `remote_supervisor_requires_a_configured_hub`. |
| Removed relay process dependency | `StartRelay` injection and resident checks/launch removed. Old `relay` setting cannot satisfy the remote configuration check. |

No Supervisor process is launched. Settings/control-DB OS fault shapes remain the documented gap; failures are explicit.
