# Orchestrator ipc-server

Source: `packages/orchestrator/src/ipc/server.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/ipc/server.rs`.
Status: **done** for the pinned server contract. Prior-pin proof: [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| startIpcServer; IpcRequestHandler; stale/live socket | bidirectional IPC, live rejection, stale removal, bind and unlink error identity: ipc/errors |
| ordinary request/error/rpc_stream setup and ordered stream queue | fragmented JSONL, unknown stream, parse/handler error, pending-command event delivery: ipc/supervisor |
| Server.close | real frozen differential: removes listening socket; established stream survives and responds: errors |
| coalesced stream frames | current-pin source drains buffered commands; frozen/Rust ordered/partial/coalesced matrix and locked f11463802 delta matrix: ipc |

Approved delta: [f11463802 lock](../delta-lock.json), server SHA256 `392a5982cdd40ba6880bc314d8cbc077f8b5467874ef7f7cb77b682fc0fbfe5d`. The pinned source and approved delta both drain coalesced stream requests; `rust_client_to_frozen_ts_server_drains_coalesced_frames_at_pin` proves the current pin, while the explicit delta matrix sets `PI_APPROVED_DELTA=1`. Ordinary requests still close after one response.

## Re-pin audit — 258073c32

The RPC stream uses the separate `parseRpcClientMessage` contract. **VERIFIED (Node v26.11.1 + Rust):** the focused IPC target passes 11/11, including immediate parser-error ordering, extension-UI queue bypass, split UTF-8 at initial and stream request boundaries, and coalesced current-pin frames. `frame_whitespace.rs` passes 1/1 for exact parser errors across initial-request, RPC-stream, and response boundaries. `cargo check -p pi-orchestrator` passes.

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

## Verifier correction (2026-10-21)

`queued_command_survives_disconnect_like_frozen` now completes one in-flight side effect after socket close, matching frozen. `frame_whitespace.rs` proves 31 code points for ordinary and established-stream framing against the pinned parsers. `ipc.rs` compares queued commands after disconnect and current-pin coalesced-frame handling with the locked delta.

Prior unconditional done claim withdrawn. Seven regression mutants (exit EOF, queue abort, four trim sites, successful-body read) were killed by behavioral failures, not compiler failures.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).

Whole frozen module re-read in the runtime-services lane (2026-10-25). No platform-fault or event-scheduling equivalence is claimed.
