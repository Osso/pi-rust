# Traceability: `packages/coding-agent/src/core/compaction/utils.ts`

Frozen source: pin `4d836f6c5657731e17a785587a5e31c35072e7e0`; 232 lines. Baseline: `4f9e6f8a4`. The coverage row records 14 changed lines.

Rust mapping: `crates/pi-coding-agent-tools/src/core/compaction/utils.rs`, shared summary serialization in `crates/pi-agent-core/src/harness/compaction/utils.rs`, and compaction/branch-summary callers in `crates/pi-coding-agent-tools/src/core/compaction.rs`.

## Changed behavior map

| Frozen behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Track paths by last use; `write` and `edit` share `modified`. | `FileOperations`, `touch_path`, `extract_file_ops_from_message` use insertion-ordered sets. | `differential_serialize_conversation_and_file_lists` checks repeated reads, repeated writes, and source order. |
| Carry `readFiles` and `modifiedFiles` from built-in summaries, skip hook summaries, and apply `String` to stored values. | `add_summary_file_ops` runs for prior compactions and branch summaries. | `differential_summary_file_details_skip_hooks_and_stringify_paths`; `differential_prepare_branch_entries`. |
| Keep at most 100 recent paths per output list; modified paths are not also read-only. | `compute_file_lists` and `retain_recent_paths`. | `compaction::carries_branch_summary_files_into_compaction_and_keeps_a_newer_read_under_the_cap`; `compaction::retains_recent_file_operations_carried_from_a_compaction` checks both lists, the cap, and a reread moving to newest. |
| Strip only the trailing `modified-files`, then `read-files`, blocks before reusing a previous summary; earlier matching tags stay in the body. | `strip_file_operations` checks each closing suffix and removes the last matching opening block in UTF-16 text. | `compaction_utils::strips_only_trailing_file_lists_when_the_summary_body_quotes_the_same_tags`; `differential_strip_file_operations`; `compaction_generation::carries_previous_summary_when_split_turn_has_no_history`. |
| Truncate JSON tool arguments at 1,000 UTF-16 units and result text at 2,000, without splitting a surrogate pair. | `truncate_summary_head` is passed to the shared serializer for both argument and result paths. Handoff passes its own truncation policy. | `differential_serialize_conversation_and_file_lists` compares both cut-at-surrogate boundaries with the pinned source. |
| Preserve full-output markers when a tool result was truncated or its path is needed. | The shared serializer checks the result details and appends the path marker only when the truncated text does not already contain it. | `differential_serialize_conversation_and_file_lists`; `compaction_utils::preserves_full_output_paths_for_truncated_tool_results`. |
| Preserve ordinary assistant text and signed public Anthropic narration; omit unsigned/private thinking. | Coding-agent passes `get_assistant_content_text` to the shared serializer; agent-core keeps its text-only default. | `differential_compaction::differential_serialize_conversation_and_file_lists` compares a single assistant message containing ordinary text, unsigned thinking and a tool call with frozen output. `compaction_utils::keeps_signed_narration_and_omits_private_thinking` separately checks signed narration. Both pass on the `4d836f6c5` re-pin. |
| Use a distinct failure reason for a `length` stop; otherwise use the provider error message or fallback. | `summarization_failure_reason`, used by compaction and branch-summary generation. | `branch_summarization::rejects_branch_summaries_stopped_at_the_token_cap`; `compaction_generation::reports_summarization_failures_with_provider_detail`. |

## Shared serializer boundary

VERIFIED: the frozen coding-agent helper now uses `sliceHead` for both tool arguments and tool results. Rust uses the same pair-safe `truncate_summary_head` function for those paths. The shared serializer accepts an explicit tool-result truncation policy so the separate handoff example keeps its existing code-unit behavior.

## Earlier re-pin proof

VERIFIED: the Rust helper follows the pinned reverse-order, last-opening logic. A summary that quotes `<read-files>` in its body keeps that text when the real footer is removed; read-only, modified-only, and combined footers are covered by `strips_only_trailing_file_lists_when_the_summary_body_quotes_the_same_tags`.

## Current-pin proof (2026-11-27)

VERIFIED: `docs/porting/source-lock.json` pins the source worktree to `4d836f6c5657731e17a785587a5e31c35072e7e0`. The differential test harness reads that lock and verifies the source HEAD before it starts the TypeScript oracle.

VERIFIED: `cargo test -p pi-coding-agent --test suite_session_1 compaction_utils::` passes 9/9; `compaction::` passes 44/44, including the file-operation and serialization source differentials; `compaction_generation::` passes 25/25, including the source comparison of the exact system prompt and summary request; and `cargo test -p pi-coding-agent --test suite_core_1 branch_summarization::rejects_branch_summaries_stopped_at_the_token_cap -- --exact` passes 1/1. The source differentials cover `formatFileOperations`, file-list order and caps, `serializeConversation`, suffix stripping, and the frozen summary-generation request. Native tests cover full-output markers and signed narration/private-thinking behavior.

VERIFIED: `cargo clippy -p pi-agent-core -p pi-coding-agent-tools -p pi-coding-agent --all-targets -- -D warnings` passes. The all-targets check also compiles the handoff example. Source inventory and formatting checks are recorded in the lane checkpoint.

UNVERIFIED: parent integration-gate status is external to this module row.

See the [feature spec](../../specs/coding-agent-compaction-utils.md) for the required behavior.
