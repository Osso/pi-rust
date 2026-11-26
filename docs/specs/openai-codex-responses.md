# OpenAI Codex Responses

Port `packages/ai/src/api/openai-codex-responses.ts` at the [source lock](../porting/source-lock.json), including the retained approved account-cache delta. [Transport/branch mapping and proof](../porting/traceability/openai-codex-responses.md); [diagnostic mapping and proof](../porting/traceability/openai-codex-diagnostics.md).

## What it must do

- [x] Stream SSE and WebSocket text/reasoning/tool output, usage, errors and stop reasons; preserve immutable per-event partial snapshots under the approved owned-event contract.
- [x] Retain session/account-scoped WebSocket continuation, retry/discard paths, cleanup, request IDs, and source no-SSE-fallback behavior. Prove real idle/age/concurrent-busy lifetimes.
- [ ] Retry a missing cached continuation once on a new WebSocket with full context. Do not emit the failed attempt as an error or duplicate the start event.
- [x] Build the exact frozen request: source-present options only, fixed `tool_choice: "auto"`, null strict tools, Team Responses call IDs and the full SDK service-tier domain including scale/null.
- [x] Emit metadata-only diagnostics for failed attempts. Keep timestamps within the invocation bounds and elapsed values non-negative. Compare non-time fields exactly except for the approved omission of V8 stack text.
- [x] Map the whole-module SSE/WebSocket/helper/error branches to actual-source/runtime proofs or explicit native-runtime boundaries.
- [x] Expose typed provider-attempt diagnostics through `StreamOptions.onDiagnostic` and forward the callback through `streamSimple`.
- [x] Use the shared retry/quota and Retry-After rules. Report `onRetry.attempt` as the next 1-based attempt number, including `2` for the first retry.
- [ ] Clamp nonempty session IDs to 64 code points for `prompt_cache_key`, SSE affinity headers, and WebSocket request/session headers. Keep raw IDs for WebSocket cache identity and debug stats.
- [ ] Treat parsed HTTP errors as API errors, not network failures. Retry network errors by source error class rather than quota-message text.
- [x] Clear the session ID for `cacheRetention: "none"`: omit SSE cache affinity and keep one-shot WebSocket requests outside the reusable session continuation.
- [x] Keep WebSocket failure statistics keyed by the original session ID after cache clearing.
- [x] Key reusable WebSockets by session, account and hosted tools.
- [x] Allow model/caller headers to override default `originator` and `User-Agent`; keep authorization and account headers required.
- [x] Apply the model's default Off reasoning effort and preserve the `undefined` versus `null` distinction.
- [x] Preserve a final HTTP response's retry delay in `AssistantMessage.retryAfterMs`, including zero, and parse the final displayed error text as the source does.
- [x] Price usage with the final request body's service tier.
- [x] Parse SSE CR, CRLF and LF delimiters, and emit a trailing frame at EOF.
- [x] Map supported WebSocket event objects to assistant events and results. Wrong-typed and exotic frame shapes are recorded gaps, not parity requirements.
- [x] Fail a WebSocket attempt after a 10-second unanswered ping and record the frozen liveness details.
- [x] Use a 45-minute connection maximum age.
- [x] Emit one metadata-only error event for each failed SSE/WebSocket attempt, with the actual transport, 1-based attempt, elapsed time and available response metadata. Do not emit an event for pre-request failures or successful attempts.
- [x] Bound upstream error codes and request IDs to the source rules; do not expose response bodies, prompts, generated content, credentials or arbitrary headers.
- [x] Isolate immediate and asynchronous diagnostic callback failures. They must not change the provider result.

Cached continuation eligibility compares serialized request/body-prefix JSON, including property order, exactly as frozen JSON.stringify. Reordered but structurally equal callback payloads must send full context rather than a delta.

JWT payloads follow atob's Latin-1 string then JSON.parse. Truthy account values survive extraction; header coercion/validation occurs after onPayload, preserving source failures and callback ordering without UTF16 projection.

Header construction starts with default `originator` and `User-Agent`, then applies the complete model/caller header record so those defaults can be overridden. Apply additional set/delete operations next, then set required authorization and account headers. Failures occur before HTTP retries, including fields later overwritten; values use HTTP whitespace normalization, ByteString bounds and NUL/CR/LF checks. Preserve separate Set-Cookie entries through SSE and the frozen WebSocket record projection.

