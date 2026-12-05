# Image content properties

Frozen `ai/src/types.ts:363–367` declares `type`, `data`, and `mimeType`. Message and session paths retain the image object, including unknown properties.

## Requirements

- [x] Preserve images through RPC prompt/get_messages and native session append/load.
- Store the known fields once in typed `ImageContent` fields. Reuse the public `ModelProperties` decode/serialization/order authority for unknown properties and original key order.
- Preserve unknown nested keys and values with exact UTF-16 units. Preserve native nonfinite numbers until JSON serialization, which emits null.
- Serialize current known-field values after mutation in their original positions, without stale duplicate values.

## Proof

- `crates/pi-coding-agent/tests/print_mode_wire.rs::rpc_prompt_get_messages_keeps_image_unknown_values_and_order`: exact image serialization after RPC prompt and get_messages.
- `crates/pi-coding-agent/tests/print_mode_wire.rs::image_properties_cross_session_append_and_reload`: exact image serialization after repeated session append and reload.
- `crates/pi-ai/tests/image_content_properties.rs`: native Infinity before JSON output.

## Known gaps

- [ ] Preserve original key order, nested UTF-16, and current known-field values after mutation — RPC and session tests verify original key order and nested UTF-16, but do not mutate known fields.
- [ ] Keep unknown image properties out of explicit provider payload mappings — no automated test since the TS oracle removal.

## Boundaries

Existing typed runtime-input exclusions and opaque-scalar rejection for image data/mimeType remain unchanged. No provider protocol behavior, dependencies or fallback representation is added. [Carrier authority](model-json-properties.md), [RPC mapping](../porting/traceability/rpc-mode.md), [AI type mapping](../porting/traceability/ai-types.md).
