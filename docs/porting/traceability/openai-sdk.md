# openai-sdk traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The shared SDK transport remains; Azure consumer proof is historical.

## Q4 common-pin SDK identity

Frozen installed `node_modules/openai/package.json:3` and `core/error.mjs:67–69` identify SDK6.26.0 and APIUserAbortError text `Request was aborted.`. Native SDK headers now use6.26.0, with client names `OpenAI/JS` versus Azure's `AzureOpenAI/JS`, and retry-layer abort formatting matches that exact message. Unmasked Azure whole-provider differential reproduced the wrong client name, then passed all11 scenarios after selecting the configured SDK class name (`azure-sdk-name-green.log`). Three corrected actual-SDK differentials proved RED version6.40→6.26, then advanced to independent body/shape drifts; OpenRouter Images now GREEN13 behavioral +1 whole differential after two abort REDs. Revision `6ec0609f` + identity slice, `/tmp/pi-rust-repin-delta-ai/ledger.md`.

Approved Rust-only `options.request.fetch` seam is recorded in AGENTS.md; absence must preserve frozen default-fetch behavior. It is not a frozen option, source oracle injection, or fallback. Shared HTTP response JSON is still scalar in the nonstreaming SDK path and requires lossless migration; no whole-SDK parity claim.

Q18 human-error representation and bounded proof: [lossless provider errors](lossless-provider-errors.md). Earlier counts are historical, not rerun evidence.

Q18 ingress representation and current bounded proof: [lossless provider ingress](lossless-provider-ingress.md). Earlier suite counts below are historical, not new-pin rerun evidence.

Source: private behavior of frozen `openai@6.26.0` (`node_modules/openai/src/client.ts`, `azure.ts`, `core/streaming.ts`, `core/error.ts`) reproduced for the four OpenAI adapters.
Rust: `crates/pi-ai/src/api/openai_sdk.rs`.
Tests: covered indirectly by `crates/pi-ai/tests/differential_openai_responses.rs` (20 scenarios), `differential_azure_openai_responses.rs` (9), `differential_openai_completions.rs` (35). Requests, headers, bodies, SSE decoding, HTTP errors, and retries are compared against the real SDK.

## Shared SDK reason/deadline boundary

`api/stainless_fetch.rs` reproduces the identical pinned OpenAI6.26/Anthropic0.91 fetchWithTimeout/castToError branches used by both adapters. Each fetch gets a new controller signal, with a persistent caller listener that deliberately aborts it without forwarding custom reasons. Its header timer uses Node setTimeout delay normalization, not AbortSignal.timeout's uint32 validation, and ends on fetch completion. Supplied Error/DOMException rejections preserve branding for AbortError/message/cause timeout detection; non-Errors undergo the SDK's JSON-object versus primitive conversion before classification. A non-callable cause.toString throws the source TypeError instead of becoming Connection error.

`differential_stainless_abort` resolves the actual SDK packages from the frozen provider path. RED `stainless-abort-reasons-red.log` (missing signal), GREEN `stainless-abort-reasons-green-1.log`, expanded GREEN `stainless-abort-reasons-expanded.log`: 19 cases ×2 SDKs, including header deadline, caller custom reason, missing caller, successful fetch identity/lifetime, cleared timer, pre-abort/no fetch, branded and lookalike errors, raw null/text, cause-string and cause-conversion failure. Native Error/cause UTF-16 is never stringified lossily. Body stream rejections, recursive branded causes, and provider event/result coverage of these new cases remain partial; this is a bounded SDK request proof, not whole-provider completion.

