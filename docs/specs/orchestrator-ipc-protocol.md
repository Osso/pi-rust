# Orchestrator ipc-protocol

Port of frozen `packages/orchestrator/src/ipc/protocol.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] encodeMessage; parseRequestLine/parseResponseLine: JS number and integer-key order, LF framing, and Node-compatible JSON syntax errors: foundation/differential + IPC errors.
- [x] request interfaces/RequestMap/OrchestratorRequest: native OrchestratorRequest enum and six request discriminators.
- [x] response interfaces/ResponseMap/ResponseFor; RpcClientMessage/RpcServerMessage/ProtocolMessage: native JSON response/event envelopes; shared coding-agent RpcCommand/RpcResponse/UI types reused, not copied; handler/stream fixtures exercise wire values.
- [x] At pin 258073c32, request and RPC-client parsers require an object with a non-empty string `type`; response parsers also require boolean `ok`. Context-specific parse and shape errors match the frozen source in the parser and framing matrices.

- [x] Preserve arbitrary UTF-16 units in request/response strings and parse-error messages; serialize JSON losslessly and encode only at socket/stdio boundaries. Native cwd, label and instance id survive spawn, persistence, list and stop over actual IPC.

## How it works
- [Module traceability](../porting/traceability/orchestrator-ipc-protocol.md)

## Implementation inventory
- `crates/pi-orchestrator/src/ipc/protocol.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/foundation.rs`
- `crates/pi-orchestrator/tests/differential.rs`
- `crates/pi-orchestrator/tests/ipc.rs`
- `crates/pi-orchestrator/tests/supervisor.rs`
- `crates/pi-orchestrator/tests/lossless_ipc.rs`

## Known gaps (current cycle)
No current-cycle gap remains for the protocol parser contract.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
