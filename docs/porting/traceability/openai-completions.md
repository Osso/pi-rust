# OpenAI Completions traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The shared adapter remains; Copilot-specific headers and pre-removal Copilot proof are historical.

Frozen: `packages/ai/src/api/openai-completions.ts` at [source lock](../source-lock.json),1294 lines. Native: `crates/pi-ai/src/api/openai_completions.rs`; shared request/SSE path in `openai_sdk.rs`.

## Whole-module audit (2026-10-25)

| Source symbols / branches | Native proof |
|---|---|
| `OpenAICompletionsOptions`, `hasHeader`, `getClientApiKey`, `hasToolHistory`, cache retention | literal two-field options; header-owned/missing auth; direct Simple Result; context-history empty tools; original35 source scenarios and common acquisition/callback matrices |
| `detectCompat`, `getCompat`: provider/URL flags, six max_tokens families, developer/reasoning/store/usage/strict/cache/affinity defaults and nullish overrides | native raw compat read policies; existing provider-family request matrix, compat unit tests and model-registry request fixtures; [prior default-token proof](../q15-sdk-provider-proof.md) |
| `convertMessages`: nonempty system prompt, developer role, user strings/blocks/images with empty text parts removed, assistant text/thinking/signature remap, plain content, tool calls/encrypted details, empty-turn suppression | Pinned cases: `openrouter_tool_ids_empty_user_blocks_and_replayed_reasoning_ids_match_frozen` IDs 38–40; `completions_replay_ids_empty_prompt_and_empty_tool_result_match_frozen` IDs 200–202; `completions_empty_prompt_and_tool_result_match_literal_source_placeholder` ID 210. These cover reasoning-detail ID repair, empty text, image-only and empty prompt/result paths. |
| tool IDs: pipe prefix only, per-UTF-16-unit ASCII replacement, then hash-suffix truncation to40; cap raw IDs for OpenAI/OpenRouter providers and OpenRouter URLs | `differential_openai_completions` ID 35 checks long paired IDs; `openrouter_tool_ids_empty_user_blocks_and_replayed_reasoning_ids_match_frozen` IDs 36–37 checks provider and URL caps; `completions_replay_ids_empty_prompt_and_empty_tool_result_match_frozen` IDs 200–202 checks replay. INFERRED gap: scalar `String` output cannot retain a surrogate split created by JS `slice`. |
| consecutive tool results, optional name, text/placeholder, supported image aggregation, assistant bridge and last-role handling | text uses JS trim; no text and no images emits `(no output)`, images without text emit `(see attached image)`; source wire cases cover both branches |
| `convertTools`, cache-control helpers | function-only unmodified schema/native description; strict:false when supported; first instruction/last tool/last text-bearing conversation cache points; source scenarios17/29 |
| `buildParams`: ordered model/messages/stream/cache, usage/store/maxTokens/temperature, tools before tool_stream, cache mutation, toolChoice | full request JSON recursively compared with key order; original scenario9 was RED for reversed tools/tool_stream |
| thinking formats: zai, qwen, qwen-chat-template, chat-template variables/omitWhenOff, deepseek, openrouter, ant-ling, together, string-thinking and generic mapped/off effort | `differential_openai_completions` pinned scenarios1–15 and31–32; native mapping uses source nullish vs strict-string policies; no old Baseten/sampling/token-budget additions |
| raw OpenRouter routing and Vercel only/order fields | source scenario21 plus native registry raw-order fixtures |
| `streamSimple`: synchronous auth, base/context clamp, model/standard reasoning clamp, caller toolChoice | `differential_openai_completions` scenario2 and `completions_simple_tool_choice_and_sdk_retry_ignore_old_budget_and_delay_options` ID220 check Simple reasoning/tool choice; its ID221 separately checks SDK retry and removed `maxRetryDelayMs` forwarding. |
| stream state: response ID/model first nonempty, chunk/choice usage, finish-reason map, one text/thinking block, reasoning field precedence/opencode-go remap | Pinned matrix `differential_openai_completions` scenarios0,16,22–25,28,33–34 covers normal stop/usage, tool stop, HTTP errors/retry, abort, malformed SSE, encrypted details and usage suppression. It does not prove refusal, network-throw or EOF branches. |
| tool blocks indexed by JS-number/ID, late IDs/names, pending encrypted detail, empty/fragment arguments and scratch/end/catch ordering | `tool_scratch_preserves_numeric_indices_and_failure_boundaries` IDs100–103 covers fractional indices, interleaving, stream error, missing finish and retired custom input; malformed final arguments become `{}` plus `argumentsError` with the received text. |
| usage: cache read fallback, separate writes, clamped input, reasoning included in output, cost and totals | source usage scenarios0/18 and native tests |
| catch: scratch cleanup, abort flag, full provider normalization, conditional raw metadata suffix | Shared 40-case raw/native callback matrix covers provider normalization; dedicated current-source Completions HTTP-error cases prove JavaScript truthiness/string coercion for object, array, string and false `metadata.raw` values, plus no duplicate string metadata; shared SDK HTTP/error matrix supplies the common transport proof. |
| SDK request acquisition, attempt counts, SSE parsing and default malformed-data console diagnostics | shared actual-source SDK6.26 wire tests and [bounded process proof](openai-responses.md#shared-sdk-sse-diagnostics); approved lazy factory uses [lazy wrapper](api-lazy.md) |

## Re-pin 258073c32 delta

- `truncateWithHash` replaces lossy prefix-only clipping for provider-limited tool IDs. OpenRouter provider IDs and IDs sent to an `openrouter.ai` URL now use the 40-unit hashed form. The same transformed ID is used for calls and results; replayed `reasoning_details.id` follows the normalized call ID.
- Empty text parts are removed from block user content; an empty resulting block list is omitted. Whitespace-only tool text counts as empty. The no-text/no-image result is `(no output)`; image-only results keep `(see attached image)`.
- Finished tool-call arguments use the complete JSON parser. Invalid or non-object input yields empty arguments and an `argumentsError` containing the exact received text; partial-stream parsing remains in place until finalization.
- Status-less provider errors keep both the SDK message and parsed body. OpenRouter mid-stream error codes remain in the final error message and the retry classifier recognizes them.
- VERIFIED (current-pin differential scenarios100–101): `streamSimple` follows `clampThinkingLevel` directly and omits `off`; Rust preserves explicitly mapped `max`/`ultra` instead of mapping them to `high`.

Current-pin behavioral proof: `long_tool_call_ids_remain_distinct_and_paired_with_results`, `openrouter_tool_ids_empty_user_blocks_and_replayed_reasoning_ids_match_frozen`, `midstream_gateway_error_body_remains_retryable`, `callback_raw_metadata_uses_javascript_string_conversion`, `completions_empty_prompt_and_tool_result_match_literal_source_placeholder`, `completions_replay_ids_empty_prompt_and_empty_tool_result_match_frozen`, and `tool_scratch_preserves_numeric_indices_and_failure_boundaries`. Seven targeted Completions regressions/differentials plus the base module matrix pass.

## Explicit gaps

- INFERRED: a JSON `metadata.raw` object with its own non-callable `toString` makes the pinned TypeScript catch throw during `String(rawMetadata)` before stream settlement; native raw-metadata conversion records this runtime-boundary gap. Pathological/wrong-typed JSON, numeric extremes, OS/runtime fault shapes and unmatched units beyond existing opaque/schema carriers follow the user-observable bar. Opaque ID clipping that creates an unmatched unit rejects explicitly through the shared uncaught authority; no lossy replacement or new normalization API is introduced.
- Native events use approved immutable push-time partial snapshots; Rust-only fetch injection is retained, and unset uses the default HTTP path.

Proof ledger: [AI API re-pin proof](../ai-api-repin-proof.md). Earlier ingress/error-only evidence does not substitute for this module audit or claim workspace acceptance.

## Re-pin delta (e731bb033)

Completion usage now falls back to top-level `reasoning_tokens` when nested reasoning is absent or zero. After catalog cost calculation, OpenRouter usage replaces only `cost.total` when it has valid reported accounting: non-BYOK uses OpenRouter's cost; BYOK adds upstream inference cost or valid prompt/completion components. Other usage fields remain unchanged. `repin_usage_accounting_matches_the_frozen_provider_stream` compares these paths with the pinned source using local fake SSE responses.

Delta audit 2026-11-29: reasoning precedes content within one delta (440148594); a tool call's late or aliased id fills an empty block id and applies the reasoning detail queued under that delta id (9c889b40d, c601d859c). Proof: `completions_reasoning_order_and_late_or_aliased_tool_ids_keep_reasoning_details` (TS differential).
- Bug-hunt fix (w34): error events carry `retryAfterMs` (headers, then message text) like frozen; cache_control targets the last user/assistant message, never a tool message; DeepSeek counts as non-standard only by `deepseek.com` in the case-sensitive base URL. Tests `http_error_retry_after_header_reaches_the_error_message`, `cache_control_skips_a_trailing_tool_result_for_the_last_conversation_message`, `compat_detection_matches_provider_rules`.
