# Coding-agent core barrel

The pinned `packages/coding-agent/src/core/index.ts` defines the public `core` import surface. This spec records the root export contract and links to the [porting map](../porting/traceability/core-index.md).

## What it must do

- [ ] Re-export `AgentSettledEvent` from `pi_coding_agent::core` as the same type available under `core::extensions`.

## How it works

See the [core barrel traceability map](../porting/traceability/core-index.md) and [re-pin proof](../porting/ext-api-repin-proof.md).

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/mod.rs` — root `core` re-exports.
- `crates/pi-coding-agent/tests/extension_session_read_view.rs` — public import compile proof.

## Tests asserting this spec

- `extension_session_read_view::core_and_sdk_barrels_forward_frozen_public_contracts`

## Known gaps (current cycle)

- [ ] Verify the newly added root import against the current source pin.

## Out of scope

- No standalone carrier is added for erased `AgentCommandResult`; the existing native result enums remain the representation.