`cacheRetention: "none"` removes the caller session ID from request/cache affinity: omit SSE session headers and `prompt_cache_key`, and use a fresh UUID for WebSocket request headers. WebSocket failure statistics still use the originally supplied ID. With other retention values, use the raw nonempty ID for WebSocket cache identity and debug stats, but clamp it to 64 code points for `prompt_cache_key`, SSE affinity headers, and WebSocket session/request headers. Empty IDs omit affinity headers and use a random WebSocket request ID; keep an empty `prompt_cache_key` in the body.

Approved delta (2026-10-24): WebSocket cache identity is `(sessionId, String(accountId))`. A different account adds a separate entry without replacing the first account's socket/continuation. Session cleanup closes every account entry for that session; age/idle eviction remains per entry and debug stats remain per session. The Codex oracle exclusively selects the hash-locked [delta](../porting/delta-lock.json), based directly on the common pin; frozen bytes remain untouched.

Port terminal statuses literally: a terminal completed/done/incomplete event with failed/cancelled status produces `done` with reason/error and stopReason/error, without an invented errorMessage. Preserve `responseId` from terminal payloads. Caller abort still produces the error event, never done/aborted.

Direct `streamSimple` setup throws are native Result errors. Only the lazy adapter converts setup failures into the frozen lazy error stream. Keep `onPayload` values lossless for the realistic body/input operations used by the source. Nested uninspected input items remain opaque serialization data. Wrong-typed or exotic payloads and their error/side-effect details are approved gaps. Debug fields retain actual assignments. Streaming SSE uses ECMAScript trim and a streaming TextDecoder; WS binary data uses a new TextDecoder per message.

## How it works

- [Current implementation and proof mapping](../porting/traceability/openai-codex-responses.md).

## Implementation inventory

- `crates/pi-ai/src/api/openai_codex_responses.rs`: request, event, retry, SSE/WebSocket, cache and provider-diagnostic contracts.
- `crates/pi-ai/src/api/openai_codex_diagnostics.rs`: per-attempt diagnostic creation and bounded metadata extraction.
- `crates/pi-ai/src/api/openai_responses_shared.rs`: shared conversion/event consumer; separately tracked, no unrelated changes authorized.
- `oracle/openai-codex-responses-oracle.ts`: common-pin/approved-delta module with injected fake HTTP and loopback WebSocket fixtures.
- `oracle/openai-codex-diagnostics-oracle.ts`: direct e731bb033 source with offline HTTP/WebSocket failure, retry, and request-construction fixtures.

## Tests asserting this spec

- `crates/pi-ai/src/api/openai_codex_diagnostics.rs` (metadata unit tests).
- `crates/pi-ai/tests/openai_codex_responses.rs::session_headers_use_clamped_id_and_retention_none_omits_affinity`
- `crates/pi-ai/tests/openai_codex_responses.rs::maps_usage_and_reasoning_tokens`
- `crates/pi-ai/tests/openai_codex_responses.rs::does_not_keep_retry_after_from_recovered_sse_failure`
- `crates/pi-ai/tests/openai_codex-responses.rs::websocket_retries_missing_cached_continuation_with_full_context_once`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_sse_api_http_errors_are_not_retried_as_transport_failures`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_retries_transport_errors_even_when_the_message_looks_like_quota`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_maps_cache_write_tokens_in_codex_usage`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_clamps_long_codex_session_ids_in_sse_and_websocket_headers`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_codex_session_headers_and_cache_key_use_clamped_id`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_missing_cached_continuation_retries_with_full_context`
- `crates/pi-ai/tests/differential_openai_codex_responses.rs::current_pin_websocket_missing_context_preserves_liveness_diagnostic`
- `crates/pi-ai/tests/types.rs` (public event-type witness).

## Known gaps (current cycle)

- [ ] Verify the e731bb033 session-ID clamp, missing-continuation retry, and HTTP error classification against the direct-current source.

Approved input-shape, timer-overflow, native/owned/scalar, stack, and Node-runtime boundaries are recorded in [traceability](../porting/traceability/openai-codex-responses.md). No SSE fallback is added.

## Out of scope

External endpoints/live providers, unrelated provider APIs, and shared-type redesign. Follow the approved gaps in traceability; do not add parity requirements for pathological input or runtime-edge behavior. New semantic deviations require parent approval.
