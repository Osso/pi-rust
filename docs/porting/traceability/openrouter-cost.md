# OpenRouter reported usage cost

Pinned source: `packages/ai/src/utils/openrouter-cost.ts` at [source lock](../source-lock.json), called from `packages/ai/src/api/openai-completions.ts`.
Rust: `crates/pi-ai/src/utils/openrouter_cost.rs`, applied by `crates/pi-ai/src/api/openai_completions.rs`.

| Source branch | Rust mapping | Proof |
|---|---|---|
| Provider is `openrouter` or base URL contains `openrouter.ai` | `apply_openrouter_reported_cost` selection | `repin_usage_accounting_matches_the_frozen_provider_stream` verifies provider and URL selection and rejects a non-OpenRouter model/URL |
| Reported cost is finite and nonnegative | `valid_cost` | Current-source stream cases verify valid reported totals and negative-cost rejection |
| `is_byok === false` | Replace only `usage.cost.total` with reported cost | Current-source non-BYOK case |
| `is_byok === true`, upstream total is present | Add upstream total to OpenRouter cost | Current-source BYOK case |
| Upstream total is absent or null | Add valid prompt and completion cost components | Current-source component-cost case |
| Upstream total is present but invalid | Do not use component costs; keep catalog total | Current-source negative upstream-total case |
| Missing/incomplete accounting | Keep catalog-derived total | Current-source missing-accounting and invalid-cost cases |
| Input/output/cache cost components and token fields | Unchanged | Full serialized assistant result is compared with the pinned source for every stream scenario |

Tests use scripted SSE responses. They do not contact providers or read live credentials.

## Gaps

Wrong-typed JSON fields and numeric extremes follow the approved project parity gap. No new dependency or public API was added.