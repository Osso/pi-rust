# DEFAULT_COMPACTION_SETTINGS traceability

Pinned source: `packages/agent-core/src/harness/compaction/compaction.ts` and `packages/agent-core/src/index.ts` at `258073c32`.

| Source | Observable contract | Rust status |
|---|---|---|
| `CompactionSettings` and `DEFAULT_COMPACTION_SETTINGS` | Mutable object with `enabled: true`, `reserveTokens: 16384`, `keepRecentMessages: 20`; package index exports the object | `pi_agent_core::harness::compaction::DEFAULT_COMPACTION_SETTINGS` and Rust index exports carry the same field names and values; `compaction::default_compaction_settings_match_the_source_values` verifies the value |
| Package export | Callers can mutate and observe the same object identity | Not represented by the Rust `const` API; no factory or unsafe mutable global is added |

## Evidence boundary

The old `/tmp/pi-rust-default-compaction-settings-probe.out` used the pre-repin `keepRecentTokens` field. Do not use its `null` result as evidence for the 258073c32 source. Current field names and values come from the pinned source and the focused Rust value test.

## Open discrepancy

Rust matches the current default value but does not model a shared mutable JavaScript object or direct package-level JavaScript export. See [spec](../../specs/default-compaction-settings.md).
