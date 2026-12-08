# Coding-agent compaction

This spec covers `packages/coding-agent/src/core/compaction/compaction.ts` at pin `258073c32` and its Rust port. See the [behavior trace](../porting/traceability/coding-agent-compaction.md).

## What it must do

- [x] Cut history by the configured recent-message count after the latest compaction. Hidden `!!` commands do not add estimated tokens or count as retained messages. Keep tool-call/result pairs intact.
- [x] Ignore usage recorded before the latest compaction when calculating `tokensBefore`; estimate the rebuilt context until a new assistant usage record exists.
- [x] Carry file operations in chronological use order from prior compaction details, branch summaries, and messages. Remove the previous file-list suffix before reusing its summary.
- [x] Forward the session ID to history, split-turn, and materialization summary requests. Retry only transient returned provider failures; do not retry acquisition or result rejections.
- [x] Reject a summary or materialization response stopped at the token cap. Do not use partial text.
- [x] If a split turn has no new history, carry its previous summary forward without the old file-list suffix. Do not use the removed OpenAI remote-compaction endpoint path.
- [x] Exclude legacy objective reminders and the generic active-goal continuation from compaction input. Keep ordinary extension messages.
- [x] If cancellation arrives during a materialization retry wait, return the aborted result instead of interpreting the last provider error.
- [x] With `compaction.enabled` false and no extension handling `compaction`, a turn above the threshold starts no automatic compaction and reports nothing; a compaction extension still runs (user-approved 2026-12-07; `agent_session::compaction_retry_tests::threshold_compaction_is_skipped_when_disabled_without_a_compaction_extension`, `agent_session_compaction_extensions::auto_compaction_runs_extension_handlers_when_builtin_is_disabled`).

## How it works

- [Compaction behavior and proof](../porting/traceability/coding-agent-compaction.md)
- [Compaction file-operation helpers](coding-agent-compaction-utils.md)
- [Summary retry policy](coding-agent-summarization-retry.md)
- [Materialized compaction summaries](agent-session-compaction-summary.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/compaction.rs` — prepares, generates, and materializes summaries.
- `crates/pi-coding-agent-tools/src/core/compaction/utils.rs` — tracks file operations and formats summary suffixes.
- `crates/pi-coding-agent-tools/src/core/compaction/summarization_retry.rs` — retries transient returned summary failures.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/compaction.rs`
- `crates/pi-coding-agent/tests/compaction_generation.rs`

## Known gaps (current cycle)

None found in the audited re-pin behavior. Repository-wide parity exclusions remain listed in the traceability map.

## Out of scope

Threshold-token parsing, file-operation serialization details, and provider retry classification are specified in [settings manager](settings-manager.md), [compaction utilities](coding-agent-compaction-utils.md), and [summarization retry](coding-agent-summarization-retry.md).
