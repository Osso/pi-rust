# Agent-session background compaction

Frozen `packages/coding-agent/src/core/agent-session-background-compaction.ts` starts speculative summaries and manages their cache. The native implementation is in `agent_session.rs`. The [module trace](../porting/traceability/agent-session-background-compaction.md) maps source branches to proof.

## What it must do

### Speculative generation

- [ ] Start only when a current-model tool-use result reaches the configured background threshold, remains below foreground compaction, and no background or foreground compaction blocks it.
- [x] Use `backgroundStartTokens` when set; otherwise use 70% of the context window.
- [ ] Generate with built-in compaction or a registered compaction handler. Emit background start before generation and background end after success, failure, abort, or extension cancellation.
- [ ] Reuse a ready cache only when its session, model, thinking level, system prompt, extension runner, settings, and branch snapshot still match. A snapshot may be an ancestor of the current branch.
- [ ] Abort and await pending generation before clearing its cache. Do not install a stale or cancelled result.
- [ ] After a retryable generation failure, clear the cache and block another background request for 60 seconds. Apply the shared compaction cooldown when it lasts longer. Keep non-retryable failures in the failed state.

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
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs`: lifecycle events, cancellation, disabled local generation, configured start-token threshold, cache installation, and extension results.
- `crates/pi-coding-agent/tests/agent_session.rs`: idle-compaction scheduling and rechecks.

## Known gaps (current cycle)

No focused background-compaction behavior test remains pending. Independent lane acceptance remains open.

## Out of scope

- Idle deadline calculation and its full lifecycle remain specified in [Idle compaction](idle-compaction.md).
- Provider error classification and rate-limit hint parsing remain specified in [Compaction retry cooldown](compaction-retry.md).
