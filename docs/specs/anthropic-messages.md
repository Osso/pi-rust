# Anthropic Messages

The Anthropic Messages adapter converts shared chat messages to Anthropic requests and streams provider events into assistant-message events. Implementation details are in [traceability](../porting/traceability/anthropic-messages.md) and the shared [message transform contract](transform-messages.md).

## What it must do

### Streaming and errors
- [x] Report an event reader error once. Later reads return `Ok(None)`, even if the reader buffered another event before the error.
- [x] Keep message-start usage when a `message_delta` event omits usage.
- [x] If reading an HTTP error body fails, discard partial bytes and use the read failure as error text. Preserve raw string rejections and serialize object rejections as JSON before applying Anthropic's status error formatting.
- [x] Report the provider error text for the `sensitive` stop reason.
- [x] Expose retry delay from a `Retry-After` response header in milliseconds, and parse a supported retry-delay phrase from the error text when the header is absent.
- [x] For a structured Anthropic proxy HTTP 429 `rate_limit_error` that reports a model-wide credential cooldown with a retry delay above the configured positive cap, stop the request without retrying, sleeping for that delay, or falling back. Prefer retry headers to the aggregate reset duration. Retain the full delay in `AssistantMessage.retry_after_ms`, keep rate-limit classification, and display the model and UTC reset time without the per-credential list. Leave the default cap and all other retry paths unchanged.

## How it works
- [Anthropic Messages traceability](../porting/traceability/anthropic-messages.md)
- [Shared tool-result image transformation](transform-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/anthropic_messages.rs` — request conversion, stream event handling, and provider error mapping.
- `crates/pi-ai/src/api/transform_messages.rs` — shared errored-tool image relocation.
- `crates/pi-ai/tests/anthropic_messages.rs` — native request, usage, stop-reason, and retry behavior tests.

## Tests asserting this spec
- `crates/pi-ai/tests/anthropic_messages.rs`
- `crates/pi-ai/src/api/openai_sdk.rs` — tests for Anthropic error-body read rejection and raw string/object formatting.

## Known gaps (current cycle)
- [ ] Preserve a root JSON Schema `$schema` key in tool input schemas — no automated test since the TS oracle removal.
- [ ] Move images out of errored tool results and place their caption and image blocks after the grouped tool results — no automated test since the TS oracle removal.
- [ ] At a blank line, an empty SSE event name with no `data:` lines does not dispatch. Keep the raw lines so they can appear in a later event’s parse error. A `data:` line with an empty value counts as one line: dispatch the SSE frame and clear its raw context — no automated test since the TS oracle removal.
- [ ] Remove one leading UTF-8 byte order mark from a completed HTTP error body before parsing JSON or reporting plain text. Preserve byte order marks inside the error message — no automated test since the TS oracle removal.
- SDK injection and runtime-specific cancellation/body boundaries remain recorded in [traceability](../porting/traceability/anthropic-messages.md).

## Out of scope
- Injected SDK clients, SDK runtime cancellation objects, and missing-response-body representation; these are existing native runtime boundaries.
- Live provider requests.
