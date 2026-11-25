# image-models traceability

Source: `packages/ai/src/image-models.ts` at `258073c32`.
Rust: `crates/pi-ai/src/image_models.rs`, `crates/pi-ai/src/image_models_generated.rs`, data `crates/pi-ai/data/image-models.json`.
Tests: `crates/pi-ai/tests/image_models.rs` (5 behavioral), `crates/pi-ai/tests/differential_image_models.rs` (full literal catalog, ordered providers/lists, all 42 union lookups and missing sentinels vs pinned TS), and `crates/pi-ai/tests/approved_image_delta.rs` (single/list copy-isolation proof vs pinned TS on Node v26.11.1).

## Representation
- `IMAGE_MODELS` is embedded as the TypeScript-generated JSON (`data/image-models.json`), parsed once through `LazyLock` into `Vec<(provider, Vec<ImagesModel>)>`. `serde_json`'s `preserve_order` keeps the generated provider/model insertion order; `float_roundtrip` keeps cost values bit-identical (for example `0.19999999999999998`).
- The TypeScript registry is a `Map<string, Map<string, ImagesModel>>`; the Rust catalog keeps the same order without a duplicate registry.
- `getImageModel(provider, modelId)` returns `Option<ImagesModel>`. Unknown pairs return `None`, and every hit is an owned deep copy, matching the pinned `structuredClone`.
- `getImageProviders()` → `Vec<&'static str>`; `getImageModels(provider)` → `Vec<ImagesModel>`. Every call returns independent model copies and a fresh list; unknown providers return an empty vector.

## Symbols → proof
| TS | Rust | Test |
|---|---|---|
| `IMAGE_MODELS` registry construction | `image_model_groups` | `openrouter_catalog_is_present_with_generated_values`, differential catalog |
| `getImageModel` copy-on-read | `get_image_model` | `model_lookup_returns_generated_model_and_none_for_missing`, copy-isolation proof, differential lookups |
| `getImageProviders` fresh array | `get_image_providers` | `providers_are_listed_in_catalog_order`, copy-isolation proof, differential |
| `getImageModels` deep-copy list / unknown provider → `[]` | `get_image_models` | `unknown_provider_has_no_models`, copy-isolation proof, differential per-provider lists |
| generated values (names, modalities, baseUrl, costs) | JSON data | `model_lookup_returns_generated_model_and_none_for_missing`, differential |

## Data provenance

[Generated-module traceability](image-models-generated.md) owns the frozen payload, exact hashes and bounded full-record/order proof; [static catalog spec](../../specs/image-catalog.md) defines acceptance.

## Gaps
- None for this helper module. Wrong-typed JavaScript arguments and exotic runtime faults use the standing typed/runtime exclusions.

## Re-pin 258073c32 delta

Commit `26c8050f5` wraps both model getters in `structuredClone`. Rust now returns owned `ImagesModel`/`Vec<ImagesModel>` values instead of immutable static borrows. The current-source oracle mutates the returned name, nested input/output vectors and cost through each getter, then reads both registry views again; native callers perform the same mutations directly on owned results. Provider and model list containers are also mutated independently. Both runtimes preserve all original values.

The former test for the old pin's shared mutable objects was removed: that behavior is no longer in the frozen source. The oracle now imports the common `source-lock.json` module directly and no longer selects the historical approved-delta checkout. [Historical delta record](../deltas/image-getters.json) remains provenance only.
