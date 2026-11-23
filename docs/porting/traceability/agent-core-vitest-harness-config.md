# agent-core harness Vitest configuration

Frozen `4f9e6f8a4`, `packages/agent-core/vitest.harness.config.ts:1–28` fully compared.
Default config only: Node test globals/timeout, harness test selection, V8 coverage selection/reporters/output path and AI source aliases. No product/runtime behavior.

**Gap:** JS-toolchain configuration is not ported. User-approved 2026-10-20 waiver was revalidated for config-only files in the Q9 continuation instructions (2026-10-22). Cargo owns native tests; no TypeScript config fallback.

## Re-pin 258073c32

- VERIFIED: the only source delta removes `coverage.all: true`; Node globals, timeout, harness test selection, V8 coverage paths/reporters, and AI source aliases are unchanged.
- INFERRED: this changes only JS coverage collection and does not change product runtime behavior.
- GAP: keep this config-only JS-toolchain row out of the Rust port; the prior waiver remains pending user review and is not new-pin parity evidence.
