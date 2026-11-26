# Orchestrator supervisor

The supervisor manages live and persisted instances, RPC streams, and Radius presence. The frozen source is `packages/orchestrator/src/supervisor.ts` at the [source lock](../porting/source-lock.json). See [traceability](../porting/traceability/orchestrator-supervisor.md) for the full behavior map.

## What it must do

- [x] Keep live and stored instance records in sync, return owned record copies, and preserve timestamps and restart-recovery order.
- [x] Preserve spawn, session synchronization, Radius registration, failed-spawn finalization, unexpected-exit handling, and ordered shutdown.
- [x] Refresh session metadata only after `new_session`, `switch_session`, `fork`, `clone`, `set_session_name`, and `prompt`.
- [ ] Route UI requests to the newest open RPC stream. When that stream closes, route requests to the newest remaining stream; remove only the closing stream's handler.
- [ ] If Radius disconnect fails during cleanup, still dispose the RPC child, remove the live and stored instance, and return the Radius error unless child disposal fails.

## How it works

- [Orchestrator supervisor traceability](../porting/traceability/orchestrator-supervisor.md)
- [Native boundary decisions](../porting/orchestrator-proof.md)

## Implementation inventory

- `crates/pi-orchestrator/src/supervisor.rs` — instance lifecycle, RPC stream subscriptions, and Radius cleanup.
- `crates/pi-orchestrator/tests/supervisor.rs` — lifecycle and dialog-routing behavior.
- `crates/pi-orchestrator/tests/runtime_services.rs` — enabled-Radius resource cleanup.

## Tests asserting this spec

- `crates/pi-orchestrator/tests/supervisor.rs::restart_recovery_and_handler_unknown_instance_contract`
- `crates/pi-orchestrator/tests/supervisor.rs::spawn_rpc_and_stop_preserve_record_lifecycle`
- `crates/pi-orchestrator/tests/supervisor.rs::supervisor_handler_stream_lifecycle_matches_frozen`
- `crates/pi-orchestrator/tests/supervisor.rs::supervisor_stream_does_not_send_responses_to_session_event_subscribers`
- `crates/pi-orchestrator/tests/supervisor.rs::supervisor_routes_dialogs_to_latest_stream_and_restores_remaining_handler`
- `crates/pi-orchestrator/tests/runtime_services.rs::radius_disconnect_failure_still_disposes_rpc_child_and_stops_instance`
- `crates/pi-orchestrator/tests/runtime_services.rs::enabled_radius_serve_registers_serves_ipc_and_disconnects_in_order`

## Known gaps (current cycle)

- [ ] Verify the e731bb033 dialog-handler stack and cleanup-finally behavior.

## Out of scope

No live Radius requests or user state. Malformed/adversarial inputs and exceptional OS/runtime shapes use the approved trace gap.
