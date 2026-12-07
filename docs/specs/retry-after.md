# AI retry-after parsing

This feature reads a provider-requested retry delay from headers or error text. Frozen source: `packages/ai/src/utils/retry-after.ts` at the [common pin](../porting/source-lock.json). [Traceability](../porting/traceability/retry-after.md) maps each export to Rust and tests.

## What it must do

- [x] Prefer `retry-after-ms`, then numeric `retry-after` seconds, then an HTTP date. Ignore blank or invalid values. Clamp negative delays and past dates to zero.
- [x] Parse `try again in`, `retry in`, and `reset after` durations with optional hour, minute, and second components. Parse Google `retryDelay` JSON seconds. Round valid results to whole milliseconds; return no delay when no supported duration exists.
- [x] For an SDK error, use a valid retry header first, then parse its message text.
- [x] Export the helper functions and the 60,000 ms default cap through the AI compatibility entrypoint.
- [ ] Keep the parsed delay on failed OpenAI Responses `AssistantMessage.retryAfterMs` values,
  from response headers or a provider-stated error message. No native provider-level test was
  found that asserts this field for either source.
- [x] Add the delay field to OpenAI Completions and Codex failures.
- [ ] Prefer the Codex failure-response delay when error text also provides a delay. No native
  test asserts this precedence when both values are present.

## How it works

- [Retry-after traceability](../porting/traceability/retry-after.md)
- [Retry classification contract](retry.md)

## Implementation inventory

- `crates/pi-ai/src/utils/retry_after.rs` — header and provider-text parsing.
- `crates/pi-ai/src/compat/mod.rs` — compatibility-entrypoint exports.
- `crates/pi-ai/src/utils/provider_retry.rs` — shared header representation and default-delay constant.

## Tests asserting this spec

- `crates/pi-ai/tests/retry_after.rs` — native parser behavior, new duration forms, rounding, and bounded HTTP-date check.
- `crates/pi-ai/tests/compat.rs` — retry-after exports and built-in override behavior.
- `crates/pi-ai/tests/openai_responses.rs` — frozen header and streamed-error text propagation.
- `crates/pi-ai/tests/types.rs` — assistant-message retry-delay round-trip and omission.
- `crates/pi-ai/tests/openai_completions.rs`, `crates/pi-ai/tests/openai_codex_responses.rs` — Completions and Codex failure delays.

## Known gaps (current cycle)

See the OpenAI Responses requirement above. The historical comparison in the test list is
not current proof. The assistant-message round-trip test does not check provider propagation.

OpenAI Completions and Codex failure tests assert the delay on the returned assistant message:

- `crates/pi-ai/tests/openai_completions.rs::http_error_retry_after_header_reaches_the_error_message`
- `crates/pi-ai/tests/openai_completions.rs::http_error_without_retry_header_takes_the_delay_from_the_error_text`
- `crates/pi-ai/tests/openai_codex_responses.rs::preserves_final_sse_http_retry_after_on_assistant_error`
- `crates/pi-ai/tests/openai_codex_responses.rs::parses_retry_delay_from_final_sse_error_message`

## Out of scope

This parser does not schedule retries or choose retry policy. Date parsing uses the existing JavaScript-compatible date helper; OS clock faults and numeric extremes follow the project gap policy.
