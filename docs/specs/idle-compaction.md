# Idle compaction

Preserve `core/idle-compaction.ts` and AgentSession's idle prompt-cache compaction lifecycle. [Traceability](../porting/traceability/idle-compaction.md) maps source and proof.

## What it must do

### Timer and expiry

- [x] Schedule after dispatch finalization. At the due time, compact an eligible context once with reason `idle`, without retrying the turn.
- [x] Select only warm contexts, including on session start. If the due time has passed but the cache is still warm, run at the next opportunity. At or after estimated expiry, do not schedule or start idle compaction. Recheck expiry after acquiring the turn lock. Do not catch up after expiry.
- [x] Recheck settings, latest-message reference, model, queues, disposal and manual-compaction boundary before execution. Equal-valued replacement does not retain the scheduled reference. Skip observers and errors; aborted messages remain eligible.
- [x] If the timer fires while a tool keeps the turn busy, skip that attempt. At dispatch finalization, re-arm the timer only if the latest assistant message is eligible.
- [x] Re-arm idle compaction for a persisted session after a new process resumes it, subject to the same expiry check.
- [x] Treat a configured pool-member assistant response as eligible for idle compaction. Select the deadline from that response's API and model, not from the synthetic pool model.

- [x] Add 90% of the cache lifetime to the assistant message timestamp for the due time. Add the full lifetime to the same timestamp for expiry. A positive `cacheWrite1h` or a model name starting with `claude-` selects 60 minutes; otherwise, `openai-codex-responses` uses 12 hours; all other cases use 5 minutes. Require at least 100,000 context tokens. Use `totalTokens` when it is truthy; otherwise sum input, output, cache-read, and cache-write tokens.
- [x] Preserve numeric timestamps, including negative and fractional values.
- Automatic and idle compaction ordering checks borrow entries from the active branch without cloning history payloads. If the assistant message is bound to a saved entry on that branch, use saved branch order even when timestamps disagree. If no saved entry is bound, treat the assistant message as preceding the compaction when its timestamp is less than or equal to the compaction timestamp.

### Dispatch freshness and retries

- [x] Recheck immediately before the provider request that the captured model still matches the active provider/model/API and that the idle target is warm. Cancel stale attempts without a failure cooldown. Keep transient and shorter `Length` retries inside the cache expiry.

### Other opportunities

- [x] Before [worker unload](idle-session-unload.md) or an explicit `stop_session` of a worker that is not in a busy turn, attempt idle compaction while the context is still warm and eligible. Do not wait for the 90% deadline. If the timer already started an idle summary, wait for it to finish, even if the unload deadline or cache expiry passes. A failed attempt does not block the stop. Do not start new work for daemon shutdown or forced termination.
- [x] Before a [scheduled release](idle-session-unload.md), do not start a summary if the wake time is before cache expiry: the next turn can still use the cache. For a later wake, compact while the cache is warm. At the wake time, cancel an idle summary that is still running, so that the wake is not delayed. Do not cancel required or manual compaction.
- [x] Treat the cache as cold after a switch to another provider or model ID. Do not start idle or speculative compaction from the earlier model's response.
- [x] If tool approval does not block an [`ask_questions`](ask-questions.md) call with `blocking: true`, the call can start [background preparation](agent-session-background-compaction.md) before the tool starts, so preparation can run while the call waits. Apply idle eligibility and the shared background generation gates, but do not require the normal background start threshold. A nonblocking question does not use this idle trigger. Do not install the result while the tool call is live. At a safe compaction boundary, including warm stop, reuse a valid ready summary without a second summary request.

The idle timer does not change required compaction (threshold or overflow recovery) or manual compaction. The [background compaction contract](agent-session-background-compaction.md) specifies the separate expiry check for speculative generation.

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
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::cold_context_does_not_start_a_speculative_summary_before_the_next_prompt`: expired cache and model switch.
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::scheduled_wake_skips_or_cancels_the_summary_before_stop`: skip for a warm wake; cancel at a later wake.
- `crates/pi-coding-agent/tests/agent_session/question_compaction.rs`: blocking questions prepare one summary and persist it after the answer without a second request on stop; nonblocking questions do not trigger idle preparation.
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs::warm_idle_compaction_persists_before_unload_and_graceful_stop`: verify persisted summaries on idle unload, including an in-flight timer and explicit stop.
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs::scheduled_release_compacts_only_when_the_cache_expires_before_the_wake`: one summary for a late wake, none for a wake before expiry.

- `crates/pi-coding-agent/tests/own_key_tables.rs` — unknown API uses the five-minute cache lifetime.
- `crates/pi-coding-agent/tests/agent_session_codex_pool_deadline.rs` — Codex pool-member deadline.
- `crates/pi-coding-agent/tests/own_key_tables.rs::idle_compaction_deadlines_preserve_fractional_timestamps_and_token_boundaries`: TTL precedence, 90% delays, threshold and truthy token total, negative and fractional timestamps.

## Known gaps (current cycle)

- [ ] Pi cannot detect before a request that the upstream model behind an alias such as `proxy/opus` changed. CLIProxy gives no upstream ID or route revision before dispatch. After such a change, one proactive summary can start on a cold cache.

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Real provider caches; tests use faux responses without network calls.
