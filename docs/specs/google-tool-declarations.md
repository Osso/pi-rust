# Google tool declarations

The shared Google converter maps internal tool definitions to Gemini `functionDeclarations`. Frozen source: `packages/ai/src/api/google-shared.ts` at the [source lock](../porting/source-lock.json). The [traceability record](../porting/traceability/google-shared.md) tracks source behavior and proof.

## What it must do

- [x] Convert string and numeric `const` values in `parametersJsonSchema` to one-value `enum` arrays, including nested object and array schemas.
- [x] Preserve boolean `const` values, existing `enum` values, property names such as `const`, and the caller's original schema.

## How it works

- [Google shared API traceability](../porting/traceability/google-shared.md)

## Implementation inventory

- `crates/pi-ai/src/api/google_shared.rs` — converts tool declarations and rewrites supported schema constants.

## Tests asserting this spec

- `crates/pi-ai/tests/google_shared.rs::json_schema_parameters_keep_their_meta_keys` — independently checks the native caller's `Tool.parameters` integrity for a schema with metadata keys.

- `crates/pi-ai/tests/google_shared.rs::json_schema_const_conversion_preserves_other_keywords_and_original` — checks nested constant conversion, unaffected schema entries and the unchanged caller schema.

## Out of scope

Legacy OpenAPI `parameters` sanitization and live Google API requests remain in their existing provider contracts.
