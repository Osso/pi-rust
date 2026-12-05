# Static generated image catalog

The bounded catalog contract is the complete `IMAGE_MODELS` literal exported by `packages/ai/src/image-models.generated.ts` at the [common source pin](../porting/source-lock.json). [Traceability and provenance](../porting/traceability/image-models-generated.md) distinguish this finite data proof from runtime provider API parity.

## What it must do

- [x] Preserve provider/model insertion order and membership through static lists and lookups.
- [x] Static OpenRouter provider catalog consumption preserves all full records in source order, without invoking auth, refresh or generation.

## How it works

- [Generated catalog traceability](../porting/traceability/image-models-generated.md).
- [Existing static helper representation and copy semantics](../porting/traceability/image-models.md).

## Implementation inventory

- `crates/pi-ai/data/image-models.json`: whole serialized frozen literal.
- `crates/pi-ai/src/image_models_generated.rs`: unchanged ordered embedded-data loader.
- `crates/pi-ai/src/image_models.rs`: owned copy-on-read lookup/list helpers.
- `crates/pi-ai/src/providers/openrouter_images.rs`: static catalog consumer; whole provider parity is not claimed.

## Tests asserting this spec

- `crates/pi-ai/tests/image_models.rs`: selected names, modalities, prices and missing-model/provider lookups.
- `crates/pi-ai/tests/openrouter_images_provider.rs`: static provider/collection catalog equality.

## Known gaps (current cycle)

- [ ] Preserve every record and field (including optional-field absence and exact floating-point values), with no supplements or source-absent records — no automated test since the TS oracle removal.
- [ ] Return full matching records for all source IDs and absence for all seven removed native-only IDs; missing provider/model sentinels return absence/empty lists — no automated test since the TS oracle removal.
- [ ] Single-model and model-list getters return independent copies; caller mutations cannot change later getter results or the embedded catalog — no automated test since the TS oracle removal.

## Out of scope

- Runtime provider/auth/refresh/network behavior, arbitrary catalog generation inputs, invalid JavaScript inputs, chat catalogs and model/API redesign: separate contracts, not generated-literal data.
