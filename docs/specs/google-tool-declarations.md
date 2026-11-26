# Google tool declarations

The shared Google converter maps internal tool definitions to Gemini `functionDeclarations`. Frozen source: `packages/ai/src/api/google-shared.ts` at the [source lock](../porting/source-lock.json). The [traceability record](../porting/traceability/google-shared.md) tracks source behavior and proof.

## What it must do

- [ ] Convert string and numeric `const` values in `parametersJsonSchema` to one-value `enum` arrays, including nested object and array schemas.
- [ ] Preserve boolean `const` values, existing `enum` values, property names such as `const`, and the caller's original schema.

## How it works

- [Google shared API traceability](../porting/traceability/google-shared.md)

## Implementation inventory

- `crates/pi-ai/src/api/google_shared.rs` — converts tool declarations and rewrites supported schema constants.

## Tests asserting this spec

- `crates/pi-ai/tests/differential_google_shared.rs::google_const_schemas_match_frozen_conversion` — compares converted declarations and input preservation with the frozen source.
- `oracle/google-shared-oracle.ts` — imports and calls the frozen Google shared module.

## Known gaps (current cycle)

- [ ] Run the frozen-source schema differential before marking the new conversion contract verified.

## Out of scope

Legacy OpenAPI `parameters` sanitization and live Google API requests remain in their existing provider contracts.
