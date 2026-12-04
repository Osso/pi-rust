# OpenAI Responses adapters

The OpenAI Responses and Azure OpenAI Responses adapters build streaming Responses API requests and return assistant messages. Frozen sources are `packages/ai/src/api/openai-responses.ts`, `packages/ai/src/api/azure-openai-responses.ts`, `packages/ai/src/api/openai-responses-shared.ts`, `packages/ai/src/api/openai-responses-unfinished-call.ts`, `packages/ai/src/api/openai-responses-reasoning-backfill.ts`, and `packages/ai/src/api/openai-responses-usage.ts` at the [source lock](../porting/source-lock.json).

## What it must do

- [x] Set `max_output_tokens` to at least 16 when `maxTokens` is truthy, for both OpenAI and Azure.
- [x] Forward a configured `compat.openRouterRouting` value as the Responses request's `provider` field.
- [x] Truncate replayed tool-call IDs to64 UTF-16 units with a hash suffix so distinct IDs remain distinct and paired with their results.
- [x] Finalize a function call only when its output item is not incomplete. Parse final arguments as a complete JSON object, record malformed text in `argumentsError`, and remove the streaming scratch field.
- [x] Clear a streamed image preview when an image-generation item or terminal response output reports failure.
- [x] For every `response.incomplete`, finalize response metadata and set `length` before checking the reason; return an error for reasons other than `max_output_tokens`, even when status is absent.
- [x] After a successful terminal event, drop unfinished tool calls only for `length`; otherwise return the frozen unfinished-call error.
- [x] Send `session-id` and `x-client-request-id` for nonempty cache-affinity session IDs, unless compat disables `session-id`.
- [x] End SSE iteration without yielding a partial frame when the transport rejects with an `AbortError` object or an object whose message contains `FetchRequestCanceledException`, even without a caller abort signal. A bare string with that marker is not an abort.
- [x] Defer the blank line from the second CR in a `\r\r` SSE frame terminator until another framed segment or clean EOF resolves it. Do not yield that pending frame on body-read rejection. A `\n\n` frame already yielded stays delivered.
- [x] Report an SSE iterator error once. Later reads on the same iterator return end-of-stream, even if another event is buffered.
- [x] Stop yielding events at `[DONE]`, but keep reading the HTTP body until EOF. Ignore later event payloads; do not report success if a subsequent body read fails with a non-abort error.
- [x] Strip one leading UTF-8 byte order mark from each decoded SSE line before interpreting its field. Preserve byte order marks inside field values.
- [x] If an HTTP error body fails during reading, discard the partial bytes and interpret the read error's message as the response text. Keep the HTTP status and headers.
- [x] Remove one leading UTF-8 byte order mark from completed HTTP error bodies before parsing JSON or reporting plain text. Preserve interior marks.
- [x] Name non-OpenAI providers in HTTP error prefixes; keep `OpenAI API error` for provider `openai`.
- [x] Subtract cached and cache-write tokens from input tokens, and report each in its own usage field.
- [x] Price usage at the `service_tier` value after `onPayload`; a response tier takes precedence.
- [x] Price `fast` as priority: 2.5 for `gpt-5.5` and 2 for other models.
- [x] Replay completed function calls with `status: "completed"`.
- [x] Backfill missing encrypted reasoning from terminal output while preserving an existing value.
- [x] Omit trailing reasoning items that have no following Responses output item.
- [x] Preserve supported `max` and `ultra` reasoning levels in `streamSimple`; omit `off`.
- [x] Store a retry delay on failed OpenAI and Azure OpenAI Responses messages, using response headers before error text. Omit `retryAfterMs` when no delay is present.
- [x] Serialize and deserialize `AssistantMessage.retryAfterMs` without changing its numeric value.

## How it works

- [OpenAI Responses adapter traceability](../porting/traceability/openai-responses.md)
- [Shared Responses conversion and stream traceability](../porting/traceability/openai-responses-shared.md)
- [OpenAI SDK stream traceability](../porting/traceability/openai-sdk.md)
- [Azure OpenAI Responses traceability](../porting/traceability/azure-openai-responses.md)
- [Retry-after parsing](retry-after.md)

## Implementation inventory

- `crates/pi-ai/src/api/openai_responses.rs` — OpenAI Responses request, stream, pricing, and failure handling.
- `crates/pi-ai/src/api/openai_responses_shared.rs` — shared conversion and stream state, including usage mapping, reasoning-signature backfill/replay, and unfinished-call settlement.
- `crates/pi-ai/src/api/azure_openai_responses.rs` — Azure Responses request and simple-stream options.
- `crates/pi-ai/src/types/compat.rs` — Responses compat record.
- `crates/pi-ai/src/types.rs` — assistant retry delay field and serialization.
- `crates/pi-ai/src/api/simple_options.rs` — reasoning-level names.
- `oracle/openai-responses-oracle.ts` — deterministic payload-mutation fixture for frozen differentials.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_openai_responses.rs` — request, error, routing, service-tier (including `fast`), reasoning, retry-delay, and session-header differentials.
- `crates/pi-ai/tests/differential_openai_responses_shared.rs` — frozen conversion and stream behavior, including cache-write usage, reasoning backfill/replay, trailing reasoning, completed tool-call status, and terminal image failure.
- `crates/pi-ai/src/api/openai_sdk.rs` — `sse_defers_cr_tail_until_next_segment_or_clean_eof` is the focused native regression for CR CR at clean EOF and body rejection, with LF LF as the rejection control. The separate pinned SDK runtime probe is in `target/verify-pinned-openai-deferred-cr.log`.
- `crates/pi-ai/tests/openai_responses_shared.rs` — native output-state assertions for malformed arguments, failed images, incomplete responses, and unfinished calls.
- `crates/pi-ai/tests/differential_azure_openai_responses.rs` — Azure token floor, reasoning-level, and retry-delay differentials (scenarios 12–13).
- `crates/pi-ai/tests/types.rs` — `AssistantMessage.retryAfterMs` round-trip and omission.

## Known gaps (current cycle)

- OpenAI Completions and Codex retry-delay fields are tracked separately in [retry-after parsing](retry-after.md).

## Out of scope

This contract does not choose a retry policy or schedule a retry. Other provider APIs have separate traceability and retry behavior.
