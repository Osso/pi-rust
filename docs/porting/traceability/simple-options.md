# simple-options traceability

Source: `packages/ai/src/api/simple-options.ts`.
Rust: `crates/pi-ai/src/api/simple_options.rs`.
Tests: module unit tests plus `streamSimple` paths in the Responses/Azure/Completions differential suites.

## Symbols → proof
| TS | Rust | Test |
|---|---|---|
| `CONTEXT_SAFETY_TOKENS`, `MIN_MAX_TOKENS` | constants | `context_clamp_reserves_safety_tokens` |
| `clampMaxTokensToContext` | `clamp_max_tokens_to_context` | same |
| `buildBaseOptions` | `build_base_options` | `base_options_drop_old_sampling_params`; whole frozen field-selection/context/key-precedence differential; streamSimple scenarios |
| `MIN_ANSWER_TOKENS` | `MIN_ANSWER_TOKENS` | `thinking_budget_leaves_answer_room` |
| `clampReasoning` | `clamp_reasoning` | `reasoning_clamps_extended_levels_to_high`; differential clamp matrix |
| `adjustMaxTokensForThinking` | `adjust_max_tokens_for_thinking` | `thinking_budget_leaves_answer_room`; 168-case budget differential |
| `ThinkingLevel` → `ModelThinkingLevel` | `model_thinking_level` | streamSimple scenarios |

## Representation
- `SimpleStreamOptions` carries the base `StreamOptions`; `build_base_options` rebuilds a `StreamOptions` with only the TypeScript-listed fields (API-specific extras are dropped, matching the object literal).
- Frozen 4f9e6f8a4 does not forward or merge `samplingParams`. The former builder merge is removed. `cwd` is forwarded, including when an explicit API key overrides the caller key; the final caller API key is kept even when empty.

## Common-pin audit (2026-10-25)

Whole module compared with unmodified 4f9e6f8a4: context-window disabled/enabled, safety reserve and minimum, default/explicit fractional ceiling, every reasoning level, default/custom/zero budgets, explicit/absent caller cap and answer reserve. `differential_simple_options` covers 45 base-option cases and 168 budget cases plus all clamp levels. Genuine RED: old samplingParams appeared in the base output. All listed pass-through fields match the source object literal; existing callback behavior is exercised by provider streamSimple differentials. This common-pin proof predates the new `onDiagnostic` pass-through.

## Re-pin audit (2026-11-24)

VERIFIED (pinned source and Rust implementation): the 258073c32 source removes `clampStandardReasoningLevel`, and Rust no longer exports that helper. VERIFIED (current-pin differential scenarios 100–101): OpenAI Completions `streamSimple` emits mapped `max` and `ultra` directly and omits `off`. INFERRED (source signature and Rust enum): the source's `clampReasoning(...) ?? "minimal"` guard has no additional typed Rust input because Rust `ThinkingLevel` excludes undefined and `off`.

VERIFIED (pinned source and Rust implementation): `buildBaseOptions` forwards `onDiagnostic`, and `build_base_options` copies it into `StreamOptions`; the current-pin simple-stream differential observes the provider-attempt event through that pass-through. INFERRED (source spread/nullish logic and Rust `Option<f64>`): explicit JavaScript `undefined` in a custom budget field overwrites that level's default and falls back to the minimal budget in TypeScript, while Rust treats the field like omission and uses that level's default. This budget representation gap remains.

VERIFIED (2026-11-25): `cargo test -p pi-ai --lib api::simple_options::` passed 4/4, and `cargo test -p pi-ai --test suite_core_1 differential_simple_options::` passed 2/2 against the common-pin oracle on Node v26.11.1. Direct-current `max`/`ultra` and diagnostic pass-through cases are in the Codex differential. The simple-stream diagnostic pass-through also passed within the 48/48 Codex current-pin differential. Logs are under `/tmp/pi-rust-repin2/ai-core4/`.

## Gaps
- `undefined` versus absent is represented as `None`; both are omitted from request bodies. This also means Rust cannot distinguish an explicit JavaScript `undefined` budget field from an omitted field.

## Re-pin delta (e731bb033)

`clampMaxTokensToContext` uses `max(4,096, ceil(input × 0.15))` as its margin. If that margin leaves less than 32,768 output tokens, it falls back to at most 32,768 tokens after the fixed 4,096-token reserve, then clamps at a minimum of one. Native tests cover the seven frozen clamp cases and the 3.5-character estimator interaction; the base-options differential compares the updated result with the pinned source.
