# Public compaction index number domain

Authority: `agent-core/src/harness/compaction/compaction.ts` in the 258073c32 pin. The previous bounded token-suffix behavior belongs to the older 4f9e6f8a4 baseline.

## Requirements

- [x] Public `find_turn_start_index` and `find_cut_point` accept binary64 indices; do not clamp or cast before the frozen loop accesses an entry.
- [x] Preserve JavaScript loop behavior for NaN, infinities, fractions, negative values, empty
  ranges, and signed zero. Test: `compaction::compaction_number_indices_preserve_empty_loop_results`.
- [x] Report missing indexed entries as `Error` with `Missing session entry at index <index>`; do
  not panic or return a protocol-normalized value.
  Test: `compaction::compaction_number_indices_report_missing_entries`.
- [x] Use `keepRecentMessages` to count the newest context messages after the last compaction. Hidden `bashExecution` messages with truthy `excludeFromContext` do not count.
- [x] In the coding agent, keep at most about 20,000 estimated tokens of these messages, but always the newest one, and a tool result only together with its call. Without this limit three foremen kept a median of 23k to 36k and up to 55k estimated tokens, mostly tool results (2026-12-30). Test: `compaction::large_recent_messages_are_kept_only_up_to_the_token_limit`.
- [x] Select the nearest valid cut point at or before the recent-message start, then step backward over metadata to the previous message boundary.
- [x] Preserve the returned first-kept index, turn-start index, and split-turn flag.

## Implementation and proof

See [compaction traceability](../porting/traceability/compaction.md).
`crates/pi-agent-core/tests/compaction.rs::covers_cut_point_and_turn_start_edge_cases` checks
ordinary indices, metadata-only arrays, and message boundaries. The focused suite also checks
configured message retention, large retained messages, hidden shell executions, and split-turn
boundaries. The `compaction_number_indices_*` tests check binary64 loop and error behavior.

The typed Rust API does not model sparse JavaScript arrays, exotic array properties, or wrong-typed entry objects. `prepare_compaction` derives its bounds from the entry slice and calls the same public helper with those bounds.
