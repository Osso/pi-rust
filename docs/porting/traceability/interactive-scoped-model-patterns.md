# scoped-model-patterns.ts

Source: `coding-agent/src/modes/interactive/scoped-model-patterns.ts` at pin `258073c32`.
Rust: `crates/pi-coding-agent-interactive/src/modes/interactive/scoped_model_patterns.rs`.

| Export / consumer | Rust item | Proof |
|---|---|---|
| `scopedModelId` | `scoped_model_id` | Pending frozen differential |
| `createScopedModelPatternMapper` | `create_scoped_model_pattern_mapper` | Pending frozen differential for null, empty, known-level, missing-level, and unknown IDs |
| selector change callback | `show_models_selector` | Pending UI test for a toggle cycle retaining the captured level |
| selector persist callback | `show_models_selector` → `persist_enabled_models_for_selector` | Pending settings-file test for the saved thinking suffix |

The mapper captures levels from the scope used to open the selector. Selector IDs remain bare `provider/id` values; the callback mapper restores a suffix only for an ID in that captured scope. It preserves `null` and empty-list results.

Status: implementation and focused tests are present; verification is pending.
