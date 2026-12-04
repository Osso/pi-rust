# Google shared API traceability

Frozen: `packages/ai/src/api/google-shared.ts` at [source lock](../source-lock.json), 457 lines. Native: `crates/pi-ai/src/api/google_shared.rs`.

## Whole-module audit (2026-11-23)

| Source exports / branches | Proof |
|---|---|
| `GOOGLE_MAX_OUTPUT_TOKENS`, `clampGoogleMaxOutputTokens`, `usesServerManagedThinking` | actual-source helper matrix covers below/at/above65535 and exact case-insensitive latest alias; both owning API request builders exercise omission of explicit thinking |
| `GoogleThinkingLevel`, `mapGoogleThinkingLevel`, `isThinkingPart`, `retainThoughtSignature` | enum serialization; eighteen helper cases include thought true/false/absent, signature-only parts and absent/empty/new incoming signatures; the Studio and Vertex fixtures compare no-map fallback, `HIGH`, lowercase `medium`, and `hıgh` (dotless i) against pinned TypeScript. Both request bodies must contain `HIGH` for `hıgh`, as required by JavaScript `toUpperCase()`. The matrix also covers Studio Gemma 4. |
| base64 validation, same-provider/model signature resolution, Gemini unsigned-call sentinel | direct message fixtures, native signature/replay tests and the [11413358f request differential](#re-pin-11413358f--thought-signature-replay); the sentinel is not a real signature and only Studio thinking-model calls receive it as a fallback |
| `requiresToolCallId`, private Gemini-version/multimodal helpers | case-sensitive Claude/gpt-oss prefixes and case-insensitive Gemini major parsing for version3+; per-UTF-16-unit replacement and hash-suffix truncation to64 units; current frozen request differential checks Gemini 3 call/result ID pairing on Studio and Vertex; Gemini2/live3/non-Gemini image routing |
| `convertMessages`: string/block users, assistant text/thinking/function calls, empty-turn suppression | direct actual-source/native serialized values including exact role→parts order; signed empty text/thinking blocks are retained only for the same provider/model when their signatures are valid, matching frozen body. `shared_google_content_and_tool_payload_order_match_frozen` interleaves text and two images; `inlineData` contains only `mimeType` and `data`, in that order. |
| tool results: text/error/empty/image placeholder, optional ID, supported nested images vs separate image turn, merge only into a user turn already containing functionResponse | VERIFIED — actual-source/native cases cover BOM-only text with no image, whitespace-only text with image, and preservation of surrounding whitespace on nonblank text; existing tests cover error keys and nested/separate images. `google_multimodal_function_results_and_merging_match_frozen` checks that two distinct images stay in order inside `functionResponse.parts` or in the separate image turn across consecutive results. |
| `sanitizeForOpenApi`, `convertTools` | no tools→undefined/None; plain native descriptions/parametersJsonSchema; string/number `const` rewrites to one-value `enum` in the JSON Schema path, preserving booleans, existing enums and caller input; legacy parameters removes eight meta keys recursively from objects but not array elements; exact ordered source/native values |
| `mapToolChoice`, `mapStopReason` | all17 declared finish reasons plus explicit unknown rejection and three choices/default; the pinned source removed `mapStopReasonString`, so Rust and its oracle no longer expose that helper. |

Tool-result presence must be checked on the raw UTF-16 text after joining text blocks with newlines, but before `sanitizeSurrogates` removes unmatched surrogates. For example, a tool result containing a space, a lone high surrogate, and a space alongside an image has nonblank raw text. Its emitted function-response text is two spaces, not the image placeholder. `google_tool_result_text_presence_uses_frozen_trim_semantics` compares this payload with pinned TypeScript.

Human text remains native until frozen's explicit sanitizeSurrogates call sites. Arbitrary argument JSON and provider-native values stay native. The old retry and constrained/strict-schema helper APIs are absent, not alternate paths. The shared Rust-only generate-content builder is covered by the owning API request fixtures.

## Re-pin 258073c32 — IDs, signed-empty replay, and tool-result text

The `cbf9a9b04` source delta replaces prefix-only clipping with `truncateWithHash`; Rust uses `utils::hash::sanitize_and_truncate_tool_call_id`, and `google_tool_id_replacement_counts_utf16_units` compares long IDs/results with the current-pin oracle. The `2e61bb016` source delta keeps empty text/thinking parts when they carry a valid same-provider/model thought signature; `signed_empty_google_replay_blocks_match_frozen` covers both forms. The source also removes the unused `mapStopReasonString` export. VERIFIED — the remaining runtime delta uses `textResult.trim().length` before choosing the function-response text, image placeholder, or empty string; Rust uses JavaScript-compatible `JsString::trim()` for this presence check and keeps nonblank text unchanged. The current-source differential passed 6/6, including BOM-only and whitespace-plus-image cases; the native suite passed 27/27.

## Re-pin e731bb033 — Gemini 3 IDs and schema constants

VERIFIED: the current-source shared differential passed 8/8, including string/numeric `const` rewriting, unchanged boolean const, existing enum preservation, nested schemas, caller-input preservation, Gemini 3.6 helper classification, and Studio/Vertex call/result IDs. `suite_core_2 google_shared::` passed 27/27 after native expectations were updated for Gemini 3 IDs.

## Tool-schema wire order (2026-12-01)

`google_tool_const_rewrite_preserves_frozen_wire_key_order` compares the complete recorded request body on AI Studio and Vertex. Deleting a string or number `const` preserves every surviving key in place; `enum` is appended. The `pi-ai` request-builder audit found no other `serde_json::Map::remove` or `swap_remove` on an outgoing object.

## Re-pin 11413358f — thought-signature replay

The source accepts `[A-Za-z0-9+/_-]+={0,2}` with total length divisible by four, and explicitly excludes `skip_thought_signature_validator`. Acceptance is lexical, not a strict Base64 decode; accepted strings are unchanged. The same-provider/model check, blank-part retention, and Studio-only thinking-model fallback remain unchanged. [GenerateContent stream contract](../../specs/google-generate-content-stream.md).

`crates/pi-ai/tests/differential_google_api/signature_replay.rs` sends synthetic histories through the native and frozen adapters with recorded fetches. It compares complete request-body strings, then checks the replayed text, thinking and function-call parts directly, including signed blank parts, missing/invalid signatures and cross-provider/model history.

VERIFIED: RED on the first `-_8A` request for all three model cases (Studio Gemini 3, Vertex Gemini 3, non-thinking Studio); GREEN for all 78 request scenarios. `cargo test -p pi-ai --test suite_core_1 differential_google_` passed 36 tests with 2 isolated child entries ignored; `cargo test -p pi-ai --test suite_core_2 google_` passed 41 tests. No live provider requests.

[`google_reasoning_signature_fallback_matches_frozen`](../../../crates/pi-ai/tests/differential_google_api/signature_replay.rs) sets `reasoning: true` on `gemini-2.0-flash`, an ID that matches neither name pattern. An unsigned call gets `skip_thought_signature_validator` on AI Studio and no `thoughtSignature` on Vertex.

## Oracle process reuse (2026-12-02)

VERIFIED: each of the eight existing `differential_google_shared::` tests owns one oracle. A Node preload recorded distinct launcher and runner PIDs and copied runner stdin bytes in separate diagnostic runs. Both runs passed 8/8. Launchers fell from 15 to 8, and `google-shared-oracle.ts` runners fell from 15 to 8. The candidate runners processed 18, 3, 1, 3, 1, 3, 3 and 1 requests in libtest order. Both input streams were byte-identical: 33 JSONL requests (18 helpers, 12 messages, 3 tools), 13,391 bytes, SHA-256 `e2c7de0b6aac4222bfb016d423755b62f9c9aa155a4525a393246703931bfd1f`. The assertions and the per-request clock (`1234`, restored in `finally`) did not change.

VERIFIED: the following wall times include sandbox startup through test-process exit, without the preload or compilation. Both arms ran `suite_core_1 differential_google_shared:: --test-threads=1` under `scripts/test-sandbox.py` with the same mounts, warm private cache and Node v26.13.0. The baseline reused `suite_core_1-58dd10daef062403` (SHA-256 `7960ed877ea1f8ff3bcfd725d5d7d2ece4a6949976278024846d4a485a67820d`); its test and oracle sources matched `d28f0cc28`. A read-only bind supplied the worktree at the baseline's compiled manifest path. Only the candidate suite binary was compiled, using the baseline fingerprint's 21 direct dependency artifacts. Both used frozen pin `73438708a`.

| Pair | Run order | Baseline (s) | Batched (s) | Wall time saved |
|---|---|---:|---:|---:|
| 1 | Baseline first | 2.869162754 | 1.717937693 | 40.1% |
| 2 | Batched first | 2.970293320 | 1.717511395 | 42.2% |
| 3 | Baseline first | 2.668634168 | 1.516784920 | 43.2% |

VERIFIED: all six timed runs passed 8/8. Batching saved at least 1.15 s in each pair for this serial module run; these measurements do not establish a workspace speedup.

## Explicit gaps

- Pathological wrong-typed JSON, numeric extremes, OS/runtime fault shapes, unmatched units beyond existing opaque/schema carriers and JS reference aliasing use the project user-observable boundary. The shared [transform timestamp gap](transform-messages.md) is unchanged; no additional carrier/API is added.

Prior shared-module proof: `cargo test -p pi-ai --test suite_core_1 differential_google_shared::` passed 8/8; `cargo test -p pi-ai --test suite_core_2 google_shared::` passed 27/27. `cargo check -p pi-ai`, `cargo clippy -p pi-ai --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `python3 scripts/source-inventory.py` passed; inventory reports 866 files, 205,667 lines, and 655 done / 26 gap / 185 todo. Exact command logs and revisions are in the [AI API ledger](../ai-api-repin-proof.md).
