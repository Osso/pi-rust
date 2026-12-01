# Orchestrator storage

Source: `packages/orchestrator/src/storage.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/storage.rs`.
Status: **done**. Prior-pin proof: [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| loadMachine/saveMachine/deleteMachine | absent, present, delete idempotence, corrupt JSON, TS→Rust→TS bytes: foundation/differential |
| loadInstances/saveInstances/getInstance/upsertInstance/removeInstance | empty/default, insert/update order, replace/remove and unknown fields: foundation/differential |
| read/open/mkdir/rm/write failures | errors.rs compares nine real FS failure messages to frozen, including private EACCES fixtures and /dev/full ENOSPC |

## Re-pin audit — 258073c32

The pinned source adds shape validation for machine and instance records, including allowed instance statuses and optional string fields. JSON syntax errors now include the record kind and path. Native validation preserves unknown properties and matches source errors.

**VERIFIED (Node v26.11.1 + Rust):** `frozen_storage_shape_validation_and_json_error_context_match_source` and `frozen_protocol_storage_bidirectional_file_bytes` pass 2/2 under the `differential storage` filter. The matrix covers absent files, valid records with unknown fields, non-object records/lists, missing required fields, invalid statuses, null optional fields, malformed JSON, and empty-but-valid strings. `foundation` passes 6/6, including storage upsert/remove order and corrupt-data handling. Logs: `/tmp/pi-rust-repin2/cli/logs/orchestrator-storage-differential-current-pin-node-26.11.1.log`, `/tmp/pi-rust-repin2/cli/logs/orchestrator-storage-foundation-supervisor-current-pin-node-26.11.1.log`.

Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

- GAP: Multi-threaded library embeddings can race on `instances.json` read-modify-write; the workspace ships no native orchestrator binary, and the CLI test embedding uses Tokio's `current_thread` runtime.

Storage-lane shared rm correction2026-10-25: frozen `storage.ts:27-32` uses existsSync then rmSync(machinePath), not unlinkSync. The existing `node_rm_error` adapter now delegates to the shared C++ rm error record: positive errno/syscall`rm` for filesystem failures, while nonrecursive EISDIR validation remains distinct. Missing-path/permission-message behavior is unchanged. [Source lock and cleanup proof](session-transcript-spool.md#cleanup-failure-precedence-2026-10-25). No orchestrator-specific code was changed.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).
