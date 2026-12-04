# Bedrock ConverseStream traceability

> **Retired module.** The [direct-provider removal decision](../../specs/retired-direct-providers.md) supersedes this contract. The implementation and test records below are historical only.

Frozen: `packages/ai/src/api/bedrock-converse-stream.ts` at [source lock](../source-lock.json), 1154 lines. Native: `bedrock_converse_stream.rs` plus existing credential, SigV4 and eventstream helpers in `crates/pi-ai/src/api/`.

## Whole-module audit (2026-11-23)

| Source exports / branches | Current proof |
|---|---|
| `BedrockThinkingDisplay`, `BedrockOptions`, `stream`, `streamSimple` | 17 native behaviors, original whole-provider matrix and shared base/budget proofs; raw model.api output is fixed to Bedrock like source; Simple intentionally forwards only base/reasoning/budget fields |
| configured region/credentials, standard endpoint region, endpoint selection, profile, API-key bearer auth, bearer/skip auth, custom headers | exact actual-Smithy requests/signatures. Four new RED/GREEN cases cover empty region/bearer/profile, explicit profile with configured env credentials, and scoped profile versus actual ambient profile. Explicit credentials win over profile; ambient AWS_PROFILE reads process env, not scoped overrides |
| SDK endpoint/credential feature headers | exact SDK identity/attempt/auth headers; explicit standard endpoints also carry N. Old notes saying only nonstandard hostnames carry N were incomplete; the scoped-profile source regression proves the standard explicit case |
| `buildAdditionalModelRequestFields`, GovCloud, Claude/adaptive/xhigh/caching/signature/model-name helpers | original adaptive/budget/display/interleaved/GovCloud/alias/inference-profile cases; current native Model.name carrier remains native; default budgets, custom overrides and off/base clamp preserved |
| cache retention, system prompt, required/nonblank text, message conversion, consecutive tool results, tool config and image blocks | exact wire strings and recorded command objects; last-user/system cache points and TTL; source empty placeholders, signed-empty thinking replay, redacted reasoning replay, thinking-signature/plain-text fallback and non-Anthropic omission; tool schemas keep empty keys and have no old strict/constrained rewrite |
| `normalizeToolCallId` | Per-UTF-16-unit ASCII replacement followed by hash-suffix truncation to64 units; the current frozen wire differential checks distinct long IDs and paired tool results. |
| `createImageBlock` error propagation, JS text trim | unsupported SVG now fails before onPayload/HTTP, not silent omission; private conversion/build functions propagate Result. A BOM-only user string becomes the source empty placeholder, not retained text |
| eventstream decode, message start, content start/delta/stop, metadata, stop mapping/catch cleanup | Exact push-time snapshots cover strict tool-argument parsing plus `argumentsError` at block stop and terminal close, required `messageStop`, ignored missing block indices, redacted-chunk placeholder/flush at stop, terminal and error, cost/usage and end/error cases. Existing `JsValue` keeps raw event JSON lossless; real-Smithy frames retain unmatched UTF-16 text, thinking and arguments. |
| `formatBedrockError`, reserved headers, retries and native reason boundaries | Modeled service exceptions retain the SDK message without a synthetic status/body prefix; generic gateway bodies, data-retention hint and five named prefixes match the source. Thirty actual-source/native real-socket abort cases cover pre-request, headers and body; no invented diagnostics/rawStopReason. |

VERIFIED: the current-pin `errors-retry` case preserves the parsed `ValidationException` message without a synthetic `400: [object Object]` prefix; generic gateway body cases retain their source formatting. The actual-source request/error matrix covers both.

## Re-pin 258073c32 — tool IDs, terminal parsing, and redacted reasoning

The current pin replaces prefix-only tool-ID clipping with `truncateWithHash`; Rust uses `utils::hash::sanitize_and_truncate_tool_call_id`, and `bedrock_long_tool_call_ids_remain_distinct_and_pair_with_results` compares full request bodies with the oracle. It also uses strict `parseToolCallArguments` at block stop and successful message termination, rejects streams without `messageStop`, ignores block starts/deltas with no index, and flushes/strips scratch on stop, normal completion, and error. Redacted reasoning accumulates raw bytes, emits `[Reasoning redacted]`, stores base64 in `thinkingSignature`, and replays that payload as `redactedContent`; supported models retain signed-empty reasoning. The 14-test current-source differential module covers these branches and the full request/event matrix.

## Re-pin e731bb033 — API-key auth, cache writes, and tool-result images

- VERIFIED — configured API keys use bearer authentication; `uses_bearer_token_and_skip_auth_credentials` and the current-source differential pass.
- VERIFIED — one-hour cache-write tokens populate the separate usage field and match pinned cost accounting in the current-source differential.
- VERIFIED — Claude error-result images move after grouped tool results, while non-Claude Bedrock models keep images in the error result; both request bodies match the pinned source.
- VERIFIED — non-success `messageStop.stopReason` values appear in the provider error text; `surfaces_gateway_bodies_and_stop_reason_errors` passes.
- VERIFIED — the Bedrock current-source differential passes 14 tests; the native provider module passes 17 tests (31 total with the differential module).