## Representation
- `SdkClient` builds `HttpRequest` values and sends them through `Fetch` (`options.request.fetch` or `http::default_fetch()`).
- `SseJsonStream` buffers bytes and scans for `\n\n` / `\r\r` / `\r\n\r\n` before decoding lines. It maps `data.error` to `ProviderError` like `new APIError(undefined, data.error, ...)`.
- In the pinned SDK, the second CR in a `\r\r` frame terminator is pending until the line decoder receives another framed segment or finishes at clean EOF. A body-read rejection does not flush the pending blank line, so it does not emit that frame. A `\n\n` frame is already emitted before the rejection.
- OpenAI and Anthropic share field-level rules only. On a nonblank decoded line, retain the line in `raw` even if it is a comment or unknown field. Split fields at the first colon and remove at most one leading space from the value. The last `event` wins; join `data` lines with `\n`, including empty values. A blank line attempts a flush: a nonempty event name or any `data` line (even an empty one) emits a frame and clears the field state. Otherwise, keep the accumulated `raw` lines.
- In the pinned SDK (`core/streaming.ts`, `fromSSEResponse`), `[DONE]` stops yielding events and parsing subsequent event JSON, but `_iterSSEMessages` continues consuming the HTTP response body. A body-read rejection that does not match the stream's abort predicate still rejects the stream; normal EOF completes it successfully.
- The pinned SSE catch examines the original rejection (`internal/errors.ts:3–11`, `core/streaming.ts:89–98`), unlike the pre-response fetch catch that calls `castToError`. It accepts an object named `AbortError` or one whose `String(message)` contains `FetchRequestCanceledException`, not a primitive string with that marker.
- Frozen SDK `internal/decoders/line.ts` buffers bytes and calls `decodeUTF8` separately for each line. `internal/utils/bytes.ts` uses a cached default `TextDecoder.decode` without streaming options, so each line is an independent decode: one leading UTF-8 BOM is ignored per line, while interior BOMs are preserved. Native raw-byte test case: split a line-leading BOM across body chunks and mix line endings. Assert that the BOM does not hide the `data` field, malformed UTF-8 inside a JSON string becomes U+FFFD, and an interior BOM survives.
- Whole HTTP bodies use a separate decode boundary from SSE lines. For a body with a single leading UTF-8 BOM, Fetch removes it even if its bytes span chunks, and preserves interior BOMs. Responses non-2xx uses `response.text()` before `safeJSON` (`client.ts:722–723`), so the leading BOM is absent from raw error text and does not prevent JSON error parsing. OpenRouter Images uses the non-streaming chat completion path, which calls `response.json()` for JSON success bodies (`internal/parse.ts:66`), so a leading BOM does not prevent success JSON parsing.
- For non-2xx responses, a completed `response.text()` supplies the full decoded text, including `""` for an empty body. If `response.text()` rejects, the pinned SDK discards all partial body bytes and uses `castToError(err).message` instead (`client.ts:722–738`). Both inputs go through the same `safeJSON` and `makeStatusError` path with the original HTTP status and response headers. A truthy JSON result is passed as the parsed error; otherwise the text is passed as the message. A read rejection does not become a connection error.
- HTTP failures reproduce `APIError.generate` message construction and `normalizeProviderError` field probing. `ProviderError` was extended with `body` (parsed SDK inner error text) and `inner_error` so `formatProviderError` produces the same status/body output as TypeScript.
- `X-Stainless-Runtime-Version` is emitted as `unknown`; Rust has no Node `process.version`. Differential tests scope normalization to environment-derived `x-stainless-os/arch/runtime/runtime-version` headers; deterministic SDK user-agent strings compare exactly. [Normalizer audit](../ai-scripted-provider-oracles.md#provider-oracle-normalizer-audit-2026-10-22).

## Symbols → proof
| Behavior | Rust | Test |
|---|---|---|
| URL join (`buildURL`, trailing-slash rule) | `SdkClient::build_url` | request URL in all scenarios |
| Azure `api-version` default query | `build_url` + `AzureClientConfig` | azure 0-8 |
| Header assembly order/override/null suppression | `SdkClient::build_headers` | request headers in all scenarios |
| `Authorization: Bearer` / Azure `api-key` | `build_headers` | responses/completions vs azure |
| JSON body encoding (`FallbackEncoder`) | `send` (`serde_json::to_vec`) | request body in all scenarios |
| Non-streaming `create(..., { stream: false })` JSON response | `SdkClient::create_chat_completion` (`send_json`) | `differential_openrouter_images` |
| `client.ts:722–738` and `APIError.makeMessage` (`core/error.ts:38–56`): raw text, message, serialized inner error, and no body | `provider_error_from_body`, `make_api_error_message` | responses 12-13, completions 22-23, `sdk_http_error_message_matches_frozen` |
| `_iterSSEMessages` (`core/streaming.ts:219–234`): null body fails on iteration; an empty HTTP 200 stream still reaches EOF | `SdkClient::send`, `SseJsonStream::fill_events` | `sdk_no_content_response_has_no_body_message` covers 204, 205, and 200 |
| SSE chunk splitting and line decoding: data frames from one body read are delivered in order before a later read rejection is reported. An incomplete trailing frame or delimiter stays buffered for the next read. | `find_sse_separator`, `SseJsonStream::fill_events`, `SdkLineDecoder::decode_segment` | `sdk_sse_delimiter_splits_match_frozen` checks every interior split of `\n\n`, `\r\r`, and `\r\n\r\n` after a comment and between data frames. The emoji stays intact in the transport fixture; the byte scan can resume inside it. `sdk_sse_line_framing_comments_thread_events_and_eof_match_frozen` covers multiline data, BOM handling, thread events, and EOF. |
| Pending blank line after `\r\r` (`internal/decoders/line.ts`, `core/streaming.ts`) | `SdkLineDecoder::decode_segment` | `sse_defers_cr_tail_until_next_segment_or_clean_eof` checks CR CR at EOF, after complete or incomplete following segments, and before rejection; LF LF is the control. Separate pinned SDK runtime probe: `target/verify-pinned-openai-deferred-cr.log`. |
| `[DONE]`: ignore subsequent event JSON while consuming the body until EOF; propagate non-abort read failures | `SseJsonStream::next_event` | `sse_drains_after_done_and_surfaces_body_rejection` checks prefix delivery, ignored trailing frames and a late read failure; separate pinned SDK run: `target/verify-pinned-openai-done-drain.log` |
| `data.error` stream error | `next_event` | covered by error fixtures |
| HTTP retry policy (SDK `maxRetries: 0`, provider retry wrapper) | `utils::provider_retry` | responses 14, completions 23 |
| SSE read failure without an aborted caller signal | `SseJsonStream::fill_events`, `is_stream_abort` | `sse_classifies_body_rejections_without_caller_signal` checks prefix delivery, discarded partial frames, and abort vs rejection. Pinned SDK observations: `target/verify-pinned-openai-body-abort.log`. |
| Error formatting | `format_sdk_error`, `format_request_error` | HTTP error scenarios |

W117, pin `0da55c1d3`: `48b40068d` already covers blank-message SSE errors in Chat Completions. The pinned provider returns `429 Ellipsis` for plain text and keeps the colon when `formatProviderError` substitutes a structured body for a nonempty SDK message. A falsy inner `error` does not supply a message; a falsy top-level JSON value leaves the raw response text in use. `sdk_http_error_message_matches_frozen` asserts the final `errorMessage` for these cases.

## Gaps
- SDK log events, `tee()`, pagination, multipart/binary bodies, websocket transport, and `thread.*` event synthesis are not used by these modules.
- The SDK's own retry loop is always disabled (`maxRetries: 0`); retry behavior is the already-ported `retryProviderRequest`.
- Environment identity headers cannot be byte-identical to Node and are normalized in differential tests.

## Discrepancies
- **SSE iterator closure after an error:** The pinned SDK rejects `next()` for a missing body, invalid event JSON, an in-stream API error, or a non-abort body-read failure. That rejection closes the async generator: later `next()` calls on the same iterator return `{ done: true, value: undefined }` (`core/streaming.ts:42–99,219–245`). This is distinct from `[DONE]`, which suppresses later events but keeps reading the body.
- `SseJsonStream::next_event` returns `Ok(None)` after the initial error. Native `sse_fuses_after_*` tests cover a missing body, a buffered provider error, and a body-read rejection with an incomplete frame. Standalone SDK observations: `target/verify-pinned-openai-terminal-next.log`. The built-in Chat Completions and shared Responses consumers already exit on the first error (`openai_completions.rs:1311–1315`, `openai_responses_shared.rs:1619–1623`).
- Rust also checks the caller signal before reads and on rejection. The no-signal proof does not establish parity when caller cancellation races with an unrelated transport failure.
- `read_http_error` formerly reported partial bytes as a complete error body. The `http_error_body_read_rejection_*` regressions check raw UTF-16 and JSON rejection messages after a valid but incomplete body. Pinned SDK observations, including the clean empty-body control: `target/verify-pinned-openai-read-error.log`.
- `read_http_error` and `send_json` formerly retained the leading BOM. `sdk_http_error_body_boms_match_frozen` checks JSON and plain-text errors; `openrouter_images_matches_the_pinned_typescript_module` case 20 checks a BOM-prefixed success body.
- Azure `AzureOpenAI.buildRequest` only prefixes `/deployments/{model}` for a fixed endpoint set that does **not** include `/responses`; the port reproduces that behavior (deployment name is sent as `body.model` only).
- TypeScript stream events hold live `partial` references that mutate after `push`; Rust emits value snapshots. Differential oracles snapshot at `push` time, which is the observable value for a consumer reading each event.

## Q18 provider request integration (2026-10-22)

`SdkClientConfig` keeps API key, base URL, Azure API version and default-header values as `JsString`. `send_raw` converts URL/header values through shared `request_url`/`header_value` while constructing `HttpRequest`, returning their `CallbackError` through `ProviderRequestError::Other`.

[Focused public-provider runtime proof](lossless-sdk-boundaries.md) records exact covered cases, revisions and remaining acceptance limits.
- Bug-hunt fix (w35): requests carry `OpenAI-Organization`/`OpenAI-Project` from trimmed `OPENAI_ORG_ID`/`OPENAI_PROJECT_ID` like the SDK constructor defaults. Test `openai_sdk_requests_carry_organization_and_project_from_process_env`. Gap: an abort during SDK retry backoff ends the wait at once; the SDK finishes its sleep and then reports the abort (same error, earlier).
