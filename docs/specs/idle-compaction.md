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

- [x] Add 90% of the cache lifetime to the assistant message timestamp for the due time. Add the full lifetime to the same timestamp for expiry. A positive `cacheWrite1h` or a model name starting with `claude-` selects 60 minutes; otherwise, `openai-codex-responses` uses 12 hours; all other cases use 5 minutes. An answer that only read the cache renewed it but does not report its lifetime: take the lifetime from the newest message of the same provider and model that wrote the cache. Background compaction uses the same expiry. Require at least 100,000 context tokens. Use `totalTokens` when it is truthy; otherwise sum input, output, cache-read, and cache-write tokens.
- [x] Preserve numeric timestamps, including negative and fractional values.
- Automatic and idle compaction ordering checks borrow entries from the active branch without cloning history payloads. If the assistant message is bound to a saved entry on that branch, use saved branch order even when timestamps disagree. If no saved entry is bound, treat the assistant message as preceding the compaction when its timestamp is less than or equal to the compaction timestamp.

### Dispatch freshness and retries

- [x] Recheck immediately before the provider request that the captured model still matches the active provider/model/API and that the idle target is warm. Cancel stale attempts without a failure cooldown. Keep transient and shorter `Length` retries inside the cache expiry.

### Summary request

- [x] A cache-driven summary (idle, warm stop, blocking question or speculative generation) continues the cached conversation. Build the request with the code that builds a normal turn: same model, system prompt, tools, thinking settings, output limit and messages. Append only one user message with the summary instruction and the continuation rules, so that the provider reads the prefix from its cache.
- [x] The summary instruction says that it is an automatic runtime request, not a user request, and that the work continues. Every summary, cached or standalone, records a user stop or restriction only with the user's words, and drops one from an earlier summary that has no user message behind it.
- [x] Speculative generation can start while the tools of the last reply run. The request then has the placeholder result `No result provided` for each open call. The summary instruction says that such a call is still running and that its result follows the summary, so that the summary does not report it as failed or ask to repeat it.
- [x] Do not set `tool_choice` or remove tools to prevent tool calls: that changes the request that the provider cached. Tell the model not to call tools, never run a tool call from the reply, and reject a reply that stops for a tool call. The session keeps its history when a summary fails.
- [x] Threshold (without a prepared summary), overflow and manual compaction keep the standalone text request. An overflowed context may not fit another request, and these run whether or not the cache is warm.
- [x] Skip cache-driven compaction for Claude Bridge. It writes every summary in an isolated process that cannot read the conversation's cache. Its threshold, overflow and manual compaction are unchanged.
- [x] Start a cache-driven summary only if its system prompt, ordered [model-facing tool declarations](coding-agent-system-prompt.md#request-prefix-pinning), and thinking level match those of the last reply's request. Each reply saves a hash of them as `requestPrefixHash`, which is never sent to a provider. A mismatch, or a reply saved without a hash, starts no cache-driven summary. If the prefix does not match on restart, check again with the [recorded prompt addition](coding-agent-system-prompt.md#prompt-additions) appended to the base prompt.

Measured on 2026-12-21 through CLIProxy, one early compaction per method on copies of the same session:

| Model, context | Cached conversation | Previous text request |
|---|---|---|
| `opus`, 106k, mostly user text | 105,066 cache read, 1,081 cache write | 29,701 cache write (1 h), 2 requests |
| `opus`, 200k, mostly tool results | 198,651 cache read, 1,467 cache write | 30,245 cache write (1 h), 2 requests |
| `astra`, 104k | 103,375 of 103,950 cached | 0 of 100,375 cached |
| `deepseek-flash`, 117k | 116,224 of 117,029 cached | 0 of 111,547 cached |
| `gemini-4-neon`, 132k | 128,885 of 131,585 cached | no cached tokens reported for 126,147, 2 requests |

Repeated on 2026-12-22 with the request prefix check (`f1d8c748d`), after a restart of the session: `opus`, 118k, 117,658 cache read, 1,078 cache write, 4 input and 865 output tokens in 1 request.

The previous request was smaller than the context because it leaves out the recent messages that stay and cuts each tool result to 2,000 characters.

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
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::idle_compaction_keeps_the_hour_lifetime_after_an_answer_that_only_read_the_cache`: no summary at 53 minutes, one at 55 minutes.
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::cold_context_does_not_start_a_speculative_summary_before_the_next_prompt`: expired cache and model switch.
- `crates/pi-coding-agent/tests/agent_session/part_10.rs::scheduled_wake_skips_or_cancels_the_summary_before_stop`: skip for a warm wake; cancel at a later wake.
- `crates/pi-coding-agent/tests/agent_session/question_compaction.rs`: blocking questions prepare one summary and persist it after the answer without a second request on stop; nonblocking questions do not trigger idle preparation.
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs::warm_idle_compaction_persists_before_unload_and_graceful_stop`: verify persisted summaries on idle unload, including an in-flight timer and explicit stop.
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs::scheduled_release_compacts_only_when_the_cache_expires_before_the_wake`: one summary for a late wake, none for a wake before expiry. Both daemon tests restore a session whose request prefix was saved by a turn in an earlier daemon.

- `crates/pi-coding-agent/tests/own_key_tables.rs` — unknown API uses the five-minute cache lifetime.
- `crates/pi-coding-agent/tests/agent_session_codex_pool_deadline.rs` — Codex pool-member deadline.
- `crates/pi-coding-agent/tests/own_key_tables.rs::idle_compaction_deadlines_preserve_fractional_timestamps_and_token_boundaries`: TTL precedence, 90% delays, threshold and truthy token total, negative and fractional timestamps.

- `crates/pi-coding-agent-core/src/core/agent_session/compaction_retry_tests/cached_summary.rs`: the summary request extends the last turn's request without changing its prefix or options; Claude Bridge or a changed request prefix starts no cache-driven summary; a summary runs no tool and adds only its compaction entry, and a rejected one adds nothing.
- `crates/pi-coding-agent/tests/compaction_generation/part_1.rs`: a cached summary keeps its shorter retry inside the cache window and rejects a reply that calls a tool.

## Known gaps (current cycle)

- [ ] `glm-5.3` was not measured: its monthly provider limit was used up on 2026-12-21.

- [ ] Pi cannot detect before a request that the upstream model behind an alias such as `proxy/opus` changed. CLIProxy gives no upstream ID or route revision before dispatch. After such a change, one proactive summary can start on a cold cache.

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Real provider caches in automated tests; they use faux responses without network calls.
