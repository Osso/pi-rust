# Idle compaction

Preserve frozen `core/idle-compaction.ts` and AgentSession's idle prompt-cache compaction lifecycle. [Traceability](../porting/traceability/idle-compaction.md) maps source and proof.

## What it must do

- [x] Compute due time at 90% of the cache lifetime: model names that start with `claude-` use 60 minutes; otherwise, `openai-codex-responses` uses 12 hours; all other cases use 5 minutes. Require at least 100,000 context tokens. Use `totalTokens` when it is truthy; otherwise sum input, output, cache-read, and cache-write tokens.
- [x] Preserve numeric timestamps. The current TTL selection uses explicit string conditions and a default; it does not use a plain-object TTL map.
- [x] Schedule after dispatch finalization; compact once at the due time with reason `idle`, without retrying the turn.
- [x] Recheck settings, latest-message reference, model, queues, disposal and manual-compaction boundary before execution. Equal-valued replacement does not retain the scheduled reference.
- [x] Schedule restored contexts at session-start/reload and skip observers/errors; aborted messages remain eligible, matching the source's error-only exclusion.
- [x] Treat responses from configured pool members as messages from the active pool model for idle scheduling, while calculating the deadline from the member response's own model/API metadata.
- [x] Defer across busy tools and replace the deadline from the latest request timestamp.
- [x] Re-arm idle compaction for a persisted session after a new process resumes it.

## How it works

- [Identity and scheduler traceability](../porting/traceability/idle-compaction.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/idle_compaction.rs`: pure deadline calculation.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: target selection, owned timer, lock/rechecks and auto compaction.
- `crates/pi-agent-core/src/agent/agent.rs`: atomic latest-message/reference observation.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: native idle reason tag.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_idle_compaction.rs`: actual-frozen API/model/token/timestamp/total-token cases.
- `crates/pi-coding-agent/tests/agent_session.rs`: ordinary idle lifecycle tests, real compaction/state changes with paused timers and owned cleanup, including `idle_compaction_accepts_response_from_configured_pool_member` and `idle_compaction_restart::persisted_session_rearms_idle_compaction_after_process_restart`.

## Known gaps (current cycle)

- [ ] The independent lane final gate remains open.

## Out of scope

- Real provider caches; tests use faux responses without network calls.
