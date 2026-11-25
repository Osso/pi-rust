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

## Re-pin audit: `4f9e6f8a4` to `258073c32`

VERIFIED: the pin replaces `parseCompactionThresholdPercent` with positive-integer token parsers for `thresholdTokens` and `backgroundStartTokens`, and adds `removedCompactionSettingError` for the old `thresholdPercent` key. Rust maps the parsers in `crates/pi-coding-agent-settings/src/core/compaction_threshold.rs` and reports the removed key while retaining it as unknown JSON in `settings_manager.rs`.

VERIFIED: the Rust implementation matches the current source for missing, positive integer, null, zero, negative, fractional, string, boolean, array, and object inputs. The JSON boundary excludes non-JSON `Number.isInteger` extremes; values above `2^53` remain the recorded gap.

## Current pinned proof

- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_4 settings_manager::compaction_token_settings_match_json_value_contract` passed 1/1; log: `/tmp/pi-rust-repin2/session-rt5/threshold-native-values.log`.
- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_4 settings_manager::removed_compaction_percentage_is_reported_on_load` passed 1/1; log: `/tmp/pi-rust-repin2/session-rt5/threshold-native-removed-key.log`.
- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_2 differential_settings_manager::compaction_threshold_helper_matches_frozen_typescript` passed 1/1 with Node v26.11.1; log: `/tmp/pi-rust-repin2/session-rt5/threshold-helper-current-pin.log`.
- VERIFIED: the current-source settings-manager differential, including removed-key preservation, passed 1/1; log: `/tmp/pi-rust-repin2/session-rt5/threshold-settings-current-pin.log`.
- VERIFIED: the current-source bidirectional stale-writer/unknown-field persistence differential passed 1/1; log: `/tmp/pi-rust-repin2/session-rt5/threshold-persistence-current-pin.log`.
- VERIFIED: `cargo clippy -p pi-coding-agent-settings --all-targets -- -D warnings` passed; log: `/tmp/pi-rust-repin2/session-rt5/threshold-clippy.log`.
