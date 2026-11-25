# Coding-agent compaction traceability

Frozen target: `258073c32`, `core/compaction/compaction.ts` (1039 lines) and `index.ts` (7 lines). The whole-module audit below is for `4f9e6f8a4` (2026-10-25); the re-pin delta audit is in progress.
Rust: `crates/pi-coding-agent-tools/src/core/compaction.rs`.

The separate transient summary-request retry helper is tracked in [coding-agent-summarization-retry](coding-agent-summarization-retry.md); it does not retry stream acquisition or result rejection. Utility-level file tracking, summary truncation, suffix cleanup, and failure reasons are tracked in [coding-agent-compaction-utils](coding-agent-compaction-utils.md).

## Export and branch map

| Frozen surface / branches | Native representation | Proof |
| --- | --- | --- |
| `CompactionDetails`, `CompactionSourceInfo`, `CompactionResult<T>` | Matching records; no obsolete usage field | Native generation serialization; complete frozen split/non-split result comparison |
| `CompactionSettings`, `DEFAULT_COMPACTION_SETTINGS` | Coding-agent-specific four-field settings; harness interface unchanged | Frozen predicate/preparation settings vectors |
| `calculateContextTokens`, `ContextUsageEstimate`, `estimateContextTokens`, `estimateTokens` | Shared compatible helpers | `differential_token_calculation_and_estimation`; native usage/role tests |
| `getLastAssistantUsage`: backwards valid assistant search, skip aborted/error/zero | `get_last_assistant_usage` | Frozen empty/user-only/valid-with-invalid-tail matrix; native three usage tests |
| `shouldCompact`: validate percentage before disabled; percentage then model threshold then reserve | Fallible `should_compact` | Ten valid precedence/boundary cases; ten validation/enabled combinations |
| `findTurnStartIndex`, `CutPointResult`, `findCutPoint` | Literal protected-suffix selection; unused budget argument retained | Frozen cut/turn matrix including custom turn starts; native metadata/active-turn/token-cap tests |
| `CompactionPreparation`, `prepareCompaction` | Latest boundary, first-kept lookup, history/prefix partition, goal-reminder filtering, cumulative file tracking | Seven frozen preparation fixtures including percentage37.5; native repeated/active-turn/goal-reminder fixtures |
| `generateSummary` | `GenerateSummaryOptions` carries the positional Rust inputs, including `sessionId`; text-only result | Frozen complete model/context/options/result comparison: history/update/empty previous/trimmed or blank focus/empty output; stream request checks `sessionId` |
| `MaterializeCompactionSummaryOptions`, `MaterializeCompactionSummaryResult`, `materializeCompactionSummary` | Matching options; native aborted/summary enum | Frozen complete checkpoint request and result, aborted, whitespace rejection, missing checkpoint; four native materialization cases |
| `compact` | Text-only history/prefix composition, file suffix, UUID check, duration/source/details result | Frozen split/history-only/no-history/empty-prefix request and result matrices; native generation tests |
| `index.ts` | Existing module re-exports | All differential helpers import the actual frozen index |

Internal extraction, valid cut points, protected three-message/10000-token suffix, active-turn floor, adjacent metadata, source prompts, token budgets and request construction were compared branch by branch. Acquisition and result rejection remain fallible; existing acquisition/lossless tests cover those boundaries. All generation tests inject streams; no provider network is used.

## Re-pin corrections

- Removed the old budget-cut pass: frozen ignores `_keepRecentTokens`. Parent's cut-point baseline is reproduced in `/tmp/repin-compaction-cut-red.log`; frozen retains index2, old native retained index4. `red2.log` proves custom turn-start classification differed too. Both are now GREEN.
- Added percentage settings, validation ordering, inclusive boundaries and model-threshold forwarding. `/tmp/repin-compaction-threshold-red.log` records the old predicate mismatches. Session wiring and trailing-message ordering are mapped in [agent-session](agent-session.md).
- Propagated `sessionId` through compaction and branch-summary stream requests; native summary option fixtures pass `None` when no session is supplied.
- Re-pin 258073c32 removes OpenAI remote-compaction endpoint calls and remote source metadata. Normal plaintext compaction and generic hooks remain; provider-native saved-history loading, request serialization, materialization, and editing remain.
- Copied frozen current-state update wording and continuation guidance; trim custom focus and suppress empty previous-summary tags. Prefix summaries receive the same focus. Empty history/prefix output now raises the source error.
- When split-turn history is empty, use the previous summary after removing its file-operation details instead of replacing it with `No prior history.` `compaction_generation::carries_previous_summary_when_split_turn_has_no_history` passes (`/tmp/pi-rust-repin2/session-rt4/split-summary-green.log`).
- Compaction preparation carries branch-summary file lists forward, retains newer reads under the configured cap, and preserves recent file operations from a prior compaction. `carries_branch_summary_files_into_compaction_and_keeps_a_newer_read_under_the_cap` and `retains_recent_file_operations_carried_from_a_compaction` pass (`/tmp/pi-rust-repin2/session-rt4/compaction-fileops-tests-green.log`).
- Removed `SummaryWithUsage`, `generate_summary_with_usage`, usage aggregation, old options naming and result usage. No compatibility alias remains. Mechanical fixture/export fallout is listed in the [proof ledger](../agent-session-repin-proof.md).

DISCREPANCY: frozen marks a selected custom/branch/bash turn start as split with `turnStartIndex == firstKeptEntryIndex`; this counterintuitive result is retained literally and tested.

Gap: adversarial/wrong-typed inputs, OS faults, numeric extremes and runtime scheduling oddities follow the repository parity exclusion; existing lossless carriers remain intact.

## Proof

At `0671e013f` plus fixture-only `880c13455`: helper batch36 passes plus its corrected stale-budget unit1 pass; generation batch15 passes, expanded frozen generation4 passes, native branch14 passes, last-usage frozen matrix1 pass. Warning-mode targeted library/test Clippy exits0 with zero changed-line findings. Commands, exact scopes and logs: [proof ledger](../agent-session-repin-proof.md). No workspace or independent final-gate claim.
