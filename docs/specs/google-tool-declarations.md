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

- `crates/pi-ai/tests/differential_google_shared.rs::google_const_schemas_match_frozen_conversion` — compares the full serialized conversion output, including key order, with the pinned TypeScript converter. It also checks that the native caller's complete `Tool.parameters` stays unchanged, including key order.
- `crates/pi-ai/tests/google_shared.rs::json_schema_parameters_keep_their_meta_keys` — independently checks the native caller's `Tool.parameters` integrity for a schema with metadata keys.
- `crates/pi-ai/tests/differential_google_api.rs::google_tool_const_rewrite_preserves_frozen_wire_key_order` — compares complete Studio and Vertex request bodies, including key order, for schemas with rewritten constants.
- `oracle/google-shared-oracle.ts` — imports and calls the pinned TypeScript Google shared module.

## Known gaps (current cycle)

None in this scoped schema-conversion contract.

## Out of scope

Legacy OpenAPI `parameters` sanitization and live Google API requests remain in their existing provider contracts.
