# Known provider literals

Frozen `packages/ai/src/types.ts:32–68` exports KnownProvider as an ordered string-literal union. Native public data is `crates/pi-ai/src/types.rs::KNOWN_PROVIDERS`.

## What it must do

- [x] Continue accepting arbitrary custom ProviderId strings; removal from KnownProvider is not an API-adapter ban.
- [x] Remove source-absent Radius provider/config and coding-agent constant/export consumers; retain real orchestrator Radius coordination.
- [x] Retain 33 of the 36 frozen literals in source order, including `openai-codex-team`. Omit the three direct built-ins named in the [removal decision](retired-direct-providers.md). Azure, Radius, Baseten, and Qwen have no frozen provider literals.

## How it works

- [Compiler-API proof and outside-consumer audit](../porting/traceability/radius-config.md)

## Implementation inventory

- `crates/pi-ai/src/types.rs`: known literal list; ProviderId remains String.
- `crates/pi-ai/src/providers/mod.rs`, `crates/pi-coding-agent-core/src/core/mod.rs`: no old Radius config/constant exports.

## Tests asserting this spec

- `crates/pi-ai/tests/providers.rs`: actual builtin factories, no removed providers.

- `crates/pi-coding-agent/tests/{core_constants,model_resolver}.rs` — constants and custom provider IDs.
- `crates/pi-ai/tests/providers.rs::known_provider_literals_preserve_source_order_and_membership` — all 33 literal IDs in exact order.

## Known gaps (current cycle)


Whole model-generator re-port is a separate approved slice; this contract does not promote its catalog synthesis.

## Out of scope

- Orchestrator Radius coordination is unrelated and remains supported.
- Whole types.ts revalidation beyond KnownProvider: separate source row.
