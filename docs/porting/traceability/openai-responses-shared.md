# Shared Responses algorithms traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The shared conversion and stream contract remains; Azure and Copilot consumer proof is historical.

Frozen: `packages/ai/src/api/openai-responses-shared.ts` at [source lock](../source-lock.json),750 lines. Native: `crates/pi-ai/src/api/openai_responses_shared.rs`.

## Whole-module audit (2026-10-25)

| Source symbols / branches | Native / proof |
|---|---|
| `ConvertResponsesMessagesOptions`, `convertResponsesMessages`: nonempty optional system prompt; developer role unless explicitly false; provider-native input bypass; string/block/image users; assistant thinking JSON, text/signature/fallback IDs, completed function-call status, trailing-reasoning removal; emitted-call filtering; tool text/image results | Existing12 conversion scenarios plus empty system prompt, Unicode legacy signature length, astral ID replacement, extra-pipe split, and current-pin signature fixtures: malformed/non-Responses signatures drop; reasoning items retain. Native Result carries JsString diagnostics through Responses/Azure and mechanically through Codex callers. |
| `normalizeIdPart`, foreign item IDs, split call/item IDs | Per-UTF-16-unit ASCII replacement, hash-suffix truncation to64 units, trailing-underscore cleanup; foreign `shortHash`; first two pipe segments; same-provider/different-model pairing omission; exact source conversion fixtures include distinct long call IDs and paired results. |
| `encodeTextSignatureV1`, `parseTextSignature` | v1/legacy signature handling, optional commentary/final_answer phase; source text/thinking replay fixtures |
| `ConvertResponsesToolsOptions`, `convertResponsesTools` | function-only tool mapping, unmodified parameters/native description, strict absent→false/explicit bool/null; seven exact source scenarios |
| citation-state helpers: raw marker grammar, punctuation/whitespace separation, partial-marker buffering, visible text, finish/closed/full normalization | native UTF16 state; existing hosted-search fixture/unit cases plus split raw citation without any web_search item. Removed source-absent search-call gating. |
| `OpenAIResponsesStreamOptions`, `processResponsesStream`, output slots | native event source and content-index slots; original12 push-time scenarios and new regressions; source has only thinking/text/function slots, no old custom/deferred grammar slots |
| reasoning summary/text deltas, part.done separators, output text/refusal, argument deltas/done suffixes, image partials | direct native payload/scratch transitions; exact source events; whole provider fixtures retain argument scratch at start/delta and strip it at item.done/catch |
| item.done reasoning summary/content/existing fallback and signature; text full normalization/suffix/end/signature; function parse/end/delete | exact original stream matrix and five whole-provider unfinished/error/argument-replacement cases; phase changes signature only, not stopReason |
| terminal finalize: response ID/image result, terminal encrypted-reasoning backfill, cache-read/cache-write usage mapping, failed-image preview removal, unconditional cost calculation and service-tier callback resolution, stop map/toolUse | terminal backfill/replay, cache-write accounting, failed-image, and terminal-without-usage differentials; Responses actual-source service-tier request/response matrix |
| incomplete max-output vs explicit reason error; error event template; response.failed error/details/defaults; no-terminal error | original failure cases plus empty failure error defaults regression |

VERIFIED: current-pin conversion scenario3 emits `(no output)` when a tool result has neither text nor images; image-only results still use `(see attached image)`. Malformed or non-Responses reasoning signatures are ignored by `parseReasoningSignature`.

Old-only final-answer phase stop reset, hosted-search gating, and custom/deferred/namespace/tool-search behavior are removed. Malformed or non-Responses reasoning signatures are ignored during replay conversion. Frozen-source behavior comparisons are tracked in the [proof ledger](../ai-api-repin-proof.md).

## Re-pin 258073c32 — IDs, final arguments, and stream settlement

The `cbf9a9b04` source delta replaces prefix-only clipping with `truncateWithHash`. Rust sanitizes UTF-16 units and calls `truncate_with_hash` through `sanitize_and_truncate_tool_call_id`; native and frozen differential cases keep distinct long IDs paired with their results.

The stream deltas are also ported in `process_responses_stream`:

- Complete function-call items use `parse_tool_call_argument_parts`, retain malformed received text in `arguments_error`, and remove `partial_json`. Items with `status: "incomplete"` remain unfinished.
- A failed image-generation item clears any streamed preview.
- `response.incomplete` finalizes response ID, usage, and cost, then forces `StopReason::Length` before a non-`max_output_tokens` error. It also forces `Length` when the response status is absent.
- After a successful terminal event, unfinished calls are removed only for `Length`; otherwise the stream returns the frozen error naming the tool and call ID. The source-only `openai-responses-unfinished-call.ts` helper maps to this behavior in the existing Rust shared module.

Frozen differential coverage is in `terminal_tool_and_image_deltas_match_frozen`; native tests assert final output after both success and error paths in `openai_responses_shared.rs`. The differential harness checks event/output values on success and error text on failure, so the native tests also check response ID, usage, stop reason, retained scratch, and dropped calls.

## Re-pin e731bb033 — usage and terminal replay

- VERIFIED — `mapResponsesUsage` subtracts cached and cache-write tokens from input and reports both separately; the current-source stream differential proves 12,000 input − 4,000 cached − 7,000 cache-write = 1,000 input.
- VERIFIED — terminal response output backfills only missing `encrypted_content` by reasoning ID and preserves an existing value; `terminal_reasoning_signatures_are_backfilled_before_replay` checks both outcomes and then compares replayed Azure input.
- VERIFIED — completed function-call replay includes `status: "completed"`, and conversion removes reasoning items at the end of an assistant output sequence; the shared conversion differential and `reasoning_signatures_follow_frozen_parse_and_type_filter` cover these cases.
- VERIFIED — a failed image call in terminal `response.output` clears an earlier partial preview even without `response.output_item.done`; `terminal_tool_and_image_deltas_match_frozen` checks the returned assistant message.
- UNVERIFIED — exact diagnostic text for malformed stored reasoning JSON during terminal backfill is not covered by the current-source differential.

## Explicit gaps

- Pathological wrong-typed/adversarial JSON, callback runtime throws beyond registered native callback domains, signed-zero/nonfinite Map indices, numeric extremes, OS/runtime fault shapes and unmatched units beyond existing opaque/schema carriers follow the user-observable bar; no new API is added to model them.
- Events carry approved immutable push-time partial snapshots rather than JS mutation-through-previous-event references. Existing native descriptions, argument JSON and provider-native values stay lossless.

Oracles no longer strip scratch, normalize errors, or rewrite request data. Only volatile message clocks/host versions are normalized in owning provider fixtures. Shared fixture clocks are explicit. Historical broader claims about custom tools, deferred fields and hidden scratch are retired.
