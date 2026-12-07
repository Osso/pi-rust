# Model catalog generator

Port frozen `packages/ai/scripts/generate-models.ts` at `258073c32` (re-pinned from `4f9e6f8a4`). Native JSON/include artifacts retain the 2026-10-20 representation approval, still pending user review against this pin. [Traceability and historical proof retirement](../porting/traceability/model-catalog-generator.md).

Apply the [direct-provider removal decision](retired-direct-providers.md) before emitting catalogs. Do not restore retired shards, API mappings, or direct provider fetch paths; keep all retained-provider records, including hosted models from retired vendors.

## Required behavior

- [x] Fetch models.dev, NVIDIA NIM when requested by the models.dev data, OpenRouter, and Vercel AI Gateway in source order. Read valid bodies regardless of status; catch failures per source. Transform OpenRouter and Vercel tool models with the source-specific eligibility, modalities, reasoning, prices, and limits (`catalog_matrix_fetch_failures_continue`, `catalog_matrix_http_transforms`).
- [x] Map tool models from each retained models.dev branch: primary providers (including Google aliases, Vertex filters, and Cloudflare routing), regional Z.ai, Hugging Face, Fireworks, NVIDIA, Together, OpenCode and Go, MiniMax, Kimi Coding, Moonshot, and Xiaomi (`catalog_matrix_models_dev_*`, `catalog_matrix_first_source_grouping_and_utf16`).
- [x] Apply the API-, model-, and provider-specific thinking maps and compatibility rules. Keep unrelated metadata and let explicit compatibility values override detected defaults (`catalog_matrix_metadata_*`, `gap_openrouter_gemini_reasoning_metadata`).
- [x] Apply the limit, pricing, API, and compatibility overrides and the MiniMax and OpenCode filters. Add the direct, Codex, and missing-provider supplements without replacing source records (`catalog_matrix_overrides_*`, `catalog_matrix_supplements_*`, `catalog_matrix_first_source_grouping_and_utf16`).
- [x] Retain the first record for each provider and model ID. Preserve source enumeration order before grouping, sort grouped keys by UTF-16 units, and preserve the UTF-16 units in upstream model strings (`catalog_matrix_models_dev_primary`, `catalog_matrix_first_source_grouping_and_utf16`).
- [x] For a reasoning OpenRouter model whose ID begins with `google/gemini-` case-insensitively,
  set `thinkingLevelMap.off` to `null` when its ID matches `gemini-2\.5-pro`,
  `gemini-3(?:\.\d+)?-pro`, `gemini-3\.[5-9]-flash`, or `gemini-4-`. Keep the other map entries
  (`model_catalog_generator_artifacts::gap_openrouter_gemini_reasoning_metadata`).
- [x] Include the explicit `gpt-6.1-terra` Codex supplement with API `openai-codex-responses`,
  provider `openai-codex`, base URL `https://chatgpt.com/backend-api`, reasoning enabled,
  `thinkingLevelMap: { max: "max" }`, text/image input, costs 1/5/0.05/1.25, context 922,000 and
  max output 128,000. Codex metadata processing then adds `xhigh: "xhigh"` and `minimal: "low"`,
  so the final map is `{ max: "max", xhigh: "xhigh", minimal: "low" }`
  (`model_catalog_generator_artifacts::gap_codex_terra_supplement`).
- [x] Match external JSON field uses/defaults/coercions/throws. External HTTP/JSON is not typed-core input. The2026-10-20 custom native receiver/emission TypeError deviation is superseded by2026-10-24 ruling; no schema validation replaces frozen operations. Test consumed malformed fields, not untouched fields.
- [x] Ignore argv like frozen; fetch sequentially, consume HTTP bodies regardless of status, catch each fetch to its frozen empty result and console arguments. Top-level script throws reach console.error without an added failure exit.
- [x] Delete old provider JSON before writing any new provider, then write include glue, then print statistics in frozen order. No transactions, rollback, manifest/timestamp validation, selected-subset hydration or alternate public/JSON-only/data-only modes.
- [x] JSON/include artifacts store evaluated frozen module values, not intermediate raw records: interpolated strings use shared JS ToString followed by string-literal grammar; numeric literal expressions use shared number parsing. No evaluation of injected expressions. Malformed source, nonfinite values without an artifact encoding, and unsupported expressions fail emission explicitly with provider/model/field DISCREPANCY records.
- [x] Preserve UTF-16 upstream. Only interpolated emitted source crosses shared Node UTF-8 encoding, reproducing frozen lone-unit replacement at writeFileSync; escaped JSON fields and escaped string literals retain their evaluated units. Opaque provider/model/API IDs reject lone units explicitly at generator and lossless reader boundaries.
- [x] Never emit an artifact rejected by the typed Model reader. Wrongly-typed materialized literals fail with provider/model/field context (approved gap, 2026-10-24; same typed-field precedent as the 2026-10-22 catalog-cache approval). Reader invalid-record errors stay explicit.

## Implementation

- `crates/pi-ai/src/model_catalog_generator.rs`: injected fetch, native console argument branding, shared CallbackError, HTTP transforms.
- `model_catalog_generator/{models_dev,metadata,catalog,values}.rs`: provider transforms, metadata, source catalog workflow and consumed JSON operations.
- `model_catalog_generator/artifacts.rs`: source-ordered filesystem writes, grouped JSON, include glue.
- `crates/pi-ai/src/bin/generate-models.rs`: explicit maintenance entrypoint; no ordinary runtime refresh.

## Proof scope

The native matrices above are in `crates/pi-ai/tests/model_catalog_generator_artifacts.rs`. They use literal expected records and scripted JSON responses without network access.

Before the direct-provider removal, `generator_repin_{metadata,fetch,catalog,ingress,emission,filesystem,artifacts}` covered the unfiltered generator. That proof included 7,056 ordered metadata cases across 24 providers and seven APIs, evaluated TypeScript artifacts, native materialization, filesystem failures, and the GPT-6.1 Terra supplement. It does not prove the retained-provider projection. See [traceability](../porting/traceability/model-catalog-generator.md). Live refresh is outside the proof scope.

## Out of scope

Live catalog refresh, baseline data mutation, deployment and source runtime/pin changes.