## Recorded SDK/runtime gaps

| Status | Boundary |
|---|---|
| gap | Full AWS default credential providers, SSO/assume-role failure paths, scoped proxy/request-handler behavior and SDK region/config chain combinations are not fully proven or ported; static env/profile signing and the listed config paths are proven. Browser/non-Node SDK construction has no native browser runtime. |
| approved gap | Source onPayload image bytes are runtime Uint8Array objects; the JSON-only native callback carries base64. Parent classified this under the typed-native callback approval on 2026-10-25. Wire bytes still match exactly; no new carrier is added. |
| gap | General SDK serialization of arbitrary replacement payloads is not complete: modelId replacement routing, unknown/nested-field filtering and raw callback status/body normalization require more proof/porting. Existing supported payload replacement/capture does not prove these branches. |
| gap | Native resolves profile credentials before building payload/onPayload; source SDK authentication is lazy. The SDK provider-chain object and missing-profile/callback I/O ordering remain a recorded runtime boundary, not a pending proof expansion; static-env wire paths remain exact. |
| gap | Missing/exotic typed HTTP bodies, pathological wrong-typed JSON, numeric extremes, OS/runtime fault shapes, IDNA edges and Node scheduling oddities use the project bar. No new production carrier is added for those shapes; human protocol values retain the existing native carrier. |

VERIFIED: after commit `60114d859`, `cargo test -p pi-ai --test suite_core_1 bedrock_converse_stream` passed 31/31 (14 current-source differentials and 17 native tests), including redacted replay/flush, 30 real-Smithy abort combinations, service-error formatting, strict final tool parsing and missing-index handling. `cargo check -p pi-ai`, `cargo clippy -p pi-ai --all-targets -- -D warnings`, `cargo fmt --all -- --check`, source inventory, and `git diff --check` also passed. [Exact ledger](../ai-api-repin-proof.md).

Bug hunt 2026-11-29: an HTTP error without `x-amzn-errortype` takes its modeled name from the body `code` (any case) or `__type`, sanitized like AWS SDK `loadRestJsonErrorCode`. Proof: differential scenarios `body-type-error`, `body-code-error`.

## HTTP error text (w118 findings 1, 3, 5)

| Pinned SDK branch | Exact `errorMessage` loopback proof |
|---|---|
| AWS restJson1 uses the registered base exception named `Unknown` when JSON has no code; an empty body parses as an empty object. The consumed Node response stream is not a usable body (`@aws-sdk/core/dist-cjs/submodules/protocols/index.js:47–76,300–319,927–945`; `packages/ai/src/utils/error-body.ts:103–130`). | `sdk_error_text_uses_unknown_for_bedrock_errors_without_a_code` covers `Unknown: Blocked by gateway policy` and `Unknown: UnknownError`. |
| A modeled `ValidationException` without `message` or `Message` uses `UnknownError`, not its own name (`@aws-sdk/core/dist-cjs/submodules/protocols/index.js:927–945`; `packages/ai/src/api/bedrock-converse-stream.ts:319–356`). | `sdk_error_text_uses_unknown_error_when_a_bedrock_exception_has_no_message` covers `Validation error: UnknownError`. |
| Smithy sets `$response.body` to the raw text on a JSON parse error (`@aws-sdk/core/dist-cjs/submodules/protocols/index.js:300–313`; `@smithy/core/dist-cjs/submodules/schema/index.js:36–66`). Pi uses the shared error-body normalizer before adding the status. | `sdk_error_text_trims_and_caps_bedrock_gateway_bodies` covers a trailing newline and the 4,000-unit UTF-16 cap across a surrogate pair. |

## First-frame retries and protocol error frames (2026-12-01)

| Pinned Smithy branch | Native proof |
|---|---|
| `deserializeEventStream` pulls its first event during `client.send`; standard retry classifies a first-frame exception before `onResponse` or `start`. The attempt limit is `AWS_MAX_ATTEMPTS`, then profile `max_attempts`, then 3, subject to the per-client retry quota. | `bedrock_retries_first_stream_exception_before_on_response` compares HTTP attempts, signed headers, and events against the pinned SDK for throttling, transient and validation exceptions. It covers exhaustion at the default limit and at `AWS_MAX_ATTEMPTS=2`, and checks that only the successful attempt invokes `onResponse`. Existing `mid-stream-exception` covers no retry after `start`. |
| `getMessageUnmarshaller` uses `:error-message` for a protocol `error` frame and does not read its payload. | `bedrock_stream_error_frame_reports_header_message_and_partial_text` compares the terminal error and retained text on a frame with an empty payload. |
