# Orchestrator ipc-client

Port of frozen `packages/orchestrator/src/ipc/client.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] Frame padding uses ECMAScript String.trim, not Rust Unicode trim.
- [x] sendIpcRequest returns the first JSONL response and buffers fragmented frames.
- [x] response parse and socket write diagnostics: shared JS parser and Node stream error helpers; malformed request/pipe-write fixtures cover common helpers.
- [x] Preserve UTF-8 characters split across response chunks before line parsing, matching the pinned client's `setEncoding("utf8")`: source-paired client socket test in `ipc.rs`.

- [x] Report ENOENT, ECONNREFUSED, EACCES, ECONNRESET and EOF errors with Node-compatible text.

## How it works
- [Module traceability](../porting/traceability/orchestrator-ipc-client.md)

## Implementation inventory
- `crates/pi-orchestrator/src/ipc/client.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/ipc.rs`
- `crates/pi-orchestrator/tests/ipc.rs::ipc_client_reports_connect_and_reset_errors`: literal ENOENT, ECONNREFUSED, EACCES and ECONNRESET messages.
- `crates/pi-orchestrator/tests/ipc.rs::client_requires_a_nonblank_terminated_first_response`: literal EOF message.

## Known gaps (current cycle)

No current-cycle gap remains for the pinned client behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
