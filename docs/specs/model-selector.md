# Model selector

Common-pin `components/model-selector.ts` selects a model from the actual refreshed ModelRegistry. [Implementation and authority map](../porting/traceability/interactive-model-selector.md).

## What it must do

- [x] Refresh synchronously on construction, capture load errors, then publish models/request render asynchronously.
- [x] Refresh scoped model metadata by provider/id; omit missing or disabled entries; sort current model first and otherwise stably by provider.
- [x] Retain selected index under filtering with source min-clamping; rank exact trimmed, case-insensitive provider/id queries ahead of fuzzy ties; support all/scoped toggles, wrapping arrows, empty-list guards and callback-only selection/cancel.
- [x] Render the exact ten-row window, scroll count, current checkmark, error/no-match/model-name branches and raw UTF-16 display names.
- [x] Preserve actual inherited Container children and live focused Input, including direct submit and clear-before-load lifecycle.
- [x] When the models finish loading, filter by the search input's current value, so text typed before the load completes still filters the list (`ui_tests_models::model_selector_applies_query_typed_before_models_load`).
- [x] Catch actual registry getAvailable failures from the Vertex ADC home lookup and show their original message without clearing unrelated configuration.
- [x] `/model` auto-selects only an exact model reference; other text opens this actual selector with the captured search input, not a generic list.
- [x] Host Enter selects the highlighted model, displays `Model: <id>` and restores the draft editor text. Escape restores the draft without changing the model or displaying a selection status.
- [x] Candidate target errors escape before registry catch with native identity/properties; selector selection re-resolves the target after mounting.
- [x] Model cycling (Ctrl+P, RPC `cycle_model`) selects the model registry's current definition of each scoped model, so a `/reload` that changes models.json (for example thinking levels) applies to cycled models; the scope's explicit `:level` is kept (`agent_session::cycle_model_selects_the_current_registry_definition_of_a_scoped_model`).

## How it works

- [Traceability](../porting/traceability/interactive-model-selector.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/model_selector.rs` — selector, mounted children and deferred registry snapshot.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/model_selector.rs` — native registry scenarios, including exact provider/id ranking.
- `interactive_mode::ui_tests_models::model_cycle_routes_to_live_target_and_reports_unavailable_child` — seven native cases: missing/core-only child errors with raw UTF-16 agent ID, live child with zero/one/two scoped models, and main-session cycling with zero/two scoped models.
- `interactive_mode::ui_tests_models::model_command_distinguishes_exact_refs_from_selector_search` — case-insensitive bare and qualified references, empty/fuzzy/missing queries, arrow navigation, Enter/Escape, selection status and restored draft.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::gap_interactive_model_candidate_target_errors_preserve_identity` — candidate target TypeError, message, code and source reach command caller.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::gap_interactive_model_selector_resolves_current_target_on_enter` — selector mounted on child but Enter updates main after target changes.

## Historical integration evidence

- [x] Viewed-child cycling resolves a live interactive target; absent/core-only targets fail explicitly without mutating main.
- [x] Viewed-child model candidates, exact selection and selector callbacks use the live target; main post-binds the first-party resolver.
- [x] Successful child mutation refreshes both footer consumers using persisted > published > transcript model/thinking precedence; metadata read failures remain explicit.
- Prior `app.model.select` Ctrl+L dispatch comparison was removed in 5885d8c56. The current command/selector tests above do not assert the Ctrl+L binding.

## Out of scope

Network catalog refresh, settings persistence and old refresh-status rows are absent from frozen; no alternate implementation is retained. Parent owns final workspace gates.
