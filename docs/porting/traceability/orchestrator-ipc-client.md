# Orchestrator ipc-client

Source: `packages/orchestrator/src/ipc/client.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/ipc/client.rs`.
Status: **done** for the pinned client contract. [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| sendIpcRequest | TS client→Rust server and Rust client→frozen TS server; first JSONL response, fragments, and split UTF-8 response bytes compared to the pinned client: ipc.rs |
| connect/read/EOF failure | ENOENT/ECONNREFUSED/EACCES/read ECONNRESET exact Node text and EOF message: errors.rs/ipc.rs |
| response parse and socket write diagnostics | shared JS parser and Node stream error helpers; malformed request/pipe-write fixtures cover common helpers |

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

## Verifier correction (2026-10-21)

31 padding code points (24 trimmed; 7 rejected) are compared with the pinned request, response, and RPC-client parsers at their real socket boundaries in `frame_whitespace.rs`. `split_utf8_client_response_matches_frozen_peer` splits `café` between socket writes and compares the pinned client with Rust. The child-process boundary uses the pinned `String.trim` plus `JSON.parse` behavior; malformed frames are ignored before a valid response, also covered by `rpc_process.rs`. The frozen server BOM boundary is independently demonstrated in `verifier_regressions.rs`. **VERIFIED (Node v26.11.1 + Rust):** the focused IPC target passes 11/11; `frame_whitespace` passes 1/1.

Prior unconditional done claim withdrawn. Seven regression mutants (exit EOF, queue abort, four trim sites, successful-body read) were killed by behavioral failures, not compiler failures.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).

Whole frozen module re-read in the runtime-services lane (2026-10-25). No platform-fault or event-scheduling equivalence is claimed.
