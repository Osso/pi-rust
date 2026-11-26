# Google Generative API traceability

Frozen: `packages/ai/src/api/google-generative-ai.ts` at [source lock](../source-lock.json), 539 lines. Native: `crates/pi-ai/src/api/google_generative_ai.rs` and the shared `google_client.rs` SDK path.

## Whole-module audit (2026-11-23)

| Source symbols / branches | Native proof |
|---|---|
| `GoogleOptions`, `createClient`: truthy API key, model base URL/version, model→caller headers, GoogleGenAI construction | Original 45 source request/event scenarios; missing/empty raw key rejects before HTTP; current-pin model/caller header override and null suppression pass the frozen request differential. |
| `buildParams`: converted contents, optional temperature/clamped ceiling/system/tools, explicit tool choice only with tools, thinking config, pre-aborted guard, model/contents/config | exact source wire body strings; [shared conversion proof](google-shared.md); no strict/constrained schema rewrite or provider retry wrapper |
| `buildThinkingConfig`, `usesServerManagedThinking` | latest alias omits thinkingConfig for both enabled/disabled paths; uppercase alias and Flash-Lite control cases; original enabled/level/budget requests |
| `isGemini3ProModel`, `isGemini3FlashModel`, `isGemma4Model`, disabled config | unanchored case-insensitive source matching, aliases and Gemma4; prefixed model-name source regression; exact gemini-3.7-flash off→LOW, other Flash off→MINIMAL, Pro LOW, Gemini2 budget0 |
| `getThinkingLevel`, `getGoogleBudget`, `streamSimple` | all four effort levels, Pro/Gemma collapse rules,2.5 Pro/Flash-Lite/Flash budgets/custom/dynamic default, model clamp and off→high; string `thinkingLevelMap` entries override Gemini 3/Gemma 4 levels case-insensitively; direct Simple auth rejects acquisition via Result; base options preserve cwd |
| `stream`: fixed output API, payload replacement, SDK acquisition, start, first responseId, text/thinking switches/signature retention, current-block close | Existing source fixtures and callback rejection matrix; current-pin part boundaries, signature-only parts, finishReason truthiness/EOF, STOP-only toolUse promotion, and promptFeedback-after-usage cases pass; header-only timeout and RetryInfo/prose retry metadata are covered by the e731bb033 slice below. |
| function calls: close current text/thinking, accept provided unique ID, generate for absent/empty/duplicate ID, empty name/args defaults, signature, start/delta/end | existing tool/signature cases plus empty-ID and absent-name regressions; per-module counter is proven in an isolated process, not hidden by timestamp normalization |
| per-chunk finish reason/toolUse override, usage replacement/cost, final close/abort/unknown error/done/catch | full source stream matrices including partial/body/error/abort/usage cases; native push-time snapshots retain approved ownership semantics |
| lazy factory | [shared lazy proof](api-lazy.md), native lazy-wrapper behavior |

VERIFIED: 12 current-source scenarios for Google Generative AI pass within `cargo test -p pi-ai --test suite_core_1 google_api::` (17 tests passed, 2 isolated children ignored); the matrix also includes the Vertex adapter. The source's type-only `ThinkingConfig` cast and custom-budget non-null assertion changes have no Rust runtime behavior. `cargo check`, Clippy, and fmt pass.

## Re-pin e731bb033 — thinking maps, timeout, and retry metadata

VERIFIED: `suite_core_1 differential_google_api::` passed 19 tests with 2 isolated children ignored; `suite_core_2 google_api::` passed 10 native tests. The source differential covers fallback, HIGH and lowercase-medium thinking maps, Studio Gemma 4, RetryInfo/prose retry delays, and preserves absent `retryAfterMs` for frozen response-header cases; the native delayed-fetch test proves 40 ms limits only header acquisition, a 120 ms body completes, and caller abort still reaches the body for both adapters. `cargo clippy -p pi-ai --all-targets -- -D warnings`, `cargo check -p pi-ai`, and `cargo fmt --all -- --check` pass.

**DISCREPANCY preserved:** absent functionCall.name produces a generated ID prefixed `undefined_` while the emitted tool name is empty; the old native empty ID prefix was not frozen behavior.

## Explicit gaps

- The approved [typed-native payload signal row](google-client.md#typed-native-payload-signal-boundary) applies; no new carrier is introduced.
- SDK global base-URL process-env overrides pass the isolated native/source environment child proof. SDK host-version headers, OS/runtime fault shapes, pathological wrong-typed JSON/numeric extremes and unmatched units beyond existing opaque/schema carriers retain the project gap boundary. Arbitrary args that are not objects are excluded by the typed core.

The wire fixture compares body text without JSON/error normalization; only volatile clocks/generated-ID times and host Node version substrings are normalized. A separate process proof compares actual counter domains exactly. [Ledger](../ai-api-repin-proof.md); [SDK scope](google-client.md).
