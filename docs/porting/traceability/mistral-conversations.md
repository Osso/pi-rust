# Mistral conversations traceability

> **Retired module.** The [direct-provider removal decision](../../specs/retired-direct-providers.md) supersedes this contract. The implementation and test records below are historical only.

Frozen: `packages/ai/src/api/mistral-conversations.ts` at [source lock](../source-lock.json), 704 lines. Native: `crates/pi-ai/src/api/mistral_conversations.rs`. Contract: [Mistral conversation streaming](../../specs/mistral-conversation-stream.md).

## Whole-module audit (2026-10-25)

| Source symbols / branches | Proof |
|---|---|
| `MistralOptions`, `stream`, `createOutput`, per-request client, missing/empty key | original 43 actual-source requests/errors, valid stream snapshots, native behavior tests and shared direct acquisition matrix; raw output uses model.api like source |
| `createMistralToolCallIdNormalizer`, `deriveMistralToolCallId` | nine-character ASCII rule, deterministic hash, per-request collision/replay mapping; original scenario50 and native replay test |
| `buildChatPayload`, `toChatMessages`, `toFunctionTools`, `stripSymbolKeys` | exact callback JSON and SDK wire bytes; user text/images/image-only omission, assistant text/thinking/tools, tool error/image/empty branches; symbol keys excluded by native JSON domain, not invented |
| SDK defaults vs callback boundary | callback sees source role/content/toolCalls and name/description/parameters/strict order, without SDK prefix/index defaults. Only the SDK wire converter adds defaults and reorders function/message fields; new source regression was RED before moving them |
| `buildToolResultText`, explicit surrogate sanitation | source JS trim removes BOM around ordinary tool output; native helper retains JsString through trimming. Existing explicit source sanitizeSurrogates call sites remain the only repair points |
| `buildRequestOptions`, `shouldUsePromptCaching` | Earlier pin: model→caller case-sensitive header merge. Current e731bb033 behavior and verified Rust proof are recorded below; source does not call onResponse. |
| `streamSimple`, `usesReasoningEffort`, `usesPromptModeReasoning`, `mapReasoningEffort`, `mapToolChoice` | original reasoning request matrix, direct synchronous key rejection, shared base-options proof; exact three effort model IDs, clamp/off mapping, nullish custom mapping (including empty native string) |
| `consumeChatStream`: first ID, usage replacement, cached aliases/cost, finish/choice guard, text/thinking switches, tool identity/partial JSON, final close | VERIFIED — focused current-source tests cover a body ending without a truthy `finish_reason` (both raw EOF and `[DONE]` without a finish reason), omitted-ID continuation, and malformed final arguments; native tests assert preserved partial text, merged call arguments, and `argumentsError`. |
| `getMistralCachedPromptTokens`, `mapChatStopReason` | all six cache aliases in valid source streams; zero/default/clamp and stop/length/model_length/tool_calls/error/unknown branches have native and original source request/error coverage |
| SSE UTF-8 decoder, boundaries, DONE/EOF/error | original bytewise/boundary/malformed cases; new valid leading-BOM stream in whole chunks and single-byte chunks. Only the initial transport BOM is consumed; the BOM inside content is retained. Before the fix native silently lost the first valid event |
| `formatMistralError`, `truncateErrorText`, `safeJsonStringify`, catch cleanup | HTTP status/body/empty-body/truncation and raw callback/native Error/DOMException matrices; valid tool-then-malformed proof removes partialArgs on catch. Earlier-pin finish-reason behavior is superseded by the current re-pin audit below. |
| lazy factory | shared [lazy proof](api-lazy.md) and native wrapper dispatch |

## Re-pin audit (2026-11-23) — completion, tool fragments, and final arguments

VERIFIED — the source requires a truthy finish reason and throws when the body ends without one; `[DONE]` only ends iteration. It joins a later tool fragment to the call already open at the same stream index when that fragment omits `id`, and it finalizes complete arguments with `parseToolCallArguments`, which reports malformed input as `argumentsError` instead of keeping a partial prefix. Rust tracks finish reasons, tracks tool blocks by stream index, and uses `parse_tool_call_argument_parts`. Current-source tests cover EOF without a finish reason, including `[DONE]` after a tool-call fragment; native tests cover each changed outcome.

The source's new missing-array-item exception is not mirrored. INFERRED — reaching it requires mutation of the live partial content array; this remains under the approved reference-identity gap below, so no new carrier or API was added. The `mapToolChoice` cast removal is type-only, and the JSON parser changes are covered by [JSON parse traceability](json-parse.md).

