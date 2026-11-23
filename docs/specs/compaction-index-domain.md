# Public compaction index number domain

Authority: `agent-core/src/harness/compaction/compaction.ts` in the 258073c32 pin. The previous bounded token-suffix behavior belongs to the older 4f9e6f8a4 baseline.

## Requirements

- [x] Public `find_turn_start_index` and `find_cut_point` accept binary64 indices; do not clamp or cast before the frozen loop accesses an entry.
- [x] Preserve JavaScript loop behavior for NaN, infinities, fractions, negative values, empty ranges, and signed zero.
- [x] Report missing indexed entries as `Error` with `Missing session entry at index <index>`; do not panic or return a protocol-normalized value.
- [x] Use `keepRecentMessages` to count the newest context messages after the last compaction. Hidden `bashExecution` messages with truthy `excludeFromContext` do not count.
- [x] Select the nearest valid cut point at or before the recent-message start, then step backward over metadata to the previous message boundary.
- [x] Preserve the returned first-kept index, turn-start index, and split-turn flag.

## Implementation and proof

See [compaction traceability](../porting/traceability/compaction.md). `compaction_index_domain::public_compaction_indices_match_all_js_number_branches` compares 765 frozen/native cases over full, metadata-only, and empty arrays. It observes number tags before JSON output so NaN/null and -0/0 cannot conceal a mismatch. The current focused suite also checks configured message retention, large retained messages, hidden shell executions, and split-turn boundaries.

The typed Rust API does not model sparse JavaScript arrays, exotic array properties, or wrong-typed entry objects. `prepare_compaction` derives its bounds from the entry slice and calls the same public helper with those bounds.
