# Coding-agent compaction traceability

Frozen target: `258073c32`, `core/compaction/compaction.ts` and `index.ts`. Whole-module audit: 4f9e6f8a4 (2026-10-25); re-pin audit: 258073c32 (2026-11-25). Feature contract: [coding-agent compaction spec](../../specs/coding-agent-compaction.md).
Rust: `crates/pi-coding-agent-tools/src/core/compaction.rs`.

The separate transient summary-request retry helper is tracked in [coding-agent-summarization-retry](coding-agent-summarization-retry.md); it does not retry stream acquisition or result rejection. Utility-level file tracking, summary truncation, suffix cleanup, and failure reasons are tracked in [coding-agent-compaction-utils](coding-agent-compaction-utils.md).

## Export and branch map

| Frozen surface / branches | Native representation | Proof |
| --- | --- | --- |
| `CompactionDetails`, `CompactionSourceInfo`, `CompactionResult<T>` | Matching records; no obsolete usage field | Native generation serialization; complete frozen split/non-split result comparison |
| `CompactionSettings`, `DEFAULT_COMPACTION_SETTINGS` | Coding-agent-specific four-field settings with `thresholdTokens` and `keepRecentMessages`; harness interface unchanged | Frozen predicate/preparation settings vectors; native recent-message fixtures |
| `calculateContextTokens`, `ContextUsageEstimate`, `estimateContextTokens`, `estimateTokens` | Shared compatible helpers | `differential_token_calculation_and_estimation`; native usage/role tests |
| `getLastAssistantUsage`: backwards valid assistant search, skip aborted/error/zero | `get_last_assistant_usage` | Frozen empty/user-only/valid-with-invalid-tail matrix; native three usage tests |
| `shouldCompact`: parse `thresholdTokens` before the disabled check; use its inclusive threshold capped at 90% of the supplied context window, otherwise the model threshold, then reserve space | Fallible `should_compact` | Ten valid precedence/boundary cases; ten validation/enabled combinations |
| `findTurnStartIndex`, `CutPointResult`, `findCutPoint` | Keep the configured number of newest context messages, excluding hidden `!!` commands; start after the latest compaction; move cuts back to valid turn/tool boundaries and include adjacent metadata | Frozen cut/turn matrix; native recent-message, hidden-command, tool-result, custom-message, and metadata tests |
| `CompactionPreparation`, `prepareCompaction` | Latest compaction boundary, first-kept lookup, history/prefix partition, legacy and active-goal reminder filtering, stale-usage rejection, and file operations in entry order, including built-in branch-summary details | Frozen preparation fixtures; native repeated-compaction, stale-usage, branch-file-list, active-turn, and goal-reminder tests |
| `generateSummary` | `GenerateSummaryOptions` carries `sessionId`; transient returned provider errors use the shared retry helper; `error` and `length` stops fail with the frozen reason | Frozen complete model/context/options/result comparison; native exact request, session-ID, retry, cancellation, provider-error, and token-cap tests |
| `MaterializeCompactionSummaryOptions`, `MaterializeCompactionSummaryResult`, `materializeCompactionSummary` | Matching options, including `sessionId`; `error` and `length` stops fail with the frozen reason; signal cancellation after a retry wait returns `Aborted`; aborted/summary results remain distinct | Frozen complete checkpoint request and result, aborted, whitespace rejection, missing checkpoint; native exact session-ID, token-cap, and retry-wait cancellation tests |
| `compact` | Text-only history/prefix composition, one current file suffix, UUID check, duration/source/details result; when split-turn history is empty, carry the prior summary forward without its old file suffix; no remote compaction endpoint path | Frozen split/history-only/no-history/empty-prefix request and result matrices; native generation and previous-summary tests |
| `index.ts` | Existing module re-exports | All differential helpers import the actual frozen index |

The 4f9e6f8a4 baseline audit covered extraction, valid cut points, the old protected suffix and active-turn floor, adjacent metadata, prompts, token budgets, and request construction. The current-pin changes below replace the old token-budget cut and protected suffix. Acquisition and result rejection remain fallible; generation tests inject streams and use no provider network.

## Re-pin 258073c32 delta

- `thresholdPercent` and `keepRecentTokens` are replaced by absolute `thresholdTokens` and `keepRecentMessages`. The threshold is capped at 90% of the supplied context window. The recent-message cut excludes hidden `!!` commands and preserves tool-call/result boundaries.
- `tokensBefore` ignores usage from messages retained before the latest compaction when there is no fresh post-compaction usage. File operations replay prior compaction details, branch-summary details, and message tool calls in chronological use order.
- Summary requests forward `sessionId`. Transient returned provider failures use the separate retry helper; rejected acquisition/result errors are not retried. History and materialization responses stopped at `length` are rejected with the shared failure reason.
- If split-turn history is empty, carry the previous summary forward without its old file-list suffix. OpenAI remote-compaction endpoint calls and remote source metadata are removed; provider-native saved-history loading and materialization remain.
- Branch-summary file lists in compaction preparation are tracked here; branch summary generation and its output cap are traced in [coding-agent-branch-summarization](coding-agent-branch-summarization.md).

DISCREPANCY: frozen marks a selected custom/branch/bash turn start as split with `turnStartIndex == firstKeptEntryIndex`; this counterintuitive result is retained literally and tested.

Gap: adversarial/wrong-typed inputs, OS faults, numeric extremes and runtime scheduling oddities follow the repository parity exclusion; existing lossless carriers remain intact.

## Re-pin 258073c32 → e731bb033

- VERIFIED: compaction preparation filters the four frozen reminder prefixes, including `Continue working toward the active goal.`; ordinary extension messages remain in the summary. Proof: `compaction::excludes_goal_reminders_but_preserves_other_extension_messages`.
- VERIFIED: materialization checks the signal after a summary retry wait and reports `Aborted` without a second request. Proof: `compaction_generation::materialization_reports_cancellation_when_abort_arrives_during_retry_wait`.

## Proof

Re-pin tests pass: `cargo test -p pi-coding-agent --test suite_session_1 compaction::` (44), `... compaction_generation::` (23), `cargo test -p pi-coding-agent --test suite_core_1 branch_summarization::` (23), `... differential_compaction::` (11), and `... differential_compaction_generation::` (5). These cover hidden-command token estimates, stale pre-compaction usage, recent-message cut points, ordered branch file operations, exact session-ID forwarding, retries, split-turn summary reuse, and length-stop rejection. The broader workspace gate remains outside this lane; detailed command outputs are in `/tmp/pi-rust-repin2/session-compact/ledger.md`.

Bug hunt 2026-11-29: `find_valid_cut_points` and the backward metadata scan port frozen `findValidCutPoints`/`findCutPoint` exactly (bashExecution, custom, branchSummary, compactionSummary roles; branch_summary/custom_message entries; stop at context-producing entry types). The stale native `is_cut_point_message` is removed. Proof: `differential_find_cut_point_and_turn_start` bash/branch-summary cases.
Bug hunt 2026-11-29: `prepare_compaction` keeps the previous summary verbatim (frozen `prevCompaction.summary`); only the split-turn carry-forward strips file operations. Proof: `differential_prepare_compaction` read-files case.
