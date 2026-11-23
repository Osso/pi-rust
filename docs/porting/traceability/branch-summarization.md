# Frozen branch-summarization.ts

Source: [common pin](../source-lock.json), `agent-core/src/harness/compaction/branch-summarization.ts:1–259`.
Rust: `crates/pi-agent-core/src/harness/compaction/branch_summarization.rs`.

| Export/branch | Proof |
|---|---|
| `collectEntriesForBranchSummary`: common ancestor, abandoned chronological path, absent old leaf | `branch_summarization.rs` and native-tree `differential_compaction` |
| `prepareBranchEntries`: reverse budget, tool-result exclusion, summary overshoot; whole-branch tool-call files and prior compaction/branch-summary details are collected before message selection | Frozen `differential_compaction::branch_summarization_matches_the_pinned_typescript_source` and focused preparation tests |
| `generateBranchSummary`: empty result, prompt, custom append/replace, context budget, model-capped output, length-stop error, preamble/files | Same differential and 15 focused tests |
| Failed/aborted provider responses and raw UTF-16 error messages | Same differential plus `lossless_provider_errors` |
| `BranchSummaryDetails`, preparation/result records | Public mutation test and output differential |

Frozen has no retry or usage result: transient provider failure returns immediately; remaining queued response proves no retry. Requests do not add cache overrides. Old lane fixtures now move the native tree leaf.

Provider timestamps now retain f64; the temporary checked conversion has been removed ([integration proof](message-timestamps.md)). [Owned session getter approval](agent-core-tree-session.md).

GREEN artifacts for the earlier collection/tree matrix: `tree-compaction-dev2.log`, `tree-compaction-oracle-dev2.log`, `tree-native-boundaries-dev.log` under `/tmp/pi-rust-repin-delta-agent-core/`. Current-pin re-pin proof: `/tmp/pi-rust-repin2/ai-core/branch-summarization-final-native.log` (15 passed), `/tmp/pi-rust-repin2/ai-core/compaction-final.log` (69 passed, including the preparation/generation differential), and `/tmp/pi-rust-repin2/ai-core/agent-harness-final.log` (12 passed, including compact listener-write settlement).

`branch_summary_paths` closes the remaining error/path matrix: 11 direct frozen/native cases cover absent/empty old leaf short-circuit, missing old/target IDs, corrupt old/target ancestors, disconnected roots, same target, ancestor navigation in both directions, and a custom storage whose getEntry disappears after path snapshots. Exact returned entries/common ancestor and SessionError name/code/message are asserted. GREEN `branch-summary-paths-final-green.log`; initial fixture compile log only lacked the explicit SessionMetadata generic. No production behavior changed or source failure was normalized.

## Re-pin 258073c32

- `prepareBranchEntries` now gathers message tool-call file paths and stored details from all branch-summary and compaction entries before applying the reverse token budget; hook-generated details remain excluded. The full frozen differential and the 15-test native branch-summary group pass.
- `generateBranchSummary` requests `min(4096, model.maxTokens)` when the model cap is positive, otherwise 4096. A `length` stop returns `summarization_failed` with the frozen incomplete-summary reason. Native cap/length cases and the full frozen differential pass.
- The type-only `Model<any>` to `Model<Api>` source tightening has no runtime counterpart; Rust uses the provider-neutral `pi_ai::types::Model`.
- Wrong-shaped or exotic JSON details that cause JavaScript conversion faults remain within the repository's recorded adversarial-input gap.

