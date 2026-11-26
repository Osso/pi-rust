# AI context overflow classification

This feature classifies provider errors and completed usage that mean the model input exceeded a context or request-size limit. The source is `packages/ai/src/utils/overflow.ts`. See [traceability](../porting/traceability/overflow.md) for the source-to-Rust map.

## What it must do

- [x] Match the pinned provider context-overflow phrases and the accepted HTTP 413 request-size formats.
- [x] Treat bodyless 400/413 errors as overflow only for Cerebras.
- [x] Do not classify rate limits or service-unavailable errors as overflow when they overlap an overflow phrase.
- [x] Detect silent overflow when input plus cache-read and cache-write tokens exceed the context window.
- [x] Detect a length stop with zero output when input fills at least 99% of the context window.

## How it works

- [Overflow traceability](../porting/traceability/overflow.md)
- [Provider restriction recovery](provider-restriction-recovery.md)

## Implementation inventory

- `crates/pi-ai/src/utils/overflow.rs` — ordered patterns and usage-based classification.

## Tests asserting this spec

- `crates/pi-ai/tests/overflow.rs` — native provider, status, and usage cases.
- `crates/pi-ai/tests/differential_overflow.rs` — current-pin decisions and ordered pattern comparisons.

## Known gaps (current cycle)

None for the approved typed input boundary.

## Out of scope

Malformed JavaScript runtime message shapes and numeric extremes follow the project parity gap policy.
