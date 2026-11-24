# Model pools

Model pools expose an ordered set of configured provider models as one selectable model. They are configured through `models.json` and implemented with the model registry and SDK stream path. See [pool traceability](../porting/traceability/model-pool.md).

## What it must do

### Configuration and model identity
- [x] Resolve pool member references by provider and model ID, then expose a named synthetic model.
- [x] Expose the configured name and provider/API identity, and derive the context-window and output-token limits from the smallest member limits.
- [ ] Intersect the members' input modalities, reasoning support, and thinking levels; copy the first member's cost rates.
- [x] Treat a pool as authenticated when at least one member has configured auth; attribute a member response to its pool.

### Streaming and authentication
- [x] Resolve each attempted member's credentials through the registry and stream through the normal SDK path. Member credentials must not be replaced by credentials attached to the synthetic pool.
- [x] If a member returns a quota error before visible output, try the next eligible member in configured order.
- [ ] Verify rate-limit and retry-delay rotation, member cooldowns, aborts, partial-output handling, missing final events, and the all-members-unavailable result.

## How it works

- [Pool traceability and current proof](../porting/traceability/model-pool.md).
- [Registry traceability](../porting/traceability/model-registry.md).

## Implementation inventory

- `crates/pi-coding-agent-models/src/core/model_pool.rs` — pool configuration, model metadata, auth, cooldowns, and stream routing.
- `crates/pi-coding-agent-models/src/core/model_registry.rs` — load pool configuration and expose synthetic models.
- `crates/pi-coding-agent-models/src/core/model_registry/schema.rs` — validate the pool configuration shape.
- `crates/pi-coding-agent-core/src/core/sdk.rs` — route member streams through per-model SDK behavior.
- `crates/pi-ai/src/types/model_properties.rs` — retain registry ownership metadata for synthetic models.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/model_registry.rs`
- `crates/pi-coding-agent/tests/sdk.rs`

## Known gaps (current cycle)

- [ ] Add behavioral tests for the remaining streaming and cooldown cases listed above.
- [ ] Verify malformed, empty, and unresolved pool configurations against the pinned registry behavior.

## Out of scope

Live provider requests. Tests use registered fixture providers and local model/auth data.
