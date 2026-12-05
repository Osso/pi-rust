# Orchestrator handler

Port of frozen `packages/orchestrator/src/handler.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] handleIpcRequest list/status/stop/rpc + unknown instance branches: frozen full child lifecycle differential; unknown status/stop/rpc/rpc_stream fixtures: supervisor.
- [x] toInstanceSummary; openRpcStream: optional session fields, response/event/UI forwarding, no response leakage into event subscribers: supervisor.
- [x] Successful spawn and rpc_stream-ready dispatch go through the real frozen `handleIpcRequest` in `supervisor::supervisor_handler_stream_lifecycle_matches_frozen` (spawn_result and rpc_ready summaries compared).

## How it works
- [Module traceability](../porting/traceability/orchestrator-handler.md)

## Implementation inventory
- `crates/pi-orchestrator/src/handler.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/supervisor.rs`
- `crates/pi-orchestrator/tests/ipc.rs`

## Known gaps (current cycle)
None.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
