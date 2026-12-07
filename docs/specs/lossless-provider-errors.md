# Lossless human provider errors

Human provider error text retains exact JavaScript UTF16 units through the frozen OpenAI SDK, completions, Responses and Codex SSE/WebSocket error chains. Source and bounded proof: [traceability](../porting/traceability/lossless-provider-errors.md).

## What it must do

- [x] Preserve unmatched human error units in `AssistantMessage.error_message`, emitted Error events and JSON persistence.
- [x] Preserve SDK inner error payloads and human `metadata.raw`; structured JSON formatting follows source stringification.
- [x] Keep parser error message data authoritative, including excerpts split across surrogate pairs.
- [x] Preserve callback, retry-event/retry-limit and diagnostic human text; UTF16 retry/overflow classification retains UTF-16 character semantics.

## How it works

- [API, source boundaries and proof matrix](../porting/traceability/lossless-provider-errors.md)

## Implementation inventory

- `crates/pi-ai/src/types.rs`, `types/provider_events.rs`, `request.rs`: assistant/image errors, callbacks and retry events.
- `crates/pi-ai/src/api/{openai_sdk,openai_sdk/errors,openai_completions,openai_responses_shared,openai_responses}.rs`: SDK and Responses error mapping.
- `crates/pi-ai/src/api/openai_codex_responses.rs` and its `error_response.rs`/`retry.rs` modules: native stream, HTTP and parser errors.
- `crates/pi-ai/src/utils/{error_body,provider_retry,retry,overflow,diagnostics}.rs`: formatting, retries and persisted diagnostics.
- Other pi-ai callback/auth/image consumers adapt the shared human-error API without broadening their independent payload contracts.

## Tests asserting this spec

- `crates/pi-ai/tests/lossless_provider_errors.rs`
- `crates/pi-ai/tests/lossless_ingress.rs`
- `crates/pi-ai/tests/{error_body,provider_retry,retry,overflow,diagnostics}.rs`

## Known gaps (current cycle)

- No additional gap identified in the retained native error tests.

## Out of scope

Opaque metadata policy/approval, nonstream image payload ingress, coding-agent consumers, whole-provider parity and broad acceptance gates remain outside this bounded human-error slice.
