# Anthropic Messages

The Anthropic Messages adapter converts shared chat messages to Anthropic requests and streams provider events into assistant-message events. Its pinned source is `packages/ai/src/api/anthropic-messages.ts`; implementation details are in [traceability](../porting/traceability/anthropic-messages.md) and the shared [message transform contract](transform-messages.md).

## What it must do

### Request conversion
- [x] Preserve a root JSON Schema `$schema` key in tool input schemas.
- [x] Move images out of errored tool results and place their caption and image blocks after the grouped tool results.

### Streaming and errors
- [x] Keep message-start usage when a `message_delta` event omits usage.
- [x] Report the provider error text for the `sensitive` stop reason.
- [x] Expose retry delay from a `Retry-After` response header in milliseconds, and parse a supported retry-delay phrase from the error text when the header is absent.
- [ ] For a structured Anthropic proxy HTTP 429 that reports a model-wide credential cooldown with a retry delay above the configured cap, stop the request without retrying, sleeping for that delay, or falling back. Retain the full provider retry delay in `AssistantMessage.retry_after_ms` and display a concise reset time without the per-credential list. Leave the default cap and all other retry paths unchanged.

## How it works
- [Anthropic Messages traceability](../porting/traceability/anthropic-messages.md)
- [Shared tool-result image transformation](transform-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/anthropic_messages.rs` — request conversion, stream event handling, and provider error mapping.
- `crates/pi-ai/src/api/transform_messages.rs` — shared errored-tool image relocation.
- `crates/pi-ai/tests/differential_anthropic_messages.rs` — frozen-source request and stream comparisons.
- `crates/pi-ai/tests/anthropic_messages.rs` — native request, usage, stop-reason, and retry behavior tests.

## Tests asserting this spec
- `crates/pi-ai/tests/differential_anthropic_messages.rs`
- `crates/pi-ai/tests/anthropic_messages.rs`

## Known gaps (current cycle)
- [ ] Proof pending for the approved model-wide credential-cooldown 429 behavior above; do not mark it complete until behavior is confirmed.

SDK injection and runtime-specific cancellation/body boundaries remain recorded in [traceability](../porting/traceability/anthropic-messages.md).

## Out of scope
- Injected SDK clients, SDK runtime cancellation objects, and missing-response-body representation; these are existing native runtime boundaries.
- Live provider requests; pinned local differentials provide the behavior oracle.
