# Supervisor availability

This module resolves the configured Supervisor session and checks whether its local process or remote relay is available. Frozen source: `packages/coding-agent/src/supervisor/ensure-running.ts` at the [common pin](../porting/source-lock.json). See [Supervisor routing](../wiki/systems/supervisor.md) for runtime details.

## What it must do

- [ ] Read merged settings with project settings disabled when the project is untrusted.
- [ ] Return an error when `supervisor.sessionId` is missing or empty.
- [ ] For a local Supervisor, require a session-health PID that is a verified live Pi runtime. Otherwise return the typed not-running error with the configured address.
- [ ] For a remote Supervisor, require a live relay identity. Return the configured session and host only when the relay is live.
- [ ] Preserve settings, process, relay, and control-database errors as explicit errors.
- [ ] Never launch, attach to, replace, or terminate a Supervisor process.

## How it works
- [Supervisor routing](../wiki/systems/supervisor.md)
- [Session health](../wiki/systems/session-control-db.md)
- [Host relay](../wiki/systems/host-relay.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/ensure_running.rs` — settings lookup and local/remote availability checks.
- `crates/pi-coding-agent-settings/src/core/settings_manager.rs` — merged settings with untrusted project settings disabled.
- `crates/pi-coding-agent-storage/src/core/session_control_db/health.rs` — Supervisor session-health lookup.
- `crates/pi-coding-agent-storage/src/core/runtime_process.rs` — verified process identity.
- `crates/pi-coding-agent-tools/src/core/host_relay_resident.rs` — live relay identity check.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_ensure_running.rs`

## Known gaps (current cycle)
- [ ] Run the isolated settings, session-health, and relay-identity tests against the current pin.

## Out of scope
- Detached startup coordination, process launch, readiness polling, and replacement. The pinned availability module does not perform those operations.
