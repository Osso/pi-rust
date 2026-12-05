# Model selector

Common-pin `components/model-selector.ts` selects a model from the actual refreshed ModelRegistry. [Implementation and authority map](../porting/traceability/interactive-model-selector.md).

## What it must do

- [x] Refresh synchronously on construction, capture load errors, then publish models/request render asynchronously.
- [x] Refresh scoped model metadata by provider/id; omit missing or disabled entries; sort current model first and otherwise stably by provider.
- [x] Retain selected index under filtering with source min-clamping; rank exact trimmed, case-insensitive provider/id queries ahead of fuzzy ties; support all/scoped toggles, wrapping arrows, empty-list guards and callback-only selection/cancel.
- [x] Render the exact ten-row window, scroll count, current checkmark, error/no-match/model-name branches and raw UTF-16 display names.
- [x] Preserve actual inherited Container children and live focused Input, including direct submit and clear-before-load lifecycle.
- [x] Catch actual registry getAvailable failures from the Vertex ADC home lookup and show their original message without clearing unrelated configuration.
- [x] `/model` auto-selects only an exact model reference; other text opens this actual selector with the captured search input, not a generic list.
- [x] Host Enter selection and Escape cancellation retain the frozen model/status/editor behavior.
- [x] Candidate target errors escape before registry catch with native identity/properties; selector selection re-resolves the target after mounting.

## How it works

- [Traceability](../porting/traceability/interactive-model-selector.md)

## Implementation inventory

- `crates/pi-coding-agent-ui/src/modes/interactive/components/model_selector.rs` — selector, mounted children and deferred registry snapshot.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_model_selector.rs` — native registry scenarios, including exact provider/id ranking.
- `interactive_mode::ui_tests::viewed_child_cycle_routes_live_targets_and_preserves_frozen_errors` — six actual frozen resolver/cycle and native-mode scenarios.
- `interactive_mode::ui_tests::model_command_uses_exact_references_and_the_frozen_model_selector` — 11 actual-source controller/widget and native-mode scenarios.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs::ui_tests::gap_interactive_model_candidate_target_errors_preserve_identity` — candidate target TypeError, message, code and source reach command caller.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs::ui_tests::gap_interactive_model_selector_resolves_current_target_on_enter` — selector mounted on child but Enter updates main after target changes.

## Historical integration evidence

- [x] Viewed-child cycling resolves a live interactive target; absent/core-only targets fail explicitly without mutating main.
- [x] Viewed-child model candidates, exact selection and selector callbacks use the live target; main post-binds the first-party resolver.
- [x] Successful child mutation refreshes both footer consumers using persisted > published > transcript model/thinking precedence; metadata read failures remain explicit.
- [x] `app.model.select` key-action wiring: `ui_tests::rank5_model_select_shortcut_matches_frozen_key_dispatch_and_selection` compares Ctrl+L dispatch, selector frames and selection with frozen.

## Out of scope

Network catalog refresh, settings persistence and old refresh-status rows are absent from frozen; no alternate implementation is retained. Parent owns final workspace gates.
