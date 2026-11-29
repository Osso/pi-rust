# Coding-agent branch summarization traceability

Frozen target: `258073c32`, `core/compaction/branch-summarization.ts`; whole-module audit: 4f9e6f8a4 (2026-10-25), re-pin audit: 258073c32 (2026-11-25). Feature contract: [branch summarization spec](../../specs/coding-agent-branch-summarization.md).
Rust: `crates/pi-coding-agent-tools/src/core/compaction/branch_summarization.rs`.

| Frozen surface / branches | Native | Proof |
| --- | --- | --- |
| `BranchSummaryResult`, `BranchSummaryDetails`, `BranchPreparation`, `CollectEntriesResult`, `GenerateBranchSummaryOptions`, `FileOperations` export | Matching records/options; owned values under repository approval | Native fixtures and full frozen result serialization |
| `collectEntriesForBranchSummary`: no old leaf; deepest common ancestor; backwards walk and chronological result | `collect_entries_for_branch_summary` | Two native collection tests; actual frozen session-file collection differential |
| Entry conversion: omit tool results/metadata, include custom/branch/compaction entries | `get_message_from_entry` | Native entry fixtures and frozen preparation vectors |
| `prepareBranchEntries`: collect tool and non-hook summary file lists before budget selection; place compaction details at their `firstKeptEntryId` (or at the start when absent); newest-first budget with summary overflow allowed below90%; stop at first overflow | `prepare_branch_entries` | Native all-entry/budget, ordering, hook, custom, compaction, and summary-overflow tests; frozen preparation fixtures |
| `generateBranchSummary`: context-window/default history budget; preserve file lists when no message fits; default/append/replace instructions; empty custom instructions falsey; forward `sessionId` | `generate_branch_summary` | Native no-content/file-list, instruction, and exact session-ID tests; frozen generation scenarios |
| Request options and completion: system prompt/conversation/preamble; max output is `min(4096, positive model maxTokens)`; cache none; supplied auth/headers/env/signal/session ID/stream; acquisition failures | Existing injected-stream boundary | Frozen model/context/options snapshots; native request, model-cap, session-ID, and acquisition tests |
| Aborted/error/empty error fallback; reject `length` stops with the shared token-cap reason; join all text including whitespace; preserve file lists and suffix | Matching result branches | Frozen aborted/error/whitespace/success result comparison; native token-cap rejection and no-message file-list tests |

Removed native-only `usage` from the result and corrected empty custom instruction truthiness. Frozen history compaction filters whitespace-only blocks; this branch module does not, and retains the preamble even for whitespace-only output. Transient returned provider errors use the shared summarization-retry helper; acquisition and result rejection remain non-retry failures.

Gap: adversarial/wrong-typed inputs, OS faults, numeric extremes and runtime scheduling oddities follow the repository parity exclusion; native owned returns use the standing approval.

## Re-pin delta and proof

- Branch file operations include tool calls outside the selected token budget. A compaction's stored files are replayed at its first-kept entry so later kept messages remain newer; when that ID is outside the branch range, its lists are included before branch entries.
- Pi-generated compaction details contribute file lists; hook-generated details do not. If no branch message fits, the result still carries file lists and formats them in the summary.
- Output uses a 4096-token cap limited by the model's positive `maxTokens`; a `length` stop returns no partial summary and uses the shared frozen failure reason. Requests forward `sessionId`.
- Native behavioral tests cover all listed changed branches. Frozen differentials from `0647c9ba0` cover compaction details with present/missing `firstKeptEntryId` and no-content file-list results. Focused commands and outcomes are in `/tmp/pi-rust-repin2/session-compact/ledger.md`.

Bug hunt 2026-11-29: branch summarization sends one request (frozen `completeSimple`/`streamFn` without `retryTransientSummarization`). Proof: `returns_a_transient_provider_error_without_retrying`.
