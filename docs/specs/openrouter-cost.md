# OpenRouter reported usage cost

This feature applies OpenRouter-reported billing totals to streamed OpenAI-compatible usage. The source is `packages/ai/src/utils/openrouter-cost.ts`, called by `packages/ai/src/api/openai-completions.ts`. See [traceability](../porting/traceability/openrouter-cost.md) for the source-to-Rust map.

## What it must do

- [x] Use the reported OpenRouter cost for non-BYOK usage on an OpenRouter provider or URL.
- [x] For BYOK usage, add a valid upstream inference total when supplied. If it is absent or null, add valid prompt and completion costs; if it is present but invalid, keep the catalog total.
- [x] Preserve catalog-derived cost totals when the report is missing or has invalid negative costs.
- [x] Change only `usage.cost.total`; keep input, output, cache, and token fields unchanged.
- [x] Apply accounting only when the provider is `openrouter` or the base URL contains `openrouter.ai`.

## How it works

- [OpenRouter cost traceability](../porting/traceability/openrouter-cost.md)
- [OpenAI Completions traceability](../porting/traceability/openai-completions.md)

## Implementation inventory

- `crates/pi-ai/src/utils/openrouter_cost.rs` — reported-cost selection and validation.
- `crates/pi-ai/src/api/openai_completions.rs` — applies reported accounting to streamed usage.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_openai_completions.rs` — current-pin non-BYOK, BYOK, component-cost, fallback, provider/URL selection, and reasoning-token cases.

## Known gaps (current cycle)

None for valid JSON accounting values.

## Out of scope

Wrong-typed JavaScript runtime fields and numeric extremes follow the project parity gap policy.
