# model-search.ts

Source: `coding-agent/src/modes/interactive/model-search.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/model_search.rs`

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `listSelectableModels` | `list_selectable_models` | No scope returns registry available models; non-empty scope preserves scoped values/order and omits disabled provider/model pairs; `/model` completion and exact lookup parity: `model_completions_and_exact_lookup_share_selectable_models` passes 1/1, and `viewed_child_candidates_preserve_target_errors_before_registry_catch` passes 1/1 with its oracle registry updated for the new API |
| `ModelSearchItem` | `ModelSearchItem` | differential (`modelSearch`) |
| candidates `[id, provider/id, provider id]` | `get_model_search_candidates` | differential |
| truthy `name` appends the display name | `name.is_empty()` guard | candidate-order differential (empty name excluded) |

Re-pin Clippy: `cargo clippy -p pi-coding-agent-ui --all-targets -- -D warnings` and `cargo clippy -p pi-coding-agent-interactive --all-targets -- -D warnings` pass.


Discrepancy (faithful): the source's `if (name)` drops an empty display name; the first Rust implementation appended it and the differential test caught the mismatch.
