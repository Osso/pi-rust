# Coding-agent branch summarization

This spec covers `packages/coding-agent/src/core/compaction/branch-summarization.ts` at pin `258073c32` and its Rust port. See the [behavior trace](../porting/traceability/coding-agent-branch-summarization.md).

## What it must do

- [x] Collect abandoned-branch messages in chronological order and select recent history within the configured token budget.
- [x] Collect tool-call file operations before applying the message budget. Replay stored compaction file lists at their `firstKeptEntryId`, or before branch entries when that ID is absent. Ignore hook-generated summary details.
- [x] Keep the file lists in the result and formatted summary when no message fits the budget.
- [x] Forward the session ID to the summary request. Limit output to 4096 tokens or the positive model output limit, whichever is lower.
- [x] The default prompt uses the constraint and refusal rule of [coding-agent compaction](coding-agent-compaction.md). Instructions that replace the default prompt do not get it.
- [x] Reject a `length` stop with `Branch summarization failed: generation hit the token cap and the summary is incomplete`; do not return partial summary text.

## How it works

- [Branch summary behavior and proof](../porting/traceability/coding-agent-branch-summarization.md)
- [Coding-agent compaction file operations](coding-agent-compaction-utils.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/compaction/branch_summarization.rs` — collects branch history, tracks file operations, and generates summaries.
- `crates/pi-coding-agent-tools/src/core/compaction/utils.rs` — stores file-operation ordering and formats path lists.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/branch_summarization.rs`

## Known gaps (current cycle)

None found in the audited re-pin behavior. Repository-wide parity exclusions remain listed in the traceability map.

## Out of scope

Provider retry classification and file-list retention limits are specified in [coding-agent summarization retry](coding-agent-summarization-retry.md) and [coding-agent compaction utilities](coding-agent-compaction-utils.md).
