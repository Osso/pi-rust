# Provider identifiers

Provider IDs are open strings. The built-in provider factories define which adapters Pi loads.

## What it must do

- [x] Continue accepting arbitrary custom `ProviderId` strings.
- [x] Remove source-absent Radius provider/config and coding-agent constant/export consumers; retain real orchestrator Radius coordination.

## How it works

- [Compiler-API proof and outside-consumer audit](../porting/traceability/radius-config.md)

## Implementation inventory

- `crates/pi-ai/src/types.rs`: provider IDs use `String`.
- `crates/pi-ai/src/providers/mod.rs`, `crates/pi-coding-agent-core/src/core/mod.rs`: no old Radius config/constant exports.

## Tests asserting this spec

- `crates/pi-ai/tests/providers.rs`: actual builtin factories, no removed providers.

- `crates/pi-coding-agent/tests/{core_constants,model_resolver}.rs` — constants and custom provider IDs.

## Known gaps (current cycle)


Whole model-generator re-port is a separate approved slice; this contract does not promote its catalog synthesis.

## Out of scope

- Orchestrator Radius coordination is unrelated and remains supported.
- Whole types.ts revalidation beyond KnownProvider: separate source row.
