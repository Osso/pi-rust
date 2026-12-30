# Frozen compaction.ts

Source: [common pin](../source-lock.json), `agent-core/src/harness/compaction/compaction.ts:1–846`.
Rust: `crates/pi-agent-core/src/harness/compaction/mod.rs`.

| Export/branch | Proof |
|---|---|
| Token estimates, context usage, last assistant usage, thresholds and default settings | `compaction.rs`; corresponding `differential_compaction` cases |
| Cut points, turn starts, bounded protected suffix, latest active user floor and metadata rewind | Same differential; focused large-user/tool-cycle tests |
| `prepareCompaction`, latest summary, `firstKeptEntryId`, kept-history boundary, split turn and file details | Native-tree focused tests and frozen preparation differential |
| `generateSummary`, initial/update/custom prompts, raw UTF-16 clipping, token caps, errors and aborts | Frozen faux-provider differential; `lossless_provider_errors` |
| `compact`, history-only/prefix-only/split output, files, first-kept ID, errors and aborts | Same differential and 31 focused compaction tests |
| `CompactionDetails`, `CompactionSettings`, `ContextUsageEstimate`, `CutPointResult`, `SUMMARIZATION_SYSTEM_PROMPT` | Retained public record tests plus runtime differential |

Frozen intentionally ignores `thinkingLevel`; requests contain only maxTokens/signal. No core retry API, usage-returning summary helper, generated request session ID, cache override, or retained-tail result remains. Obsolete assertions for those removed APIs were replaced with frozen text/first-kept-ID and exact request assertions; retry-only callback tests were removed. Coding-agent summary retries and the temporary no-op callback type were also retired in the [rejectable acquisition integration](stream-acquisition.md).

Native-tree `firstKeptEntryId` replaces embedded retained tails. [Session proof](agent-core-tree-session.md).

Provider-message timestamps now retain f64. Summary/custom creators parse timestamp strings with native Date.parse, including NaN; typed conversion no longer rejects non-integral/nonfinite/signed-zero values. [Timestamp integration and bounded proof](message-timestamps.md).

GREEN: `tree-compaction-dev2.log` (31 compaction +13 branch tests), `tree-compaction-oracle-dev2.log` (whole frozen matrix), `tree-native-boundaries-dev.log`. Artifacts under `/tmp/pi-rust-repin-delta-agent-core/`; no final suite claim.

## Public index number domain

[Contract](../../specs/compaction-index-domain.md). Public findTurnStartIndex/findCutPoint now accept f64 and return NativeNodeError when frozen array access throws. Direct numeric loop/dereference order preserves NaN/empty/fractional ranges and signed zero rather than pre-clamping to usize. Protected suffix calculations keep their bounded usize representation; prepareCompaction derives its bounds from the entry slice and calls the same public helper with that invariant.

RED `compaction-index-domain-red.log` exposed the usize-only infallible API. GREEN `compaction-index-domain-green1.log` and `compaction-index-domain-regression.log`:765 direct frozen cases (full/metadata/empty arrays),31 existing focused tests, and the unchanged whole frozen compaction differential. This closes the last index-domain proof gap. The parent-reported old find_cut_point differential RED was not reproduced: that target was already GREEN in `compaction-index-existing-red.log` before this slice, despite the artifact filename; no assertions were weakened to make it pass.

## Re-pin 258073c32

| Frozen delta | Rust behavior and proof |
|---|---|
| `CompactionSettings.keepRecentMessages` and default 20 | Public Rust field renamed to `keep_recent_messages`; default value matches the pinned object. `compaction_settings` and `default_compaction_settings_match_the_source_values`. Shared JavaScript object identity remains an open boundary in [default settings](default-compaction-settings.md). |
| `estimateTokens` and recent-context selection | Hidden `bashExecution` records contribute zero estimated tokens and do not count toward `keepRecentMessages`. The cut point selects the closest valid point at or before the message-count boundary; the old fixed three-message/10,000-token suffix and active-turn-floor algorithm is removed. Since 2026-12-30 the coding agent also limits the kept messages to about 20,000 estimated tokens ([spec](../../specs/compaction-index-domain.md)). Native tests: `hidden_shell_executions_do_not_count_as_retained_context`, large-message, and split-turn cases. |
| Recompaction state | If no assistant usage follows the previous compaction, `tokensBefore` sums current context estimates rather than reusing stale provider usage. Previous summary text carries into a split turn with no history messages. Branch-summary and compaction details join file operations before compaction. Native preparation cases cover stale usage, previous summaries, and branch/compaction details. |
| Summary failure and split-turn prompt | `length` stop reasons use the frozen incomplete-summary error; split-turn prompts append nonempty custom instructions. Native generation/compaction tests cover both. |
| Public index and end-to-end compaction | `compaction_index_domain::public_compaction_indices_match_all_js_number_branches` passes all 765 current-pin cases. `differential_compaction::compaction_core_matches_the_pinned_typescript_source` compares the core compaction APIs with the pinned source. |

Proof: `/tmp/pi-rust-repin2/ai-core/compaction-core-suite.log` — 68 passed, 0 failed with the separate branch-summary differential excluded; `/tmp/pi-rust-repin2/ai-core/compaction-core-differential.log` — 1 passed. The unfiltered branch-summary differential remains a separate pending source row and is not claimed here.

