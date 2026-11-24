# model-search.ts

Source: `coding-agent/src/modes/interactive/model-search.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/model_search.rs`

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `listSelectableModels` | `list_selectable_models` | Re-pin helper: no scope returns registry available models; non-empty scope preserves scoped model values and order while omitting disabled provider/model pairs; proof is shared with interactive `/model` completion and exact lookup |
| `ModelSearchItem` | `ModelSearchItem` | differential (`modelSearch`) |
| candidates `[id, provider/id, provider id]` | `get_model_search_candidates` | differential |
| truthy `name` appends the display name | `name.is_empty()` guard | differential (empty name excluded) |

Discrepancy (faithful): the source's `if (name)` drops an empty display name; the first Rust implementation appended it and the differential test caught the mismatch.
