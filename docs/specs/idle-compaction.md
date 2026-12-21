# Idle compaction

Preserve `core/idle-compaction.ts` and AgentSession's idle prompt-cache compaction lifecycle. [Traceability](../porting/traceability/idle-compaction.md) maps source and proof.

## What it must do

- [x] Schedule after dispatch finalization; compact once at the due time with reason `idle`, without retrying the turn.
- [x] Recheck settings, latest-message reference, model, queues, disposal and manual-compaction boundary before execution. Equal-valued replacement does not retain the scheduled reference.
- [x] At session start, schedule restored contexts only while the estimated cache is warm. Check expiry again after acquiring the turn lock. Do not catch up after expiry. Skip observers and errors; aborted messages remain eligible.
- [x] Defer across busy tools and replace the deadline from the latest request timestamp.
- [x] Re-arm idle compaction for a persisted session after a new process resumes it.
- [x] Treat a configured pool-member assistant response as eligible for idle compaction. Select the deadline from that response's API and model, not from the synthetic pool model.

- [x] Compute due time at 90% of the cache lifetime: a positive `cacheWrite1h` or a model name starting with `claude-` selects 60 minutes; otherwise, `openai-codex-responses` uses 12 hours; all other cases use 5 minutes. Require at least 100,000 context tokens. Use `totalTokens` when it is truthy; otherwise sum input, output, cache-read, and cache-write tokens.
- [x] Preserve numeric timestamps, including negative and fractional values.
- Automatic and idle compaction ordering checks borrow entries from the active branch without cloning history payloads. If the assistant message is bound to a saved entry on that branch, use saved branch order even when timestamps disagree. If no saved entry is bound, treat the assistant message as preceding the compaction when its timestamp is less than or equal to the compaction timestamp.

## How it works

- [Identity and scheduler traceability](../porting/traceability/idle-compaction.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/idle_compaction.rs`: pure deadline calculation.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: target selection, owned timer, lock/rechecks and auto compaction.
- `crates/pi-agent-core/src/agent/runtime.rs`: atomic latest-message/reference observation.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: native idle reason tag.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs`: scheduler lifecycle, restore/reload, queue/model/disposal/manual-boundary, branch-navigation, process-restart, configured pool-member eligibility, and Codex pool-member TTL tests.

- `crates/pi-coding-agent/tests/own_key_tables.rs` — unknown API uses the five-minute cache lifetime.
- `crates/pi-coding-agent/tests/agent_session_codex_pool_deadline.rs` — Codex pool-member deadline.
- `crates/pi-coding-agent/tests/own_key_tables.rs::idle_compaction_deadlines_preserve_fractional_timestamps_and_token_boundaries`: TTL precedence, 90% delays, threshold and truthy token total, negative and fractional timestamps.

## Known gaps (current cycle)


- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Real provider caches; tests use faux responses without network calls.
