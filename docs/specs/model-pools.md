# Model pools

Model pools expose an ordered set of configured provider models as one selectable model. They are configured through `models.json` and implemented with the model registry and SDK stream path. See [pool traceability](../porting/traceability/model-pool.md).

## What it must do

### Configuration and model identity
- [x] Resolve pool member references by provider and model ID, then expose a named synthetic model.
- [x] Select the first exact provider/ID match before rejecting nested pools (`provider == "pool"` or `api == "pool"`). Do not skip a rejected match to use a later duplicate.
- [x] Expose the configured name and provider/API identity, and derive the context-window and output-token limits from the smallest member limits.
- [x] Intersect the members' input modalities, reasoning support, and thinking levels; copy the first member's cost rates.
- [x] Treat a pool as authenticated when at least one member has configured auth; attribute a member response to its pool. AgentSession must also accept that response for idle eligibility and context-overflow recovery, and use the member's API/model when it calculates the idle deadline.

### Streaming and authentication
- [x] Preserve each member's [thinking block rates](agent-session-thinking-events.md) on live updates and final messages. Never measure pool queue or drain time (`pool_preserves_member_thinking_rates_when_draining_buffered_events`).
- [x] After forwarding the first output, pause member reads when the pool reader falls behind. Resume in order without dropping partial events or changing the final result (`pool_stream_does_not_drain_upstream_while_reader_is_stalled`, 2026-12-12).
- [x] Let callers get the final result without reading intermediate events.
- [x] When no member has credentials, reject the run with `No API key found for any member of pool <name> (<member providers>).` followed by the usual login help. A credential stored for the synthetic `pool` provider, API key or OAuth, does not count (`pool_without_member_credentials_names_its_members`). Supervisor answer to an ask_questions request, 2026-12-07.
- [x] Resolve each attempted member's credentials through the registry and stream through the normal SDK path. Member credentials must not be replaced by credentials attached to the synthetic pool.
- [x] If a member returns a quota error before visible output, try the next eligible member in configured order.
- [x] Rotate on rate limits and over-cap retry delays; retain per-member cooldowns across refresh, expire timed cooldowns, preserve abort identity, forward partial output without retry, report streams without a final event, and return an error when no member is eligible.
- [x] Keep a zero-delay retryable pool error when a rate-limited member's cooldown expires during later member attempts, whether the member was just rate limited or skipped for an earlier cooldown.
- [x] When a pool member reports context overflow, perform one overflow compaction and retry the selected pool once; do not treat the response as an unrelated model or repeat overflow recovery.
- [x] If a member stream fails before its first output event, emit one error for that member and do not try later members.
- [x] When the SDK stream does not set a retry-delay cap, use the configured provider retry max-delay before pool member selection; apply that cap to over-cap classification and cooldowns.

## How it works

- [Pool traceability and current proof](../porting/traceability/model-pool.md).
- [Registry traceability](../porting/traceability/model-registry.md).

## Implementation inventory

- `crates/pi-coding-agent-models/src/core/model_pool.rs` — pool configuration, model metadata, auth, cooldowns, and stream routing.
- `crates/pi-coding-agent-models/src/core/model_registry.rs`, `model_registry/loading.rs` and `model_registry/custom_config.rs` — load pool configuration and expose synthetic models.
- `crates/pi-coding-agent-models/src/core/model_registry/schema.rs` — validate the pool configuration shape.
- `crates/pi-coding-agent-core/src/core/sdk.rs` — route member streams through per-model SDK behavior.
- `crates/pi-ai/src/types/model_properties.rs` — retain registry ownership metadata for synthetic models.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/model_registry.rs` — pool config, metadata, auth, cooldown, abort, and stream-failure behavior.
- `crates/pi-coding-agent/tests/agent_session.rs` — idle eligibility and member-specific cache deadline.
- `crates/pi-coding-agent/tests/agent_session_compaction_extensions.rs` — one pool-member overflow compaction and retry.
- `crates/pi-coding-agent/tests/sdk.rs` — per-member SDK request path and options.

## Known gaps (current cycle)

None tracked.

## Out of scope

Live provider requests. Tests use registered fixture providers and local model/auth data.
