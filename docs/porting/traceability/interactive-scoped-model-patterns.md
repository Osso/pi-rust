# scoped-model-patterns.ts

Source: `coding-agent/src/modes/interactive/scoped-model-patterns.ts` at pin `258073c32`.
Rust: `crates/pi-coding-agent-interactive/src/modes/interactive/scoped_model_patterns.rs`.

| Export / consumer | Rust item | Proof |
|---|---|---|
| `scopedModelId` | `scoped_model_id` | Frozen differential 1/1 verifies provider/id output |
| `createScopedModelPatternMapper` | `create_scoped_model_pattern_mapper` | Frozen differential 1/1 covers null, empty, high/low/off, missing level and unknown IDs |
| selector change callback | `show_models_selector` | `ui_tests::fork_and_model_scope::scoped_models_selector_preserves_thinking_levels_when_toggling_and_saving` passes 1/1; the re-enabled model retains its captured level in session scope |
| selector persist callback | `show_models_selector` → `persist_enabled_models_for_selector` | The same UI test asserts the saved `enabledModels` value is exactly `["faux/faux-1:high"]` |

The mapper captures levels from the scope used to open the selector. Selector IDs remain bare `provider/id` values; the callback mapper restores a suffix only for an ID in that captured scope. It preserves `null` and empty-list results.

Verification: `differential_scoped_model_patterns` passes 1/1; the interactive selector test passes 1/1. `cargo check -p pi-coding-agent-interactive -p pi-coding-agent`, touched-crate Clippy with `-D warnings`, and `cargo fmt --all -- --check` pass. `source-inventory.py` passes: 846 rows, done 537 / gap 23 / partial 10 / todo 276.

Readability: strict standalone `tsgo` check of the oracle passes. `rust-code-analysis-cli` is not installed; manual audit of the changed Rust and TypeScript lines found no readability violations.
