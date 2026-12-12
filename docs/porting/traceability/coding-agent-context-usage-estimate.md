# Coding-agent context usage estimate traceability

Pinned source: `packages/coding-agent/src/core/context-usage-estimate.ts` at `258073c32`. The file was added in source commit `4fb0547a0e91c6f5a29bce1e473369ef4e142498`, after baseline `4f9e6f8a4`; there is no earlier file version to compare.

## Behavior mapping

| Source behavior | Rust mapping | Evidence |
| --- | --- | --- |
| Find the latest compaction entry, then inspect only later branch entries for fresh usage. | `allows_provider_usage` in `agent_session/message_helpers.rs` collects message references from the leaf to the latest compaction. Only a compacted branch needs to check these entries for assistant usage. The live session borrows branch entries and releases the session lock before `Agent::read_messages`. The child footer supplies a slice. | VERIFIED: `context_usage_ignores_preceding_compaction_and_failed_post_compaction_replies` places a valid usage record between two compactions and proves it does not anchor the rebuilt context; `viewed_child_footer_ignores_pre_compaction_usage_until_a_new_reply` covers the selected child footer. |
| Fresh usage requires an assistant message, a stop reason other than `aborted` or `error`, and positive calculated context tokens. | The branch-entry scan filters for `AgentMessage::Assistant`, excludes both stop reasons, and checks `calculate_context_tokens(...) > 0`. | VERIFIED: the same session test places positive-usage aborted and error replies after the latest compaction and proves both are ignored; `differential_last_assistant_usage_skips_errors_aborts_and_zero_usage` checks the shared helper against the pinned source. |
| Without fresh post-compaction usage, estimate every current message. | `estimate_messages_tokens` sums `estimate_tokens` over the current message slice. | VERIFIED: `context_usage_after_compaction_estimates_messages_until_fresh_usage` compares the result to the concrete per-message sum. |
| With fresh post-compaction usage, use the regular context estimate. | `estimate_context_tokens` provides the normal usage-anchor-plus-trailing-message estimate. | VERIFIED: `context_usage_uses_post_compaction_usage_and_skips_zero_usage_tail` checks a valid post-compaction anchor and a later zero-usage message. |
| `calculateContextTokens`, `estimateContextTokens`, and `estimateTokens` semantics are shared with the coding-agent compaction module. | Rust calls the existing `pi_agent_core::harness::compaction` helpers. | VERIFIED: `differential_token_calculation_and_estimation` compares the Rust helpers with the pinned TypeScript oracle. See [coding-agent compaction](coding-agent-compaction.md). |

## Boundary

VERIFIED: the new TypeScript module selects a token-estimation strategy; it does not define the per-message token heuristic or compaction operation. Those helpers remain in the separate compaction module and have their own traceability record.

VERIFIED: `estimate_branch_context_tokens` owns the shared branch-entry rule. `AgentSession::get_context_usage` and the interactive child footer use it, so live sessions and transcript-only child views do not duplicate compaction handling.

## Proof

- VERIFIED: `cargo test -p pi-coding-agent --test agent_session context_usage_` passed 3 tests, including the latest-compaction, aborted, and error-reply case; log: `/tmp/pi-rust-repin2/session-rt5/context-usage-agent-session.log`.
- VERIFIED: `cargo test -p pi-coding-agent --test suite_session_1 differential_compaction::differential_last_assistant_usage_skips_errors_aborts_and_zero_usage` passed; log: `/tmp/pi-rust-repin2/session-rt5/context-usage-helper-differential.log`.
- VERIFIED: `cargo test -p pi-coding-agent --test suite_session_1 differential_compaction::differential_token_calculation_and_estimation` passed; log: `/tmp/pi-rust-repin2/session-rt5/context-usage-helper-estimation-differential.log`.
- VERIFIED: the row-specific Rust behavior and its shared helper semantics pass their focused tests. The full assigned lane remains open.
