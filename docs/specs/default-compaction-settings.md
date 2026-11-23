# DEFAULT_COMPACTION_SETTINGS

This specification covers the exported default settings value in `packages/agent-core/src/harness/compaction/compaction.ts` and its package-index export.

## Required source behavior

- Export a mutable object with `enabled: true`, `reserveTokens: 16384`, and `keepRecentMessages: 20`.
- Preserve shared object identity and mutation through the JavaScript package export.

## Rust mapping and open boundary

`pi_agent_core::harness::compaction::DEFAULT_COMPACTION_SETTINGS` and the Rust package exports carry the current field names and initial values. A Rust `const` does not provide the shared mutable object identity or direct JavaScript package export. Do not add unsafe shared mutation or a factory fallback to imitate that shape.

The old runtime probe that reports `keepRecentTokens` is from before the 258073c32 re-pin. It does not describe the current field or value.

## Out of scope

Compaction behavior is defined in [compaction settings](compaction-settings.md) and [compaction index behavior](compaction-index-domain.md). This page covers only the default export value and its identity boundary.
