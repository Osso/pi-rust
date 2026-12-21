# Idle compaction

Preserve `core/idle-compaction.ts` and AgentSession's idle prompt-cache compaction lifecycle. [Traceability](../porting/traceability/idle-compaction.md) maps source and proof.

## What it must do

### Timer and expiry

- [x] Schedule after dispatch finalization. At the due time, compact an eligible context once with reason `idle`, without retrying the turn.
- [x] Select only warm contexts, including on session start. If the due time has passed but the cache is still warm, run at the next opportunity. At or after estimated expiry, do not schedule or start idle compaction. Recheck expiry after acquiring the turn lock. Do not catch up after expiry.
- [x] Recheck settings, latest-message reference, model, queues, disposal and manual-compaction boundary before execution. Equal-valued replacement does not retain the scheduled reference. Skip observers and errors; aborted messages remain eligible.
- [x] Defer live compaction across busy tools and replace the deadline from the latest request timestamp.
- [x] Re-arm idle compaction for a persisted session after a new process resumes it, subject to the same expiry check.
- [x] Treat a configured pool-member assistant response as eligible for idle compaction. Select the deadline from that response's API and model, not from the synthetic pool model.

- [x] Compute due time at 90% of the cache lifetime: a positive `cacheWrite1h` or a model name starting with `claude-` selects 60 minutes; otherwise, `openai-codex-responses` uses 12 hours; all other cases use 5 minutes. Require at least 100,000 context tokens. Use `totalTokens` when it is truthy; otherwise sum input, output, cache-read, and cache-write tokens.
- [x] Preserve numeric timestamps, including negative and fractional values.
- Automatic and idle compaction ordering checks borrow entries from the active branch without cloning history payloads. If the assistant message is bound to a saved entry on that branch, use saved branch order even when timestamps disagree. If no saved entry is bound, treat the assistant message as preceding the compaction when its timestamp is less than or equal to the compaction timestamp.

### Other opportunities

- [x] Before [worker unload](idle-session-unload.md) or an explicit `stop_session`, attempt idle compaction while the context is still warm and eligible. Do not wait for the 90% deadline. If the timer already started compaction, let it finish. Do not start new work for daemon shutdown or forced termination.
- [x] While a blocking [`ask_questions`](ask-questions.md) call waits for an answer, allow [background preparation](agent-session-background-compaction.md) for a warm, eligible context. Do not use nonblocking questions to trigger preparation. Do not install the result while the tool call is live. Install only at a normal safe compaction boundary if the prepared result is still valid.

The warm-cache and timing rules in this spec apply only to idle compaction. They do not change required compaction (threshold or overflow recovery) or manual compaction.

## How it works

- [Identity and scheduler traceability](../porting/traceability/idle-compaction.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/idle_compaction.rs`: pure deadline calculation.
- `crates/pi-coding-agent-core/src/core/agent_session/auto_compaction.rs`: target selection, owned timer, and execution rechecks under the turn lock.
- `crates/pi-agent-core/src/agent/runtime.rs`: atomic latest-message/reference observation.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: native idle reason tag.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs`: scheduler lifecycle, queue/model/disposal/manual-boundary rechecks, branch navigation, process restart, and configured pool-member eligibility.
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::idle_compaction_arms_restored_context_at_startup_but_not_reload_observer_or_error`: startup schedules an overdue context while warm, but not at or after expiry; reload, observer, and error cases do not arm the timer.
- `crates/pi-coding-agent/tests/agent_session/question_compaction.rs`: blocking questions prepare one summary and persist it after the answer without a second request on stop; nonblocking questions do not trigger idle preparation.
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs::warm_idle_compaction_persists_before_unload_and_graceful_stop`: verify persisted summaries on idle unload, including an in-flight timer, and explicit stop.

- `crates/pi-coding-agent/tests/own_key_tables.rs` — unknown API uses the five-minute cache lifetime.
- `crates/pi-coding-agent/tests/agent_session_codex_pool_deadline.rs` — Codex pool-member deadline.
- `crates/pi-coding-agent/tests/own_key_tables.rs::idle_compaction_deadlines_preserve_fractional_timestamps_and_token_boundaries`: TTL precedence, 90% delays, threshold and truthy token total, negative and fractional timestamps.

## Known gaps (current cycle)


- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Real provider caches; tests use faux responses without network calls.
