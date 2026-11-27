# model-search.ts

Source: `coding-agent/src/modes/interactive/model-search.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/model_search.rs`

## Existing candidate behavior

VERIFIED: `getModelSearchCandidates` checks the model ID, `provider/id`, `provider id`, then a truthy display name. `differential_interactive_components::interactive_leaf_helpers_match_the_pinned_typescript_source` covers candidate text and the empty-name case.

## Re-pin e731bb033

VERIFIED: For non-empty scopes, `listSelectableModels` now resolves each provider/ID through the registry, skips missing and disabled models, and returns the registry's current model value in scope order. Native `list_selectable_models` does the same. `model_completions_and_exact_lookup_share_selectable_models` passes 1/1; it proves a stale scoped name refreshes and an unknown scoped model no longer appears in completions or exact lookup. The frozen disabled-model case remains covered.

VERIFIED: `searchModels` keeps fuzzy ranking except that a trimmed, case-insensitive exact `provider/id` reference moves to the first result. Native `search_models` implements this order, and `/model` argument completions now use it. `model_argument_completions_promote_the_exact_provider_reference` passes 1/1. The frozen-source differential covers exact provider/ID, case-insensitive exact provider/ID, and partial queries; the focused leaf-helper test passes 1/1.

Clippy passes for `pi-coding-agent-ui`, `pi-coding-agent-interactive`, and `pi-coding-agent`.
