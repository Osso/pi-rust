# OpenAI Responses adapters

The OpenAI Responses and Azure OpenAI Responses adapters build streaming Responses API requests and return assistant messages. Frozen sources are `packages/ai/src/api/openai-responses.ts` and `packages/ai/src/api/azure-openai-responses.ts` at the [source lock](../porting/source-lock.json).

## What it must do

- [x] Set `max_output_tokens` to at least 16 when `maxTokens` is truthy, for both OpenAI and Azure.
- [x] Forward a configured `compat.openRouterRouting` value as the Responses request's `provider` field.
- [x] Truncate replayed tool-call IDs to64 UTF-16 units with a hash suffix so distinct IDs remain distinct and paired with their results.
- [x] Send `session-id` and `x-client-request-id` for nonempty cache-affinity session IDs, unless compat disables `session-id`.
- [x] Name non-OpenAI providers in HTTP error prefixes; keep `OpenAI API error` for provider `openai`.
- [x] Price usage at the `service_tier` value after `onPayload`; a response tier takes precedence.
- [x] Preserve supported `max` and `ultra` reasoning levels in `streamSimple`; omit `off`.
- [x] Store a retry delay on failed OpenAI Responses messages, using response headers before error text. Omit `retryAfterMs` when no delay is present.
- [x] Serialize and deserialize `AssistantMessage.retryAfterMs` without changing its numeric value.

## How it works

- [OpenAI Responses traceability](../porting/traceability/openai-responses.md)
- [Azure OpenAI Responses traceability](../porting/traceability/azure-openai-responses.md)
- [Retry-after parsing](retry-after.md)

## Implementation inventory

- `crates/pi-ai/src/api/openai_responses.rs` — OpenAI Responses request, stream, pricing, and failure handling.
- `crates/pi-ai/src/api/azure_openai_responses.rs` — Azure Responses request and simple-stream options.
- `crates/pi-ai/src/types/compat.rs` — Responses compat record.
- `crates/pi-ai/src/types.rs` — assistant retry delay field and serialization.
- `crates/pi-ai/src/api/simple_options.rs` — reasoning-level names.
- `oracle/openai-responses-oracle.ts` — deterministic payload-mutation fixture for frozen differentials.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_openai_responses.rs` — request, error, routing, service-tier, reasoning, retry-delay, and session-header differentials.
- `crates/pi-ai/tests/differential_azure_openai_responses.rs` — Azure token floor and reasoning-level differentials.
- `crates/pi-ai/tests/types.rs` — `AssistantMessage.retryAfterMs` round-trip and omission.

## Known gaps (current cycle)

- OpenAI Completions and Codex retry-delay fields are tracked separately in [retry-after parsing](retry-after.md).

## Out of scope

This contract does not choose a retry policy or schedule a retry. Other provider APIs have separate traceability and retry behavior.
