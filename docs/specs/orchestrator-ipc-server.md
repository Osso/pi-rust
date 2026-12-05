# Orchestrator ipc-server

Port of frozen `packages/orchestrator/src/ipc/server.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] Accepted stream requests finish in order after socket disconnect; close removes callbacks but does not cancel accepted work. Frame padding uses ECMAScript String.trim.
- [x] startIpcServer rejects a live socket, removes a stale socket, and reports bind and unlink errors.
- [x] ordinary request/error/rpc_stream setup and ordered stream queue: fragmented JSONL, unknown stream, parse/handler error, pending-command event delivery: ipc/supervisor.
- [x] The current-pin server (which contains the former f11463802 delta) drains complete coalesced stream frames in order; the current-pin socket matrices pass: `ipc.rs`.
- [x] Validate RPC stream frames, skip blank initial lines, and hand coalesced buffered frames to the stream after the first request.
- [x] Route `extension_ui_response` outside the serialized request queue to settle commands that wait for a dialog answer.
- [x] Emit a malformed-frame error before a queued command settles, then continue with later frames.
- [x] Preserve split UTF-8 characters across initial-request and stream-request reads: source-paired socket tests in `ipc.rs`.

- [x] Server.close removes the listening socket; established streams survive and can respond.
- [x] Return exact request and RPC-frame parser errors at ordinary and stream boundaries.

## How it works
- [Module traceability](../porting/traceability/orchestrator-ipc-server.md)

## Implementation inventory
- `crates/pi-orchestrator/src/ipc/server.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/ipc.rs`
- `crates/pi-orchestrator/tests/supervisor.rs`
- `crates/pi-orchestrator/tests/ipc.rs::ipc_close_unlinks_listener_but_keeps_established_stream`: listener removal and response over established stream after close.
- `crates/pi-orchestrator/tests/ipc.rs::ipc_parser_errors_are_exact_at_request_and_rpc_stream_boundaries`: literal JSON and shape errors, ordinary EOF and later valid stream response.

## Known gaps (current cycle)

No current-cycle gap remains for the pinned server behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
