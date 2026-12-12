# Coding-agent context usage estimate

This specification covers `packages/coding-agent/src/core/context-usage-estimate.ts`, added after source baseline `4f9e6f8a4`, and its Rust mapping in `AgentSession::get_context_usage`. The similarly named [`context-usage-estimate` spec](context-usage-estimate.md) covers a separate value type in `packages/agent`.

## What it must do

- [x] After the latest compaction, accept provider usage only from a later assistant message whose stop reason is not `aborted` or `error` and whose calculated context tokens are positive.
- [x] If no qualifying usage follows the latest compaction, return the sum of message estimates. Usage before that compaction does not describe the rebuilt context.
- [x] If qualifying usage follows the latest compaction, use the ordinary context estimate for the messages.
- [x] Ignore zero-usage assistant messages when searching for a valid post-compaction usage anchor.
- [x] Do not copy the full session branch or agent message list to calculate usage.

## How it works

- [Coding-agent context usage traceability](../porting/traceability/coding-agent-context-usage-estimate.md)
- [Coding-agent compaction helpers](../porting/traceability/coding-agent-compaction.md)
- [System behavior notes](../wiki/systems/coding-agent-context-usage-estimate.md)

## Implementation inventory

- `packages/coding-agent/src/core/context-usage-estimate.ts` — chooses between post-compaction usage and message estimates.
- `crates/pi-coding-agent-core/src/core/agent_session/message_helpers.rs` — the session and interactive child footer share the provider usage check and token estimate.
- `crates/pi-coding-agent/tests/agent_session.rs` — checks compaction-aware context usage through concrete session entries.
- `crates/pi-coding-agent/tests/compaction.rs` — native usage and token-estimation tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs::context_usage_after_compaction_estimates_messages_until_fresh_usage`
- `crates/pi-coding-agent/tests/agent_session.rs::context_usage_uses_post_compaction_usage_and_skips_zero_usage_tail`
- `crates/pi-coding-agent/tests/agent_session.rs::context_usage_ignores_preceding_compaction_and_failed_post_compaction_replies`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::viewed_child_footer_ignores_pre_compaction_usage_until_a_new_reply`

## Known gaps (current cycle)

- None identified in the audited module.

## Out of scope

- The per-message token-estimation heuristics and compaction flow, which are covered by the coding-agent compaction module.
- The separate `ContextUsageEstimate` value type documented in `context-usage-estimate.md`.
