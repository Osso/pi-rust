# Chat catalog literals

Source: `packages/ai/src/models.generated.ts` and its 36 imported `providers/*.models.ts` at [the common pin](../porting/source-lock.json). The native catalog is the ordered projection defined by the [direct-provider removal decision](retired-direct-providers.md).

- From the 36 providers and 1,062 source records, retain 33 providers and 898 records. Exclude the 106 Amazon Bedrock, 28 GitHub Copilot, and 30 direct Mistral records. No Azure provider shard exists at this pin. Preserve all retained provider and model keys, enumeration order, values, absent optional fields, and nested arrays/maps. Do not filter by model ID or maker.
- Enumerate provider keys and model values directly; lookup uses the literal model key. Missing provider/model returns empty/None. No factories, network generators, old-only catalogs, supplements, or alternate data sources participate in lookup.
- Native `Model` must roundtrip every retained source model without loss. Catalog costs have four rates; Usage long-write fields do not add catalog rates.
- Operational Codex aliases use the default catalog and rewrite `provider`; they must not replace distinct public literal GC/Team catalogs. Default, GC, and Team each retain 11 records. This slice does not establish whole factory or mutable-alias parity.
- OpenRouter retains all 271 records. Its mandatory-reasoning Gemini records preserve `thinkingLevelMap.off = null`; the adapter omits default `reasoning` for those records and sends `reasoning.effort = "none"` for models that allow off.
- Test-only provenance uses exact source-file SHA-256 hashes for the pinned input and native payload hashes for the retained artifacts. The full pinned export is the source oracle; compare native data with the retained projection, not with native output as an expected fixture. Do not invent a generation timestamp or add a source-absent data-URL API.

The built-in chat factory list follows the same provider selection and source order as frozen `providers/all.ts`. This inventory contract does not prove factory, protocol, auth, or mutable alias behavior. The [catalog generator](model-catalog-generator.md) must not restore retired provider artifacts. Image catalogs are unchanged.

[Traceability](../porting/traceability/providers-models.md) preserves the historical whole-export and provenance proof. It does not establish post-removal proof.
