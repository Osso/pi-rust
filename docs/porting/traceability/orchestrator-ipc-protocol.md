# Orchestrator ipc-protocol

Source: `packages/orchestrator/src/ipc/protocol.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/ipc/protocol.rs`.
Status: **done** for the pinned parser contract. Prior-pin proof: [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| encodeMessage; parseRequestLine/parseResponseLine | JS number and integer-key order, LF framing, and Node-compatible syntax errors: foundation/differential + IPC errors |
| request interfaces/RequestMap/OrchestratorRequest | native OrchestratorRequest enum and six request discriminators |
| response interfaces/ResponseMap/ResponseFor; RpcClientMessage/RpcServerMessage/ProtocolMessage | native JSON response/event envelopes; shared coding-agent RpcCommand/RpcResponse/UI types reused, not copied; handler/stream fixtures exercise wire values |

## Re-pin audit — 258073c32

The pinned source requires object frames, a non-empty string `type` for requests/RPC-client messages, and a boolean `ok` for responses. **VERIFIED (Node v26.11.1):** the parser shape/error differential passes 1/1 with seven cases for each parser; the framing parser differential passes 1/1 across 31 padding code points and all three parser boundaries.

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).
