# Supervisor availability

This module resolves the configured Supervisor session and checks whether its local process or remote hub is configured. Frozen source: `packages/coding-agent/src/supervisor/ensure-running.ts` at the [common pin](../porting/source-lock.json). See [Supervisor routing](../wiki/systems/supervisor.md) for runtime details.

## What it must do

- [x] Read merged settings with project settings disabled when the project is untrusted.
- [x] Return an error when `supervisor.sessionId` is missing or empty.
- [x] For a local Supervisor, require a session-health PID that is a verified live Pi runtime, including Linux `pi-rpc` process titles. Otherwise return the typed not-running error with the configured address.
- [x] For a remote Supervisor, require a nonempty merged `server.hub`; return the configured address even if the hub link is down. Mail waits in the control database. Without this setting, identify the remote host and instruct the user to set `server.hub`.
- [x] Never launch, attach to, replace, or terminate a Supervisor process.

## How it works
- [Supervisor routing](../wiki/systems/supervisor.md)
- [Session health](../wiki/systems/session-control-db.md)
- [Host relay](../wiki/systems/host-relay.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/ensure_running.rs` — settings lookup, local availability checks, and remote hub configuration.
- `crates/pi-coding-agent-settings/src/core/settings_manager.rs` — merged settings with untrusted project settings disabled.
- `crates/pi-coding-agent-storage/src/core/session_control_db/health.rs` — Supervisor session-health lookup.
- `crates/pi-coding-agent-storage/src/core/runtime_process.rs` — verified process identity.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_ensure_running.rs`

## Known gaps (current cycle)
- [x] Settings load failures (unreadable or malformed files) do not throw in either implementation: `SettingsManager` records them and the empty settings yield the missing-session error (`malformed_settings_fall_back_to_the_missing_session_error`). The only consumer (`client.ts:54`) reads `error.message`; control-database failures carry the shared control-DB error message. OS fault shapes beyond that are the standing runtime gap.

## Out of scope
- Detached startup coordination, process launch, readiness polling, and replacement. The pinned availability module does not perform those operations.
