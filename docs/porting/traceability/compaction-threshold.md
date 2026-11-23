# compaction-threshold.ts

Frozen source: `258073c32`, `packages/coding-agent/src/core/compaction-threshold.ts`.
Rust: `crates/pi-coding-agent-settings/src/core/compaction_threshold.rs`.

| Export / branch | Rust contract | Behavioral proof |
| --- | --- | --- |
| `parseCompactionThresholdTokens(undefined)` | returns `Ok(None)` | token helper differential |
| `parseBackgroundCompactionStartTokens(undefined)` | returns `Ok(None)` | token helper differential |
| positive integer token count | returns the same numeric value | ordinary integer cases for both exports |
| null, zero, negative, fractional, string, boolean, array, or object | `SettingsFailure` with the frozen setting name and JavaScript `String(value)` | direct frozen oracle compares exact result/error for both exports |
| `removedCompactionSettingError` | settings manager reports the removed `thresholdPercent` key at load and keeps it as unknown JSON | native load test and settings-manager persistence differential |

`Number.isInteger` semantics are represented for JSON numbers. Numeric extremes above `2^53` remain a recorded parity gap. The settings manager reads `thresholdTokens`, `backgroundStartTokens`, and `keepRecentMessages`; the old percentage interpretation is removed. See [settings contract](../../specs/settings-manager.md) and [manager traceability](settings-manager.md).
