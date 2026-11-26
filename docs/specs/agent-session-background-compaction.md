# Agent-session background compaction

Frozen `packages/coding-agent/src/core/agent-session-background-compaction.ts` starts speculative summaries and manages their cache. The native implementation is in `agent_session.rs`. The [module trace](../porting/traceability/agent-session-background-compaction.md) maps source branches to proof.

## What it must do

### Speculative generation

- [x] Start only when a current-model tool-use result reaches the configured background threshold, remains below foreground compaction, and no background or foreground compaction blocks it.
- [x] After a tool result crosses the background threshold but stays below the foreground threshold, start generation before the next provider request.
- [x] Let the foreground request continue while a `background_compaction_start` handler is pending; run its synchronous prefix before the next provider request.
- [x] Use `backgroundStartTokens` when set; otherwise use 70% of the context window.
- [x] Generate with built-in compaction or a registered compaction handler. Emit background start before generation and background end after success, failure, abort, or extension cancellation.
- [x] Reuse a ready cache only when its session, model, thinking level, system prompt, extension runner, settings, and branch snapshot still match. A snapshot may be an ancestor of the current branch.
- [x] Abort and await pending generation before clearing its cache. Do not install a stale or cancelled result.
- [ ] After a retryable background generation failure, clear the cache and block another background request for 60 seconds. Do not update the shared foreground compaction cooldown. Keep non-retryable failures in the failed state.
- [ ] If a `background_compaction_start` handler aborts compaction, skip the compaction hook and provider request but still emit `background_compaction_end`.

## How it works

- [Idle compaction contract](idle-compaction.md)
- [Compaction retry contract](compaction-retry.md)
- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `packages/coding-agent/src/core/agent-session-background-compaction.ts`: frozen background-cache and idle-scheduling logic.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: native cache, generation, retry, installation, and idle-scheduling logic.
- `crates/pi-coding-agent-core/src/core/compaction_retry.rs`: shared rate-limit cooldown state.

## Tests asserting this spec

- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests.rs`: retryable failure and local cooldown behavior.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: lifecycle events, cancellation, disabled local generation, configured start-token threshold, stale-summary rejection, cache installation, extension results, and one pool-member overflow compaction/retry.
- `crates/pi-coding-agent/tests/agent_session.rs`: large tool-result start timing and idle-compaction scheduling/rechecks.

## Known gaps (current cycle)

- [ ] Port and verify the e731 background abort and foreground-cooldown isolation behavior.
- [ ] Independent lane acceptance remains open; parent owns the integrated acceptance gate.

## Out of scope

- Idle deadline calculation and its full lifecycle remain specified in [Idle compaction](idle-compaction.md).
- Provider error classification and rate-limit hint parsing remain specified in [Compaction retry cooldown](compaction-retry.md).
