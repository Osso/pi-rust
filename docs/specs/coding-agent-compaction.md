# Coding-agent compaction

This spec covers `packages/coding-agent/src/core/compaction/compaction.ts` at pin `258073c32` and its Rust port. See the [behavior trace](../porting/traceability/coding-agent-compaction.md).

## What it must do

- [x] Cut history by the configured recent-message count after the latest compaction. Hidden `!!` commands do not add estimated tokens or count as retained messages. Keep tool-call/result pairs intact.
- [x] Ignore usage recorded before the latest compaction when calculating `tokensBefore`; estimate the rebuilt context until a new assistant usage record exists.
- [x] Carry file operations in chronological use order from prior built-in compaction details, built-in branch-summary details, and messages.
- [x] When a history-summary request includes the previous summary, omit a trailing file list only if it exactly matches the list generated from the previous built-in compaction's stored file details. Keep all other summary text, including file tags in hook summaries. Carry the tracked file operations into the new summary's file lists and details.
- [x] The runtime, not the model, carries what the user typed (input source `interactive` or `rpc`) from compaction to compaction: text unchanged, with the entry time to the minute, at most 500 characters of one message, the newest messages up to 12,000 characters in total. They follow the summary in a `<user-messages>` block and are stored in the entry's `details.userMessages`. Mail of other sessions and agents, task texts of sub-agents and answers to `ask_questions` are not in the block. The previous summary goes into the next request without it. Reason: reworded summaries turned a permission of the user into a restriction (2026-12-27). All text typed into the terminal has the source `interactive`, also when it is queued during a turn or a compaction. Outer whitespace is removed; a shortened message ends with a truncation note, which counts toward the total. Not carried: messages of a branch that the user left with `/tree`, and messages cut by a summary that an extension supplies. A proactive compaction that reuses the cached request sees the old block in its context. Entries without `userMessages` stay readable; messages summarized before this field existed are not recovered. Test: `compaction_generation::part_1::typed_user_messages_stay_unchanged_through_three_compactions`.
- [x] Forward the session ID to history, split-turn, and materialization summary requests. Retry only transient returned provider failures; do not retry acquisition or result rejections.
- [x] For proactive compaction with a cache deadline, disable provider-level retries and send no transient or shorter `Length` retry once the deadline is reached or a retry delay would end at or after it. Manual and required compaction keep unlimited retries.
- [x] For an ordinary rolling history summary, ask for text that fits within half of the existing output cap (80% of the reserved tokens, rounded down and limited by any positive model output limit). If generation stops with `Length`, discard the partial text. Unless the request has been aborted, make one new attempt from the same input, with the same focus, but ask for a shorter summary that fits within one quarter of the original cap. Do not raise the output cap. If the second attempt also stops with `Length`, report the incomplete-summary error. Never use partial text. Do not apply this policy to branch summaries, checkpoint materialization, or split-turn prefix summaries.
- [x] Reject a checkpoint materialization response stopped at the token cap.
- [x] If a split turn has no new history, carry its previous summary forward without the old file-list suffix. Do not use the removed OpenAI remote-compaction endpoint path.
- [x] Exclude legacy objective reminders and the generic active-goal continuation from compaction input. Keep ordinary extension messages.
- [x] Every history summary request, also one sent from the prompt cache, and every branch summary that uses the default prompt allows only requirements of the user or an instruction file under Constraints & Preferences, each with its source. A limit from an agent, another session, the Supervisor, a tool or a finished task goes under Key Decisions as the agent's own choice, or is omitted. An older entry without a known source moves there as "source not known". A limit that the user rejected is removed (2026-12-29).
- [x] A refusal by the assistant or provider is not a constraint or a general fact: the summary corrects an earlier one that says so, and names the declined work and who declined it under Blocked.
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
- `crates/pi-coding-agent/tests/compaction_generation.rs` — summary generation, including the scripted shorter-regeneration, repeated `Length`, abort, and cache-window retry cases in `compaction_generation/part_1.rs`. The tests `rolling_compaction_omits_generated_file_lists_from_the_provider_prompt` and `rolling_compaction_preserves_hook_summary_file_tags` cover previous-summary reuse.

## Known gaps (current cycle)

- [x] Verify the rolling-summary length targets and shorter regeneration against the scripted cases above.

## Out of scope

Threshold-token parsing, file-operation serialization details, and provider retry classification are specified in [settings manager](settings-manager.md), [compaction utilities](coding-agent-compaction-utils.md), and [summarization retry](coding-agent-summarization-retry.md).
