# Agent session compaction summaries

This spec covers the frozen `packages/coding-agent/src/core/agent-session-compaction-summary.ts` contract at pin `258073c32`: editing stored summaries, cancelling and materializing provider-native checkpoints. See the [traceability map](../porting/traceability/agent-session-compaction-summary.md) for Rust call paths and proof.

## What it must do

- [x] Persist an edited compaction summary and rebuild the active message context from the session branch. A failed write must leave the active messages unchanged.
- [x] Discard and abort background compaction prepared from the old summary before the updated context is installed.
- [x] For materialization, reject missing entries, non-compaction entries, missing checkpoints, and provider/API mismatches before a provider request.
- [x] Materialize a matching provider-native checkpoint to plaintext without changing the stored compaction entry. Ask for constraints with their source: the words of the user or an instruction file. Forward the active session ID, and reject token-cap-truncated output instead of returning partial text.
- [x] Abort an active materialization through its request signal, return the aborted result, and clear the busy state. After an authentication failure, a later request must reach authentication again instead of reporting that materialization is already running.

## How it works

- [Traceability](../porting/traceability/agent-session-compaction-summary.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — validates, materializes, aborts, and updates compaction summaries.
- `crates/pi-coding-agent-tools/src/core/compaction.rs` — builds provider-native materialization requests and maps provider outcomes.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — persists summary edits and rebuilds session context.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — connects summary editing and Escape cancellation to the session API.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs` — active-context refresh, persistence failure, and stale background-cache cancellation.
- `crates/pi-coding-agent/tests/agent_session.rs` — entry/model validation, unchanged stored entries, provider-request cancellation, busy-state cleanup, and retry after authentication failure.
- `crates/pi-coding-agent/tests/suite_session_1.rs` — provider-native generation, abort outcomes, and frozen request/outcome differential.
- `crates/pi-coding-agent/tests/compaction_generation.rs` — exact session-ID forwarding and token-cap rejection for materialization.

## Known gaps (current cycle)

None identified for this module. The containing extension test target still has separate unresolved compaction/event failures; the lane trace records them without treating the target as green.

## Out of scope

Interactive tree-selector layout and editor key handling are covered by the interactive-mode specs.
