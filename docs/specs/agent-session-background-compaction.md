# Agent-session background compaction

Frozen `packages/coding-agent/src/core/agent-session-background-compaction.ts` starts speculative summaries and manages their cache. The native implementation is in `agent_session.rs`. The [module trace](../porting/traceability/agent-session-background-compaction.md) maps source branches to proof.

## What it must do

### Speculative generation

- [x] During prompt and continuation compaction checks, do not start a speculative summary for expired history. Reuse valid prepared results. Required threshold and overflow compaction still take precedence.
- [x] Start below the foreground threshold only when no background or foreground compaction or retry cooldown blocks it. A blocking question can use [idle eligibility](idle-compaction.md) instead of the normal background start threshold.
- [x] Start background generation only when the latest assistant message matches the current provider/model and is warm; unknown, cold and mismatched contexts skip without a request or failure cooldown. Take the expiry from that message, recheck model and warmth before the provider request, and keep transient and shorter `Length` retries inside that expiry.
- [x] Built-in speculative generation uses the [cached conversation request](idle-compaction.md#summary-request), captured with the branch snapshot. A registered compaction handler still supplies its own result.
- [x] After a tool result crosses the background threshold but stays below the foreground threshold, start generation before the next provider request.
- [x] Let the foreground request continue while a `background_compaction_start` handler is pending; run its synchronous prefix before the next provider request.
- [x] Use `backgroundStartTokens` when set; otherwise use 70% of the context window.
- [x] Generate with built-in compaction or a registered compaction handler. Emit background start before generation and background end after success, failure, abort, or extension cancellation.
- [x] Reuse a ready cache only when its session, model, thinking level, system prompt, extension runner, settings, and branch snapshot still match. A snapshot may be an ancestor of the current branch.
- [x] Abort and await pending generation before clearing its cache. Do not install a stale or cancelled result.
- [x] After a retryable background generation failure, clear the cache and block another background request for 60 seconds. Do not update the shared foreground compaction cooldown. Keep non-retryable failures in the failed state.
- [x] If a `background_compaction_start` handler aborts compaction, skip the compaction hook and provider request but still emit `background_compaction_end`.

## How it works

- [Idle compaction contract](idle-compaction.md)
- [Compaction retry contract](compaction-retry.md)
- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `packages/coding-agent/src/core/agent-session-background-compaction.ts`: frozen background-cache and idle-scheduling logic.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: native cache, generation, retry, installation, and idle-scheduling logic.
- `crates/pi-coding-agent-core/src/core/compaction_retry.rs`: shared rate-limit cooldown state.

## Tests asserting this spec

- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs`: retryable failure, local cooldown, foreground cooldown isolation, and the frozen overflow request sequence.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: lifecycle events, cancellation, disabled local generation, configured start-token threshold, stale-summary rejection, cache installation, extension results, start-handler abort, and one pool-member overflow compaction/retry.
- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs`: proactive expiry/retry, cold-skip, tool-turn and switched-model background gates.
- `crates/pi-coding-agent/tests/agent_session.rs`: large tool-result start timing and idle-compaction scheduling/rechecks.

## Known gaps (current cycle)

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Idle deadline calculation and its full lifecycle remain specified in [Idle compaction](idle-compaction.md).
- Provider error classification and rate-limit hint parsing remain specified in [Compaction retry cooldown](compaction-retry.md).
