# Enumerable AgentTool metadata in AI contexts

AgentTool values structurally extend AI Tool. Their enumerable label and optional executionMode survive whole-object JSON serialization and affect token estimates. Source ownership and consumer audit: [AI types traceability](../porting/traceability/ai-types.md#enumerable-agenttool-metadata).

## What it must do

- [x] Retain optional native UTF-16 labels and execution modes when whole contexts are serialized.
- [x] Serialize present fields in order: name, label, description, parameters, executionMode; omit absent metadata and function-valued hooks.
- [x] Include labels, execution modes and unpaired label units in Faux input usage and estimateContextTokens.
- [x] Keep metadata out of provider adapters that explicitly map tool fields.
- [x] Populate the provider's `context.tools` with name, label, description, parameters and executionMode, including sequential tool mode.

## How it works

- [Consumer/representation audit](../porting/traceability/ai-types.md#enumerable-agenttool-metadata).

## Implementation inventory

- `crates/pi-ai/src/types.rs`: optional native metadata carriers and constructor absence.
- Existing whole-Tool serializers in Faux, estimate and proxy consume the retained fields without alternate paths.

## Tests asserting this spec

- `crates/pi-agent-core/tests/proxy.rs::proxy_stream_preserves_utf16_deltas_arguments_and_request_context`: request context retains unpaired UTF-16 label units and execution mode.

- `crates/pi-ai/tests/faux_provider.rs::tool_metadata_and_lossless_description_reach_whole_tool_consumers` — checks exact serialized keys and order, absent fields and literal token counts.
- `crates/pi-ai/tests/lossless_content.rs::retained_chat_request_bodies_preserve_tool_description_but_omit_metadata` — checks absence of metadata in each of the six retained API request bodies.
- `crates/pi-agent-core/tests/agent_loop.rs::agent_populates_provider_context_with_sequential_tool_metadata` — checks exact provider-context tool serialization with sequential mode and a configured hook.

## Out of scope

Arbitrary undeclared tool properties, function serialization, execution scheduling and unrelated schema/description representation changes. The audit found only label/executionMode as serializable declared AgentTool extras; no generic flattened metadata bag is added.