## Re-pin audit (2026-11-26) — headers, timeout, empty deltas, and finish reasons

VERIFIED — source pin `e731bb033` merges affinity, model, and caller headers case-insensitively; later `null` values remove earlier provider headers. Its `timeoutMs` aborts only while waiting for response headers, preserves caller aborts, and does not cut off a body after headers arrive. Empty text deltas do not open text blocks. `finish_reason: error` produces `Provider stopped with: error (server error)`; other unknown truthy reasons produce `Provider stopped with: <reason>`, and both reach retry classification. The source regressions are in `packages/ai/test/mistral-empty-delta.test.ts`, `mistral-finish-reason.test.ts`, `mistral-request-headers.test.ts`, and `mistral-request-timeout.test.ts`.

VERIFIED — Rust behavioral tests pass: `cargo test --offline -p pi-ai --test suite_core_1 differential_mistral_conversations::` (10/10, including scenario 51 header parity) and `cargo test --offline -p pi-ai --test suite_core_2 mistral_conversations::` (22/22). `cargo check --offline -p pi-ai`, `cargo clippy --offline -p pi-ai --all-targets -- -D warnings`, and `cargo fmt --all -- --check` pass. Source-inventory and final diff checks are recorded in the [AI API ledger](../ai-api-repin-proof.md) and lane ledger.

## Explicit gaps

| Status | Boundary |
|---|---|
| gap | Full nested SDK media/tool/response-format transformations, defaults/key order for arbitrary replacement callback payloads, and nested Zod validation/error trees are not fully ported or proven. The Pi-generated paths and valid streamed shapes above are proven, not arbitrary runtime SDK-object acceptance; this is a recorded SDK/callback gap, not an unfinished module audit. |
| gap | Wrong-typed/exotic SDK JSON, out-of-domain SDK enum strings, reference identity, numeric extremes and OS/runtime fault shapes use the project bar. Header-validation fixtures do not stand in for valid stream coverage. |
| gap | Native HttpResponse always has a body; a fetch implementation returning a missing body has no typed native representation. No new carrier is added for that runtime shape. |

`request.fetch` remains the approved Rust-only injection seam; the fake fetch runs the actual TS SDK through the global fetch hook. No live provider is used. Native error classes/reason behavior are covered by [shared error-class proof](native-error-classes.md), [lossless errors](lossless-provider-errors.md) and [ingress](lossless-provider-ingress.md).

Pre-repin baseline (2026-11-23): `cargo test -p pi-ai --test suite_core_1 mistral_` passed 12/12; `cargo test -p pi-ai --test suite_core_2 mistral_conversations::` passed 16/16. The old model-less 43 scenarios remain unchanged; current-source stream fixtures prove successful and truncated-stream boundaries. Re-pin proof is listed above.

VERIFIED — broad-gate fix (2026-11-27): with `timeoutMs` and no caller signal, frozen `openMistralStream` supplies its own controller signal, so the SDK 60 s default deadline does not apply (oracle `delays: []`). Rust no longer arms that default when `timeoutMs` is set. Proof: `differential_provider_reasons::google_and_mistral_reason_boundaries_match_frozen_whole_providers` (header timeout at 5 ms, no default deadline) and `mistral_header_timeout_does_not_bound_a_stalled_body` (stalled body still pending after 61 s virtual time; the frozen oracle would hang).

Bug hunt 2026-11-29: an SSE event without its blank-line delimiter at EOF is dropped, like the SDK `EventStream`; a truncated final frame reports `Mistral stream ended without finish_reason`. Proof: differential scenario 17.
Bug hunt 2026-11-29: only HTTP 200 with media type text/event-stream streams; generic 4XX/5XX use `API error occurred`; unmatched responses use `Unexpected Status or Content-Type` before `start`. Proof: differential scenarios 23-25.

W118 finding 4: the Mistral SDK matches JSON 422 before generic 4XX (`@mistralai/mistralai/src/funcs/chatStream.ts:180–183`) and runs `JSON.parse` before constructing an error with `statusCode` (`src/lib/matchers.ts:220–226` within that SDK). `sdk_error_text_mistral_empty_json_422_is_a_parse_error` serves an empty JSON 422 on loopback and asserts the exact, unprefixed `Unexpected end of JSON input` in `errorMessage`.
