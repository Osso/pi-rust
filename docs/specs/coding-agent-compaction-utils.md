# Coding-agent compaction utilities

This spec covers file-operation tracking and summary text helpers in `packages/coding-agent/src/core/compaction/utils.ts` at pin `4d836f6c5`. See the [traceability map](../porting/traceability/coding-agent-compaction-utils.md).

## What it must do

- [x] Track read paths in least-to-most-recent use order. Track both `write` and `edit` paths as modified. Reusing a path moves it to the newest position.
- [x] Restore stored `readFiles` and `modifiedFiles` from built-in compaction and branch-summary details with JavaScript `String` conversion. Skip details from hook summaries.
- [x] Exclude modified paths from `readFiles`; keep at most the 100 most recent paths in each list, oldest first.
- [x] Remove only the trailing `modified-files` and `read-files` blocks before reusing a summary. Preserve matching tags quoted earlier in the summary body and preserve the text when no trailing block exists.
- [x] Serialize tool-call argument values as JSON and truncate at 1,000 UTF-16 units. Truncate tool-result text at 2,000 units. Do not split a valid surrogate pair, and preserve full-output path markers.
- [x] Include signed public Anthropic narration in assistant summaries and omit private thinking.
- [x] For a `length` stop, report `generation hit the token cap and the summary is incomplete`. For other failures, report `errorMessage` or `Unknown error`.

## How it works

- [Traceability and branch proof](../porting/traceability/coding-agent-compaction-utils.md)
- [Compaction summary lifecycle](agent-session-compaction-summary.md)
- [Shared compaction serialization](../porting/traceability/compaction-utils.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/compaction/utils.rs` — coding-agent file operations and summary helpers.
- `crates/pi-coding-agent-tools/src/core/compaction.rs` — carries file details, strips old suffixes, and maps summary failures.
- `crates/pi-agent-core/src/harness/compaction/utils.rs` — shared serializer with caller-selected tool-result truncation and assistant-text policies.
- `crates/pi-coding-agent/examples/extensions/handoff.rs` — selects the existing code-unit policy for its separate handoff prompt.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_compaction.rs`
- `crates/pi-coding-agent/tests/compaction_utils.rs` — includes the signed-narration/private-thinking regression.
- `crates/pi-coding-agent/tests/compaction_generation.rs`
- `crates/pi-coding-agent/tests/branch_summarization.rs`

## Known gaps (current cycle)

- [x] Current-pin differentials and focused behavior tests pass. Source inventory and touched-crate all-target Clippy pass; the latter compiles the updated handoff example. See the [traceability map](../porting/traceability/coding-agent-compaction-utils.md).
- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Provider retry classification and cooldown behavior are covered by separate compaction specs. Non-JSON JavaScript values are outside the typed Rust message/details boundary.
