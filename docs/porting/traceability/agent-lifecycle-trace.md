# Historical agent lifecycle trace

Whole frozen `core/agent-lifecycle-trace.ts` at `4f9e6f8a4` maps to `core/agent_lifecycle_trace.rs`; the agent-viewer persisted path uses the trace only with explicit storeSessionId. Whole-module audit completed 2026-10-25 under the lighter-proof rule.

| Export / branches | Native | Proof |
|---|---|---|
| readAgentLifecycleTrace | read_agent_lifecycle_trace | differential_agent_lifecycle_trace reads same isolated SQLite and JSONL as frozen |
| agentSnapshotEvent / descendantTraceEvents / listTraceDescendants | snapshot + BFS adjacency/visited set | root, child, grandchild and unrelated agent fixtures |
| readRuntimeOwnership / parseProcessIdentity | readonly ownership query + parsed process value | owner main, session, pid/ticks/incarnation differential; 100.0 / -0 / 1e21 formatting RED reproduced JSON-number drift; shared JS parser/number formatter fixes it; float/-0/exponent/absent ownership cases; overflow pid/ticks fixtures reproduce nonfinite loss and now retain binary64 until formatting, serializing nonfinite fields as null (GREEN; finite-only mutant killed); malformed JSON and arrays return unbound ownership (258073c32 Rust test) |
| readTerminalOutboxEvents | per-root/descendant ordered rows | pending child event, attempts/error fields differential |
| readParentAgentEvents / parentAgentEvent | real session-manager file entries | matching start/complete, child transcript reference |
| readChildEndTurnEvents / childEndTurnEvent / readEndTurnReason | transcript ID/header and max(header timestamp, agent.createdAt) filter; successful end_turn only | successful and errored child end_turn fixtures; pre-agent entry excluded while equal/later entries remain (258073c32 Rust test) |
| compareTraceEvents / TRACE_EVENT_ORDER | stable locale timestamp sort + kind priority | all events share a timestamp, exact ordered trace differential |
| formatAgentLifecycleTrace / formatOwnership / formatTraceEvent | same formatting helpers | exact viewer text plus JSON differential |

Reader never mutates DB/transcripts. Ownership JSON uses the shared JavaScript parser, not serde parsing, and number interpolation uses JavaScript Number-to-string semantics.

## Successor audit

The 2026-10-25 common-pin audit covered 402 frozen lines: readonly DB lifecycle, parent adjacency/BFS and stable ordering, agent snapshots, optional runtime ownership/process fields, ordered outbox mapping, parent custom records and lifecycle filtering, child transcript/header/session/timestamp filtering, successful end_turn extraction, timestamp locale ordering and formatters. The 258073c32 deltas are recorded below.

Existing common-pin proof re-run: `cargo test -j3 -p pi-coding-agent --test suite_core_1 differential_agent_lifecycle_trace::` PASS, `/tmp/runtime-successor-lifecycle-trace.log`. The single test exercises seven same-DB/JSONL frozen viewer cases with exact JSON and displayed text; prior ownership number fixes remain covered. This module reads persistence through the shared already-proved codecs and writes none.

## Re-pin delta 258073c32

`readChildEndTurnEvents` filters at the later of the transcript header timestamp and `agent.createdAt`, so inherited/attached transcript entries from before agent creation are not lifecycle evidence. `parseProcessIdentity` returns unbound ownership for malformed JSON; arrays and other non-object values already do so in Rust.

Proof: `agents_core_shared_viewer::lifecycle_trace_filters_child_end_turns_before_agent_creation` and `lifecycle_trace_maps_malformed_and_array_process_identity_to_unbound` pass 2/2; the existing same-DB frozen trace differential passes 1/1. Storage and agent test Clippy pass; `cargo check -p pi-coding-agent-storage` passes.

Native `agents_core_shared_viewer::lifecycle_trace_reads_cyclic_orphan_and_duplicate_transcript_entries_and_skips_truncated_line` verifies complete parent/child JSONL records survive missing parents, circular references and duplicate IDs, with truncated records skipped and files unchanged. `lifecycle_trace_bounds_cyclic_and_duplicate_descendant_snapshots` verifies one descendant event pair for the first occurrence of a duplicate child in a cyclic snapshot list.

- GAP: other malformed transcript shapes, numeric extremes and exotic OS/runtime faults remain under the approved input/runtime gap; exact UTF-16 carriers are retained.
No additional source bug was found. The output is a historical event list, not a reconciled lifecycle timeline.
