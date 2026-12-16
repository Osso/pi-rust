# Agent-session thinking events

Thinking-level selection starts event dispatch synchronously. See the [module trace](../porting/traceability/agent-session.md).

## What it must do

- [x] Start a thinking-level listener inline before the setter returns.
- [x] Retain and execute an asynchronous listener remainder after its first pending await.
- [x] Activating ultra must let the actual effort extension persist proactive mode, restore delegation tools and update status before the setter returns.

### Thinking block rates

- [x] Measure elapsed seconds from each `thinking_start` to its matching `thinking_end` by content index. Use a monotonic clock with sub-millisecond precision, before event delivery.
- [x] For one block, set `tokensPerSecond` to positive `usage.reasoning` divided by that block's seconds and `tokensPerSecondEstimated` to `false`. For several blocks, first divide reasoning tokens in proportion to thinking text length (UTF-16 units) and mark each rate estimated (`true`). Do not use whole-reply duration or output token counts.
- [x] Omit both fields without positive reasoning usage, a completed positive duration, or a measurable split (all lengths zero for several blocks). Include rates in `message_update` snapshots only once usage is available. Recalculate from the final content and usage at `message_end`.
- [x] Preserve both optional fields on assistant thinking content through session JSONL, RPC `get_messages`, and attach snapshots. Read older blocks without them.

## How it works

- [Agent-session trace](../porting/traceability/agent-session.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs`: initial event poll and pending dispatch.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/effort/mod.rs`: unchanged consumer.

## Tests asserting this spec

- `pi-agent-core` `thinking_rates_follow_provider_block_times_and_reasoning_usage` — buffered stream, live and final rates, missing usage.
- `pi-coding-agent` `indexed_worker_restore_scans_compacted_history_once` — JSONL reload into attach `get_messages`.

- `crates/pi-coding-agent/tests/bundled_commands.rs::effort_thinking_level_ultra_reactivates_proactive` — tests the effort listener, but not the setter's timing.
- `crates/pi-coding-agent/tests/agent_session_extension_events.rs::thinking_level_listener_starts_inline_and_resumes_after_pending_await`: inline start and suspended future resumes after explicit release.
- `crates/pi-coding-agent/tests/agent_session_extension_events.rs::ultra_setter_applies_real_effort_extension_before_returning`: real effort extension writes proactive mode entry, restores delegation tool and updates footer status before setter returns.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope

No executor is introduced for unsupported out-of-runtime embeddings. A pending remainder without Tokio is an explicit error, not a silent drop. Independent runtime/microtask interleavings remain under the repository gap policy.
