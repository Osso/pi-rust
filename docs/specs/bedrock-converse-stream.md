# Bedrock ConverseStream

The Bedrock ConverseStream adapter converts shared chat messages, credentials, and options into Bedrock requests, then maps the event stream to assistant-message events. Its pinned source is `packages/ai/src/api/bedrock-converse-stream.ts`; implementation details are in [traceability](../porting/traceability/bedrock-converse-stream.md) and the shared [message transform contract](transform-messages.md).

## What it must do

### Authentication and request conversion
- [x] Use a configured API key as bearer authentication without signing the request with AWS credentials.
- [x] For Claude models, move images from errored tool results after the grouped tool results; keep the image inside the error result for non-Claude models.

### Usage and stream errors
- [x] Report one-hour cache-write tokens separately from ordinary cache-write tokens so model cost accounting can apply the one-hour rate.
- [x] Include a non-success `messageStop.stopReason` in the reported provider error text.
- [x] Retry a retryable first-frame exception within the SDK attempt limit, before invoking `onResponse` or emitting `start`. Do not retry an exception received after `start`.
- [x] Use the `:error-message` header for a protocol error received after text. Retain the partial text and do not parse the error frame's payload.

## How it works
- [Bedrock ConverseStream traceability](../porting/traceability/bedrock-converse-stream.md)
- [Shared tool-result image transformation](transform-messages.md)

## Implementation inventory
- `crates/pi-ai/src/api/bedrock_converse_stream.rs` — request conversion, authentication selection, usage accounting, and stream event handling.
- `crates/pi-ai/src/api/transform_messages.rs` — shared errored-tool image relocation.
- `crates/pi-ai/tests/differential_bedrock_converse_stream.rs` — frozen-source request and stream comparisons.
- `crates/pi-ai/tests/bedrock_converse_stream.rs` — native authentication, conversion, usage, and stop-reason tests.

## Tests asserting this spec
- `crates/pi-ai/tests/differential_bedrock_converse_stream.rs`
- `crates/pi-ai/tests/bedrock_converse_stream.rs`

## Known gaps (current cycle)
None for the pinned behavior listed above. AWS default credential-provider chains and callback/I/O ordering remain recorded in [traceability](../porting/traceability/bedrock-converse-stream.md).

## Out of scope
- Full AWS SSO/assume-role providers, browser SDK construction, and general replacement-payload serialization; these remain explicit runtime or SDK gaps.
- Live provider requests; pinned local differentials provide the behavior oracle.
