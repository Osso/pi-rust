# AI retry-after parsing

This feature reads a provider-requested retry delay from headers or error text. Frozen source: `packages/ai/src/utils/retry-after.ts` at the [common pin](../porting/source-lock.json). [Traceability](../porting/traceability/retry-after.md) maps each export to Rust and tests.

## What it must do

- [x] Prefer `retry-after-ms`, then numeric `retry-after` seconds, then an HTTP date. Ignore blank or invalid values. Clamp negative delays and past dates to zero.
- [x] Parse `try again in`, `retry in`, and `reset after` durations with optional hour, minute, and second components. Parse Google `retryDelay` JSON seconds. Round valid results to whole milliseconds; return no delay when no supported duration exists.
- [x] For an SDK error, use a valid retry header first, then parse its message text.
- [x] Export the helper functions and the 60,000 ms default cap through the AI compatibility entrypoint.
- [x] Keep the parsed delay on failed OpenAI Responses `AssistantMessage.retryAfterMs` values, from response headers or a provider-stated error message.
- [x] Add the same field to OpenAI Completions and Codex failures where the frozen source does so (Codex also prefers its failure-response delay first).

## How it works

- [Retry-after traceability](../porting/traceability/retry-after.md)
- [Retry classification contract](retry.md)

## Implementation inventory

- `crates/pi-ai/src/utils/retry_after.rs` — header and provider-text parsing.
- `crates/pi-ai/src/compat/mod.rs` — compatibility-entrypoint exports.
- `crates/pi-ai/src/utils/provider_retry.rs` — shared header representation and default-delay constant.

## Tests asserting this spec

- `crates/pi-ai/tests/retry_after.rs` — native parser behavior, new duration forms, rounding, and bounded HTTP-date check.
- `crates/pi-ai/tests/differential_retry_after.rs` — current-pin comparison for deterministic headers and text.
- `crates/pi-ai/tests/compat.rs` — retry-after exports and built-in override behavior.
- `crates/pi-ai/tests/differential_openai_responses.rs` — frozen header and streamed-error text propagation.
- `crates/pi-ai/tests/types.rs` — assistant-message retry-delay round-trip and omission.
- `crates/pi-ai/tests/openai_completions.rs`, `crates/pi-ai/tests/openai_codex_responses.rs`, `crates/pi-ai/tests/differential_openai_codex_responses.rs` — Completions and Codex failure delays.

## Known gaps (current cycle)

None. OpenAI Completions and Codex store the parsed delay as frozen does: [OpenAI Responses](openai-responses.md), `openai_completions::http_error_retry_after_header_reaches_the_error_message` / `…takes_the_delay_from_the_error_text`, `openai_codex_responses.rs` header/text cases and `differential_openai_codex_responses.rs` retry-delay comparison.

## Out of scope

This parser does not schedule retries or choose retry policy. Date parsing uses the existing JavaScript-compatible date helper; OS clock faults and numeric extremes follow the project gap policy.
