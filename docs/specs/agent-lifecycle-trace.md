# Agent lifecycle inspection

Frozen `extensions/agent-viewer/src/runtime.ts` and `core/agent-lifecycle-trace.ts` at `4f9e6f8a4` govern historical agent inspection.

## What it must do

- [x] Require storeSessionId for trace; preserve missing-agent and transcript-session mismatch errors.
- [x] Read root/descendant snapshots, ownership, parent start/complete records, successful child end_turn records and terminal outbox without mutation.
- [x] Return exact frozen trace JSON and human-readable text, including timestamp origin and same-timestamp kind ordering. Historical ownership numbers retain JavaScript overflow: `1e400` formats as `Infinity` while serializing as null.
- [x] Exclude unrelated agents and failed end_turn results.
- [x] Exercise realistic missing/mismatched transcript and ownership branches against frozen: absent ownership, numeric-extreme ownership, a child transcript from another session and a deleted child transcript. Malformed JSON and array ownership map to unbound (native test). Adversarial transcript shapes and cycles are the approved input gap.

## How it works

- [Trace symbol mapping and proof gaps](../porting/traceability/agent-lifecycle-trace.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/agent_lifecycle_trace.rs` — whole reader and formatter.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/viewer.rs` — persisted viewer integration and trace validation.

## Tests asserting this spec

- `tests/differential_agent_lifecycle_trace.rs` — four viewer requests, five ownership variants, then a mismatched and a deleted child transcript, all against frozen over the same isolated DB/files.

## Known gaps (current cycle)

None. Adversarial shapes follow the approved input gap ([traceability](../porting/traceability/agent-lifecycle-trace.md)).

## Out of scope

- Repairs/reconciliation of historical data. Inspection reports source behavior, not invented recovery.
