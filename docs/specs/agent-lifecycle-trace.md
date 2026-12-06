# Agent lifecycle inspection

Historical agent inspection reads persisted control DB and transcript records.

## What it must do

- [x] Require storeSessionId for trace; preserve missing-agent and transcript-session mismatch errors.
- [x] Read root/descendant snapshots, ownership, parent start/complete records, successful child end_turn records and terminal outbox without mutation.
- [x] Return trace JSON and human-readable text, including timestamp origin and same-timestamp kind ordering. Historical ownership numbers retain JavaScript overflow: `1e400` formats as `Infinity` while serializing as null.
- [x] Exclude unrelated agents and failed end_turn results.
- [x] Handle missing/mismatched transcript and ownership branches: absent ownership, numeric-extreme ownership, a child transcript from another session and a deleted child transcript. Malformed JSON and array ownership map to unbound (native test).
- [x] Retain matching transcript records despite parent cycles, missing parent references and duplicate entry IDs; skip a truncated final JSONL record. Bound descendant traversal to one occurrence per agent ID, even on cyclic or duplicate snapshot input.

## How it works

- [Trace symbol mapping and proof gaps](../porting/traceability/agent-lifecycle-trace.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/agent_lifecycle_trace.rs` — whole reader and formatter.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/viewer.rs` — persisted viewer integration and trace validation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agents_core_shared_viewer.rs` — `historical_lifecycle_trace_combines_persisted_records_in_timestamp_order`, `historical_trace_requires_store_session_id`, `agent_viewer_reports_missing_and_mismatched_sessions`, `lifecycle_trace_filters_child_end_turns_before_agent_creation`, `lifecycle_trace_maps_malformed_and_array_process_identity_to_unbound`, `lifecycle_trace_formats_every_event_kind`, `lifecycle_trace_reads_cyclic_orphan_and_duplicate_transcript_entries_and_skips_truncated_line`, and `lifecycle_trace_bounds_cyclic_and_duplicate_descendant_snapshots`.

## Out of scope

- Repairs/reconciliation of historical data. Inspection reports source behavior, not invented recovery.
