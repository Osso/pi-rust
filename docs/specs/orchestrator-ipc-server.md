# Orchestrator ipc-server

Port of frozen `packages/orchestrator/src/ipc/server.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] Accepted stream requests finish in order after socket disconnect; close removes callbacks but does not cancel accepted work. Frame padding uses ECMAScript String.trim.
- [x] startIpcServer; IpcRequestHandler; stale/live socket: bidirectional IPC, live rejection, stale removal, bind and unlink error identity: ipc/errors.
- [x] ordinary request/error/rpc_stream setup and ordered stream queue: fragmented JSONL, unknown stream, parse/handler error, pending-command event delivery: ipc/supervisor.
- [x] Server.close: real frozen differential: removes listening socket; established stream survives and responds: errors.
- [x] The current-pin server (which contains the former f11463802 delta) drains complete coalesced stream frames in order; the current-pin socket matrices pass: `ipc.rs`.
- [x] At pin 258073c32, validate RPC stream frames, skip blank initial lines, and hand coalesced buffered frames to the stream after the first request: `ipc.rs` and `frame_whitespace.rs`.
- [x] Return exact request/RPC-frame parser errors at ordinary and stream boundaries: `frame_whitespace.rs`.
- [x] Route `extension_ui_response` outside the serialized request queue so it can settle a command that waits for a dialog answer; compare the pinned source and Rust frame sequences: `ipc.rs`.
- [x] Emit a malformed-frame error before a queued command settles, then continue with later frames; compare exact frame order: `ipc.rs`.
- [x] Preserve split UTF-8 characters across initial-request and stream-request reads: source-paired socket tests in `ipc.rs`.

## How it works
- [Module traceability](../porting/traceability/orchestrator-ipc-server.md)

## Implementation inventory
- `crates/pi-orchestrator/src/ipc/server.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/ipc.rs`
- `crates/pi-orchestrator/tests/errors.rs`
- `crates/pi-orchestrator/tests/supervisor.rs`
- `crates/pi-orchestrator/tests/frame_whitespace.rs`

## Known gaps (current cycle)
No current-cycle gap remains for the pinned server behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
