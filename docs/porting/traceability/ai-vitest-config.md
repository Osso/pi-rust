# ai Vitest config traceability

Source: `packages/ai/vitest.config.ts` at `258073c32`.

GAP (user decision 2026-10-25, revalidated on 2026-11-25): the frozen config enables Vitest globals, the Node environment and a 30-second timeout. It is test-only configuration and is not ported; Rust tests use the existing Cargo harness.

## Re-pin 258073c32 delta

Commit `680ffec32` changes quote style, indentation, trailing commas and the final newline. `globals`, `environment` and `testTimeout` values are unchanged. There is no runtime behavior to port.
