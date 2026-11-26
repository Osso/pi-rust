# AI simple-stream options

This feature turns `SimpleStreamOptions` into the base provider options and limits requested output to the available context. The source is `packages/ai/src/api/simple-options.ts`. See [traceability](../porting/traceability/simple-options.md) for the source-to-Rust map.

## What it must do

- [x] When `contextWindow` is non-positive, return at least one requested output token without applying a context estimate.
- [x] For a positive window, estimate input tokens, reserve the greater of 4,096 tokens or 15% of the input rounded up, then clamp output to the remaining room.
- [x] If the proportional reserve leaves less than 32,768 output tokens, use at most 32,768 after the fixed 4,096-token reserve. Never return less than one token.
- [x] Keep the model or caller output limit when it fits within the calculated room.
- [x] Build base options from the frozen listed fields and omit API-specific extras from the base object.

## How it works

- [Simple-options traceability](../porting/traceability/simple-options.md)
- [Simple-options system note](../wiki/systems/simple-options.md)

## Implementation inventory

- `crates/pi-ai/src/api/simple_options.rs` — base option projection and context clamp.

## Tests asserting this spec

- `crates/pi-ai/tests/simple_options.rs` — proportional margin and boundary behavior.
- `crates/pi-ai/tests/differential_simple_options.rs` — pinned base-option and clamp comparison.
- `crates/pi-ai/tests/estimate.rs` — 3.5-unit estimate used by the clamp.

## Known gaps (current cycle)

None for the typed input surface.

## Out of scope

The native `Option` budget representation does not distinguish explicit JavaScript `undefined` from an absent budget field. This remains a recorded input-representation gap.
