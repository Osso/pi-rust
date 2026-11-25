# Orchestrator ipc-client

Source: `packages/orchestrator/src/ipc/client.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/ipc/client.rs`.
Status: **partial** pending split-UTF-8 response decoding. [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| sendIpcRequest | TS client→Rust server and Rust client→frozen TS server; first JSONL response and fragment buffering: ipc.rs |
| connect/read/EOF failure | ENOENT/ECONNREFUSED/EACCES/read ECONNRESET exact Node text and EOF message: errors.rs/ipc.rs |
| response parse and socket write diagnostics | shared JS parser and Node stream error helpers; malformed request/pipe-write fixtures cover common helpers |

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

## Verifier correction (2026-10-21)

31 padding code points (24 trimmed; 7 rejected) are compared with the pinned request, response, and RPC-client parsers at their real socket boundaries in `frame_whitespace.rs`. The child-process boundary uses the pinned `String.trim` plus `JSON.parse` behavior; malformed frames are ignored before a valid response, also covered by `rpc_process.rs`. The frozen server BOM boundary is independently demonstrated in `verifier_regressions.rs`. **VERIFIED (source/Rust code audit):** the pinned client uses `socket.setEncoding("utf8")`, while Rust decodes each read with `String::from_utf8_lossy`; a multibyte sequence split between reads can therefore differ. A deterministic split-byte client proof and port remain open.

Prior unconditional done claim withdrawn. Seven regression mutants (exit EOF, queue abort, four trim sites, successful-body read) were killed by behavioral failures, not compiler failures.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).

Whole frozen module re-read in the runtime-services lane (2026-10-25). No platform-fault or event-scheduling equivalence is claimed.
